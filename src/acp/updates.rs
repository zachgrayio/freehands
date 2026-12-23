use super::{servers::Bindings, wire::Output};
use crate::{
    agent::Event,
    session::{
        journal::{self, Entry},
        undo::{CommandEdits, Snapshots},
    },
    shell,
};
use agent_client_protocol_schema::v1::{
    ContentBlock, ContentChunk, Cost, Diff, Error, ImageContent, SessionId, SessionNotification,
    SessionUpdate, ToolCall, ToolCallContent, ToolCallId, ToolCallLocation, ToolCallStatus,
    ToolCallUpdate, ToolCallUpdateFields, ToolKind, UsageUpdate,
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
    pub(super) snapshots: Result<Snapshots, String>,
}

struct TurnUpdates {
    updates: Updates,
    window: u64,
    notices: bool,
}

impl crate::agent::Observer for TurnUpdates {
    fn completed<'a>(
        &'a self,
        output: &'a Path,
        text: &'a str,
        exit: i32,
        edits: Option<&'a CommandEdits>,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            let report = Report::new(
                self.updates.snapshots.clone().ok(),
                text.to_owned(),
                exit,
                edits.cloned(),
            )
            .await;
            let fields = ToolCallUpdateFields::new()
                .kind(report.kind)
                .status(report.status)
                .content(report.content)
                .locations(report.locations)
                .raw_output(json!({"exitCode":exit}));
            let done = SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                self.updates.tool_id(output),
                fields,
            ));
            if self.updates.deliver(done, report.size).await.is_err() {
                cancel.cancel();
            }
        })
    }
    fn emit<'a>(
        &'a self,
        event: Event,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Event::SnapshotWarning { reason, impact } = event {
                use agent_client_protocol_schema::v1::{Notice, NoticeSeverity};
                eprintln!("Warning: snapshots unavailable: {reason}. {impact}");
                // Keep local paths out of the protocol and respect notice negotiation.
                if self.notices {
                    let notice = Notice::new(NoticeSeverity::Warning, "Snapshots unavailable")
                        .description(impact);
                    self.updates.out.preview(Output::encode(
                        self.updates.message(SessionUpdate::Notice(notice)),
                    ));
                }
                return;
            }
            if self.updates.event(event, self.window).await.is_err() {
                cancel.cancel();
            }
        })
    }
}

// ACP content updates replace, rather than append to, the previous preview.
// Build the exact same native file content for live tools and session/load.
struct Report {
    kind: ToolKind,
    status: ToolCallStatus,
    content: Vec<ToolCallContent>,
    locations: Vec<ToolCallLocation>,
    size: usize,
}
impl Report {
    async fn new(
        snapshots: Option<Snapshots>,
        output: String,
        exit: i32,
        edits: Option<CommandEdits>,
    ) -> Self {
        let mut result = Self {
            kind: ToolKind::Execute,
            status: if exit == 0 {
                ToolCallStatus::Completed
            } else {
                ToolCallStatus::Failed
            },
            size: output.len(),
            content: (!output.is_empty())
                .then(|| output.into())
                .into_iter()
                .collect(),
            locations: Vec::new(),
        };
        let Some(edits) = edits else { return result };
        let files = if let Some(repo) = snapshots {
            tokio::task::spawn_blocking(move || edits.read(&repo))
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            None
        };
        let Some((files, omitted)) = files else {
            result
                .content
                .push("Saved file changes unavailable".to_string().into());
            return result;
        };
        let deleting = !files.is_empty() && files.iter().all(|f| f.deleted) && omitted == 0;
        result.kind = if deleting {
            ToolKind::Delete
        } else {
            ToolKind::Edit
        };
        for file in files {
            result.size += file.path.as_os_str().len() * 2;
            result
                .locations
                .push(ToolCallLocation::new(file.path.clone()));
            if file.deleted && !deleting {
                result
                    .content
                    .push(format!("Deleted {}", file.path.display()).into());
            }
            if file.ignored {
                result.content.push(
                    format!("Ignored file (not snapshotted): {}", file.path.display()).into(),
                );
            } else if let Some((old, new)) = file.text {
                result.size += old.as_ref().map_or(0, String::len) + new.len();
                result.content.push(ToolCallContent::Diff(
                    Diff::new(file.path, new).old_text(old),
                ));
            } else {
                result.content.push(
                    format!(
                        "Diff unavailable (binary, oversized or unsupported): {}",
                        file.path.display()
                    )
                    .into(),
                );
            }
        }
        if omitted > 0 {
            result
                .content
                .push(format!("{omitted} more paths omitted").into());
        }
        result
    }
}

