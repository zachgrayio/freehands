use super::{servers::Bindings, wire::Output};
use crate::{agent::Event, shell};
use agent_client_protocol_schema::v1::*;
use serde_json::{Value, json};
use std::{io::ErrorKind, path::Path, time::Duration};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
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
    async fn tool(&self, update: Value, cancel: &CancellationToken) -> anyhow::Result<()> {
        tokio::select! {
            biased;
            result = self.out.send(update) => result.map_err(|_| {
                cancel.cancel();
                anyhow::anyhow!("ACP output stalled")
            }),
            _ = cancel.cancelled() => anyhow::bail!("Interrupted"),
        }
    }
    pub async fn event(&self, event: Event) -> Result<(), Error> {
        let size = match &event {
            Event::Text(s) | Event::UnstreamedText(s) | Event::Thinking(s) | Event::Retry(s) => {
                s.len()
            }
            _ => return Ok(()),
        };
        let update = match event {
            Event::Text(t) | Event::UnstreamedText(t) => {
                SessionUpdate::AgentMessageChunk(ContentChunk::new(t.into()))
            }
            Event::Thinking(t) => SessionUpdate::AgentThoughtChunk(ContentChunk::new(t.into())),
            Event::Retry(t) => {
                SessionUpdate::AgentMessageChunk(ContentChunk::new(format!("\n[{}]\n", t).into()))
            }
            _ => return Ok(()),
        };
        if size < 64 << 10 {
            return self.out.send(self.message(update)).await;
        }
        let updates = self.clone();
        let data = crate::runtime::cpu(move || Output::encode(updates.message(update)))
            .await
            .map_err(|_| Error::internal_error())?;
        self.out.send_encoded(data).await
    }
    pub async fn replay(&self, dir: &Path) -> Result<(), Error> {
        let file = match tokio::fs::File::open(dir.join("journal.jsonl")).await {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(Error::internal_error()),
        };
        use futures_util::StreamExt;
        use tokio_util::codec::{FramedRead, LinesCodec};
        let mut lines = FramedRead::new(file, LinesCodec::new_with_max_length(32 << 20));
        while let Some(line) = lines.next().await {
            let line = line.map_err(|_| Error::internal_error())?;
            let updates = self.clone();
            let frames = if line.len() < 64 << 10 {
                self.history(&line)
            } else {
                crate::runtime::cpu(move || updates.history(&line))
                    .await
                    .map_err(|_| Error::internal_error())?
            };
            for data in frames {
                self.out.send_encoded(data).await?;
            }
        }
        Ok(())
    }
    fn history(&self, line: &str) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            return frames;
        };
        let mut add = |update| frames.push(Output::encode(self.message(update)));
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
                            add(SessionUpdate::UserMessageChunk(ContentChunk::new(image)));
                        }
                    }
                }
                if text.is_empty() {
                    return frames;
                }
                SessionUpdate::UserMessageChunk(ContentChunk::new(text.into()))
            }
            Some("assistant") => SessionUpdate::AgentMessageChunk(ContentChunk::new(text.into())),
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
            _ => return frames,
        };
        add(update);
        frames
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
            .tool(self.updates.message(SessionUpdate::ToolCall(start)), cancel)
            .await?;
        let update = |fields| {
            self.updates
                .message(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    id.clone(),
                    fields,
                )))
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
                        self.updates.out.preview(update(ToolCallUpdateFields::new().content(vec![String::from_utf8_lossy(&preview).into_owned().into()])));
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
        let done = update(
            ToolCallUpdateFields::new()
                .status(status)
                .content(vec![text.into()])
                .raw_output(json!({"exitCode":code})),
        );
        let _ = self.updates.tool(done, cancel).await;
        result
    }
}
