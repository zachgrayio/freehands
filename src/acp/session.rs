//! Map editor requests to engine sessions and ACP stop reasons.
use super::{
    Defaults, Lane, errors, prompt, servers,
    updates::{Editor, Updates},
    wire::{Frame, Output},
};
use crate::{
    agent::{Agent, Control, Limit, Outcome},
    session::{AccessError, Session},
    workspace,
};
use agent_client_protocol_schema::v1::{
    Error, McpServer, PromptRequest, PromptResponse, SessionId, StopReason,
};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

// A replacement editor process can start while its predecessor drains a turn.
// Never wait on a blocking worker or keep the Windows move gate between tries.
async fn acquire(
    d: &Defaults,
    cwd: &Path,
    sid: Option<&str>,
    out: &Output,
) -> Result<Session, Error> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut delay = Duration::from_millis(25);
    loop {
        let home = d.settings.home.clone();
        let (mode, model, effort) = (d.mode, d.model.clone(), d.effort.clone());
        let (folder, id) = (cwd.to_owned(), sid.map(str::to_owned));
        let result = tokio::task::spawn_blocking(move || {
            Session::open(&home, &folder, mode, model, effort, id.as_deref())
        })
        .await
        .map_err(|_| Error::internal_error())?;
        match result {
            Ok(session) => return Ok(session),
            Err(e)
                if sid.is_some()
                    && tokio::time::Instant::now() < deadline
                    && e.downcast_ref::<AccessError>() == Some(&AccessError::Locked) =>
            {
                tokio::select! {
                    _ = out.closed.cancelled() => return Err(Error::internal_error()),
                    _ = tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + delay)) => {
                        delay = (delay * 2).min(Duration::from_millis(250));
                    },
                }
            }
            Err(e) => {
                return Err(sid.map_or_else(Error::internal_error, |id| errors::storage(id, &e)));
            }
        }
    }
}

pub(super) async fn open(
    d: Defaults,
    cwd: PathBuf,
    servers: Vec<McpServer>,
    resume: Option<String>,
    replay: bool,
    out: Output,
) -> Result<Lane, Error> {
    let load = resume.is_some();
    let cwd = if load {
        cwd
    } else {
        d.checkout.clone().unwrap_or(cwd)
    };
    if !cwd.is_absolute() || !tokio::fs::metadata(&cwd).await.is_ok_and(|m| m.is_dir()) {
        return Err(Error::new(
            -32602,
            "Expected an existing absolute working directory",
        ));
    }
    let session = acquire(&d, &cwd, resume.as_deref(), &out).await?;
    let home = d.settings.home.clone();
    let tool = d.settings.tool;
    let (mut session, context, bindings, updates) = tokio::task::spawn_blocking(move || {
        let cfg = crate::config(&home).map_err(|_| Error::internal_error())?;
        let project = workspace::Project::new(&cwd, &cfg);
        let context = project
            .context_for(&home, &cwd, tool)
            .map_err(|_| Error::internal_error())?
            .block;
        let bindings = servers::Bindings::new(&home, &session, servers, &project.servers, tool)
            .map_err(|_| Error::new(-32602, "Invalid or conflicting MCP server configuration"))?;
        // The ACP lane is bound to one exact workspace for its lifetime.
        // Resolve its snapshot store once, off the dispatcher thread.
        let updates = Updates::new(
            out,
            SessionId::new(session.meta.id.as_str()),
            crate::session::undo::Snapshots::new(&session).map_err(|error| error.to_string()),
        );
        Ok::<_, Error>((session, context, bindings, updates))
    })
    .await
    .map_err(|_| Error::internal_error())??;
    if replay {
        updates.replay(&session.dir).await?;
    } else if !load {
        session.save().await.map_err(|_| Error::internal_error())?;
    }
    let editor = Editor {
        updates,
        bindings,
        local: crate::shell::Local::new(d.settings.max_parallel_reads),
    };
    let mut agent = Box::new(Agent::with_runner(d.settings, session, context, editor));
    agent
        .join_workspace()
        .await
        .map_err(|_| Error::new(-32603, "Cannot join workspace"))?;
    if let Some(warning) = agent.peering_warning() {
        eprintln!("{warning}");
    }
    Ok(agent)
}
pub(super) async fn turn(
    agent: &mut Lane,
    request: PromptRequest,
    c: &Control,
    notices: bool,
) -> Frame {
    let input = crate::runtime::cpu(move || prompt::Prompt::parse(request.prompt))
        .await
        .map_err(|_| Error::internal_error())??;
    if c.cancel.is_cancelled() {
        return Ok(json!(PromptResponse::new(StopReason::Cancelled)));
    }
    let mut control = c.clone();
    // Editors need verified edits even when IPC peering is disabled.
    let repo = agent
        .runner()
        .updates
        .snapshots
        .clone()
        .map_err(anyhow::Error::msg);
    let turn = control.checkpoint(repo, &input.text).await;
    let result = agent
        .turn_with_images(input.text, input.images, &control)
        .await;
    if let Some(turn) = turn {
        match turn.finish().await {
            Ok(diff) if notices && !diff.external.is_empty() => {
                super::notices::external(&agent.runner().updates, &diff.external)
            }
            Ok(_) => (),
            Err(e) => eprintln!("ACP checkpoint failed: {e}"),
        }
    }
    if c.cancel.is_cancelled() {
        return Ok(json!(PromptResponse::new(StopReason::Cancelled)));
    }
    match reason(result) {
        Ok(reason) => Ok(json!(PromptResponse::new(reason))),
        Err(error) => Err(error),
    }
}

