use super::{servers::Bindings, wire::Output};
use crate::{agent::Event, shell};
use agent_client_protocol_schema::v1::*;
use serde_json::{Value, json};
use std::{io::ErrorKind, path::Path, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio_util::sync::CancellationToken;

pub(super) struct Updates {
    out: Output,
    sid: SessionId,
}
impl Updates {
    pub fn new(out: Output, sid: String) -> Self {
        Self {
            out,
            sid: SessionId::new(sid),
        }
    }
    fn message(&self, update: SessionUpdate) -> Value {
        json!({"jsonrpc":"2.0","method":"session/update","params":SessionNotification::new(self.sid.clone(),update)})
    }
    pub fn event(&self, event: Event) {
        let update = match event {
            Event::Text(t) | Event::UnstreamedText(t) => {
                SessionUpdate::AgentMessageChunk(ContentChunk::new(t.into()))
            }
            Event::Thinking(t) => SessionUpdate::AgentThoughtChunk(ContentChunk::new(t.into())),
            Event::Retry(t) => {
                SessionUpdate::AgentMessageChunk(ContentChunk::new(format!("\n[{}]\n", t).into()))
            }
            _ => return,
        };
        self.out.push(self.message(update));
    }
    pub async fn replay(&self, dir: &Path) -> Result<(), Error> {
        let file = match tokio::fs::File::open(dir.join("journal.jsonl")).await {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(Error::internal_error()),
        };
        let mut lines = BufReader::new(file).lines();
        while let Some(line) = lines
            .next_line()
            .await
            .map_err(|_| Error::internal_error())?
        {
            let Ok(row) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let text = row["text"].as_str().unwrap_or_default();
            let update = match row["role"].as_str() {
                Some("user") => {
                    if let Some(images) = row["images"].as_array() {
                        for url in images.iter().filter_map(Value::as_str) {
                            if let Some((mime, data)) = url
                                .strip_prefix("data:")
                                .and_then(|s| s.split_once(";base64,"))
                            {
                                let image = ContentBlock::Image(ImageContent::new(data, mime));
                                self.out
                                    .send(self.message(SessionUpdate::UserMessageChunk(
                                        ContentChunk::new(image),
                                    )))
                                    .await?;
                            }
                        }
                    }
                    if text.is_empty() {
                        continue;
                    }
                    SessionUpdate::UserMessageChunk(ContentChunk::new(text.into()))
                }
                Some("assistant") => {
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(text.into()))
                }
                Some("tool") => {
                    let status = if row["exit"].as_i64().unwrap_or_default() == 0 {
                        ToolCallStatus::Completed
                    } else {
                        ToolCallStatus::Failed
                    };
                    let call = ToolCall::new(uuid::Uuid::new_v4().to_string(), text)
                        .kind(ToolKind::Execute)
                        .status(status);
                    SessionUpdate::ToolCall(if let Some(output) = row["output"].as_str() {
                        call.content(vec![output.into()])
                    } else {
                        call
                    })
                }
                _ => continue,
            };
            self.out.send(self.message(update)).await?;
        }
        Ok(())
    }
}

pub(super) struct Editor {
    pub updates: Updates,
    pub bindings: Bindings,
}
impl shell::Runner for Editor {
    fn instructions(&self) -> &str {
        &self.bindings.instructions
    }
    async fn execute(
        &mut self,
        args: &shell::Args,
        cwd: &Path,
        session: &Path,
        output: &Path,
        cancel: &CancellationToken,
    ) -> anyhow::Result<(String, i32)> {
        let id = ToolCallId::new(uuid::Uuid::new_v4().to_string());
        let title = if args.description.trim().is_empty() {
            "Bash"
        } else {
            &args.description
        };
        let start = ToolCall::new(id.clone(), title)
            .kind(ToolKind::Execute)
            .status(ToolCallStatus::InProgress)
            .raw_input(json!({"command":args.command}));
        self.updates
            .out
            .push(self.updates.message(SessionUpdate::ToolCall(start)));
        let update =
            |fields| {
                self.updates
                    .out
                    .push(self.updates.message(SessionUpdate::ToolCallUpdate(
                        ToolCallUpdate::new(id.clone(), fields),
                    )));
            };
        let run = self.bindings.execute(args, cwd, session, output, cancel);
        tokio::pin!(run);
        // ACP tool content replaces the prior snapshot. Keep the on-disk file
        // authoritative and cap both polling frequency and preview size.
        let mut preview = Vec::new();
        let mut reader = None;
        let result = loop {
            tokio::select! {
                result=&mut run=>break result,
                _=tokio::time::sleep(Duration::from_millis(200)), if preview.len()<40_000=>{
                    if reader.is_none(){reader=tokio::fs::File::open(output).await.ok().map(|f|f.take(40_000));}
                    if let Some(file)=reader.as_mut() && let Ok(1..)=file.read_to_end(&mut preview).await {
                        update(ToolCallUpdateFields::new().content(vec![String::from_utf8_lossy(&preview).into_owned().into()]));
                    }
                }
            }
        };
        let (text, code) = match &result {
            Ok((text, code)) => (text.as_str(), *code),
            Err(_) => ("Command failed to start", -1),
        };
        let status = if code == 0 {
            ToolCallStatus::Completed
        } else {
            ToolCallStatus::Failed
        };
        update(
            ToolCallUpdateFields::new()
                .status(status)
                .content(vec![text.into()])
                .raw_output(json!({"exitCode":code})),
        );
        result
    }
}
