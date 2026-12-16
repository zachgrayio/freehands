use super::{servers::Bindings, wire::Output};
use crate::{
    agent::Event,
    session::journal::{self, Entry},
    shell,
};
use agent_client_protocol_schema::v1::{
    ContentBlock, ContentChunk, Error, ImageContent, SessionId, SessionNotification, SessionUpdate,
    ToolCall, ToolCallId, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
};
use serde_json::json;
use std::{path::Path, time::Duration};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

#[derive(serde::Serialize)]
struct Notification {
    jsonrpc: &'static str,
    method: &'static str,
    params: SessionNotification,
}

impl Notification {
    fn new(sid: SessionId, update: SessionUpdate) -> Self {
        Self {
            jsonrpc: "2.0",
            method: "session/update",
            params: SessionNotification::new(sid, update),
        }
    }
}

#[derive(Clone)]
pub(super) struct Updates {
    out: Output,
    sid: SessionId,
}
impl crate::agent::Observer for Updates {
    fn emit<'a>(
        &'a self,
        event: Event,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.event(event).await.is_err() {
                cancel.cancel();
            }
        })
    }
}

impl Updates {
    pub fn new(out: Output, sid: SessionId) -> Self {
        Self { out, sid }
    }
    fn message(&self, update: SessionUpdate) -> Notification {
        Notification::new(self.sid.clone(), update)
    }
    async fn tool(&self, update: Notification, cancel: &CancellationToken) -> anyhow::Result<()> {
        tokio::select! {
            biased;
            result = self.out.send_encoded(Output::encode(update)) => result.map_err(|_| {
                cancel.cancel();
                anyhow::anyhow!("ACP output stalled")
            }),
            _ = cancel.cancelled() => anyhow::bail!("Interrupted"),
        }
    }
    async fn event(&self, event: Event) -> Result<(), Error> {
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
        self.deliver(update, size).await
    }
    async fn deliver(&self, update: SessionUpdate, size: usize) -> Result<(), Error> {
        let message = self.message(update);
        let data = if size < 64 << 10 {
            Output::encode(message)
        } else {
            crate::runtime::cpu(move || Output::encode(message))
                .await
                .map_err(|_| Error::internal_error())?
        };
        self.out.send_encoded(data).await
    }
    pub async fn replay(&self, dir: &Path) -> Result<(), Error> {
        use futures_util::StreamExt;
        // Limit concurrent readers as well as queued bytes. A slow editor
        // must not pin a maximum-size journal line for every open session.
        static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _permit = READERS
            .acquire()
            .await
            .map_err(|_| Error::internal_error())?;
        let Some(mut lines) = journal::lines(dir)
            .await
            .map_err(|_| Error::internal_error())?
        else {
            return Ok(());
        };
        while let Some(line) = lines.next().await {
            let line = line.map_err(|_| Error::internal_error())?;
            let size = line.len();
            let row = if size < 64 << 10 {
                Entry::decode(&line)
            } else {
                crate::runtime::cpu(move || Entry::decode(&line))
                    .await
                    .map_err(|_| Error::internal_error())?
            };
            if let Some(row) = row {
                self.history(row, size).await?;
            }
        }
        Ok(())
    }
    async fn history(&self, row: Entry, size: usize) -> Result<(), Error> {
        let update = match row {
            Entry::User { text, images } => {
                for mut url in images.into_iter().flatten() {
                    let sid = self.sid.clone();
                    let large = url.len() >= 64 << 10;
                    let frame = move || {
                        let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
                        let mime = mime.to_owned();
                        url.drain(..url.len() - data.len());
                        let image = ContentBlock::Image(ImageContent::new(url, mime));
                        let update = SessionUpdate::UserMessageChunk(ContentChunk::new(image));
                        Some(Output::encode(Notification::new(sid, update)))
                    };
                    let encoded = if large {
                        crate::runtime::cpu(frame)
                            .await
                            .map_err(|_| Error::internal_error())?
                    } else {
                        frame()
                    };
                    if let Some(bytes) = encoded {
                        self.out.send_encoded(bytes).await?;
                    }
                }
                if text.is_empty() {
                    return Ok(());
                }
                SessionUpdate::UserMessageChunk(ContentChunk::new(text.into()))
            }
            Entry::Assistant { text } => {
                SessionUpdate::AgentMessageChunk(ContentChunk::new(text.into()))
            }
            Entry::Tool {
                text, exit, output, ..
            } => {
                let status = if exit == 0 {
                    ToolCallStatus::Completed
                } else {
                    ToolCallStatus::Failed
                };
                let call = ToolCall::new(uuid::Uuid::new_v4().to_string(), text)
                    .kind(ToolKind::Execute)
                    .status(status);
                SessionUpdate::ToolCall(if !output.is_empty() {
                    call.content(vec![output.into()])
                } else {
                    call
                })
            }
        };
        self.deliver(update, size).await
    }
}

pub(super) struct Editor {
    pub updates: Updates,
    pub bindings: Bindings,
    pub local: shell::Local,
}
impl shell::Runner for Editor {
    fn instructions(&self) -> &str {
        &self.bindings.instructions
    }
    fn max_concurrency(&self) -> usize {
        self.local.max_concurrency()
    }
    async fn execute(
        &self,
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
        let run = self
            .bindings
            .execute(&self.local, args, cwd, session, output, cancel);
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
                        let text = String::from_utf8_lossy(&preview);
                        let frame = update(ToolCallUpdateFields::new().content(vec![text.into_owned().into()]));
                        self.updates.out.preview(Output::encode(frame));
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