/// Map a turn outcome to the ACP stop reason, or to the editor-facing error.
/// Kept pure so the message for each failure class is covered by unit tests.
fn reason(result: anyhow::Result<Outcome>) -> Result<StopReason, Error> {
    match result {
        Ok(Outcome::Answer) => Ok(StopReason::EndTurn),
        Ok(Outcome::Refusal) => Ok(StopReason::Refusal),
        Err(e) => match e.downcast_ref::<Limit>() {
            Some(Limit::OutputTokens) => Ok(StopReason::MaxTokens),
            Some(Limit::Steps(_)) => Ok(StopReason::MaxTurnRequests),
            Some(Limit::Filtered) => Ok(StopReason::Refusal),
            None if e.is::<crate::agent::WebSocketClosed>() => Err(Error::new(
                -32603,
                "Model connection interrupted. Check completed work before resuming.",
            )),
            None => Err(Error::new(
                -32603,
                "Turn failed. Check Freehands credentials, model and session logs.",
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(error: Error) -> (i32, String) {
        let value = serde_json::to_value(&error).expect("serialize ACP error");
        (
            value["code"].as_i64().expect("code") as i32,
            value["message"].as_str().expect("message").to_owned(),
        )
    }

    #[test]
    fn interrupt_is_its_own_message() {
        let (code, text) = message(
            reason(Err(anyhow::Error::new(crate::agent::WebSocketClosed::new(
                "WebSocket closed; phase=waiting".into(),
            ))))
            .err()
            .expect("interrupt must not be a stop reason"),
        );
        assert_eq!(code, -32603);
        assert!(text.contains("connection interrupted"), "{text}");
    }

    #[test]
    fn unknown_failure_keeps_the_generic_message() {
        let (_, text) = message(reason(Err(anyhow::anyhow!("boom"))).err().expect("error"));
        assert!(text.contains("Check Freehands credentials"), "{text}");
    }

    #[test]
    fn answers_and_limits_map_to_stop_reasons() {
        assert!(matches!(
            reason(Ok(Outcome::Answer)),
            Ok(StopReason::EndTurn)
        ));
        assert!(matches!(
            reason(Ok(Outcome::Refusal)),
            Ok(StopReason::Refusal)
        ));
        assert!(matches!(
            reason(Err(Limit::OutputTokens.into())),
            Ok(StopReason::MaxTokens)
        ));
        assert!(matches!(
            reason(Err(Limit::Filtered.into())),
            Ok(StopReason::Refusal)
        ));
    }
}