impl Updates {
    pub fn new(out: Output, sid: SessionId, snapshots: Result<Snapshots, String>) -> Self {
        Self {
            out,
            sid,
            snapshots,
        }
    }
    // Output names are unique per model request and command index, even
    // for parallel tools finishing out of order. Never send the home path.
    fn tool_id(&self, output: &Path) -> ToolCallId {
        ToolCallId::new(format!(
            "{}:{}",
            self.sid.0,
            output.file_name().unwrap_or_default().to_string_lossy()
        ))
    }
    // Live, best-effort notices must never stall a turn or its cancellation.
    pub(super) fn notice(&self, title: String, description: String) {
        use agent_client_protocol_schema::v1::{Notice, NoticeSeverity};
        let notice = Notice::new(NoticeSeverity::Info, title).description(description);
        self.out
            .preview(Output::encode(self.message(SessionUpdate::Notice(notice))));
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
    pub(super) fn observer(
        &self,
        window: u64,
        notices: bool,
    ) -> impl crate::agent::Observer + use<> {
        TurnUpdates {
            updates: self.clone(),
            window,
            notices,
        }
    }
    async fn event(&self, event: Event, window: u64) -> Result<(), Error> {
        let size = match &event {
            Event::Usage { context, cost } => {
                let usage = UsageUpdate::new(*context, window)
                    .cost(cost.map(|amount| Cost::new(amount, "USD")));
                return self.deliver(SessionUpdate::UsageUpdate(usage), 0).await;
            }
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
    async fn history(&self, row: Entry, mut size: usize) -> Result<(), Error> {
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
                text,
                exit,
                output,
                edits,
                ..
            } => {
                let report = Report::new(self.snapshots.clone().ok(), output, exit, edits).await;
                size += report.size;
                SessionUpdate::ToolCall(
                    ToolCall::new(uuid::Uuid::new_v4().to_string(), text)
                        .kind(report.kind)
                        .status(report.status)
                        .content(report.content)
                        .locations(report.locations)
                        .raw_output(json!({"exitCode":exit})),
                )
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
    fn configure_auto(&mut self, modes: &[shell::ToolMode]) {
        self.local.configure_auto(modes);
    }
    fn take_provider_reset(&self, mode: shell::ToolMode) -> bool {
        self.local.take_provider_reset(mode)
    }
    async fn prepare_inspections(
        &mut self,
        mode: shell::ToolMode,
        cwd: &Path,
        session: &Path,
        demand: usize,
        cancel: &CancellationToken,
    ) {
        self.local
            .prepare_inspections(mode, cwd, session, demand, cancel)
            .await;
    }
    async fn finish_turn(&mut self) -> anyhow::Result<()> {
        self.local.finish_turn().await
    }
    fn take_notebook_reset(&self) -> bool {
        self.local.take_notebook_reset()
    }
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
        let id = self.updates.tool_id(output);
        let tool = args.tool();
        let title = if args.description.trim().is_empty() {
            tool.label()
        } else {
            &args.description
        };
        let start = ToolCall::new(id.clone(), title)
            .kind(ToolKind::Execute)
            .status(ToolCallStatus::InProgress)
            .raw_input(match args.action {
                None => json!({"command":args.command}),
                Some(action @ (shell::cell::Action::Eval | shell::cell::Action::Inspect)) => {
                    json!({"action":action, "code":args.command})
                }
                Some(action) => json!({"action":action}),
            });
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
        // Control::observer completes this same call after workspace verification.
        result
    }
}
