//! Map editor requests to engine sessions and ACP stop reasons.
use super::{
    Defaults, Lane, prompt, servers,
    updates::{Editor, Updates},
    wire::{Frame, Output},
};
use crate::{
    agent::{Agent, Control, Limit, Outcome},
    session::Session,
    workspace,
};
use agent_client_protocol_schema::v1::{
    Error, McpServer, PromptRequest, PromptResponse, SessionId, StopReason,
};
use serde_json::json;
use std::path::PathBuf;

pub(super) async fn open(
    d: Defaults,
    cwd: PathBuf,
    servers: Vec<McpServer>,
    resume: Option<String>,
    replay: bool,
    out: Output,
) -> Result<Lane, Error> {
    let load = resume.is_some();
    let cwd = if load { cwd } else { d.checkout.unwrap_or(cwd) };
    let home_path = d.settings.home.clone();
    let (mut session, context, bindings) =
        tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
            anyhow::ensure!(cwd.is_absolute() && cwd.is_dir(), "Invalid cwd");
            if let Some(id) = &resume {
                anyhow::ensure!(uuid::Uuid::parse_str(id)?.to_string() == *id, "Invalid ID");
            }
            let home = &home_path;
            let session = Session::open(home, &cwd, d.mode, d.model, d.effort, resume.as_deref())?;
            anyhow::ensure!(
                resume.as_ref().is_none_or(|id| id == &session.meta.id),
                "Expected exact session ID"
            );
            let project = workspace::Project::new(&cwd, &crate::config(home)?);
            let context = project.context(home, &cwd)?.block;
            let bindings = servers::Bindings::new(home, &session, servers, &project.servers)?;
            Ok((session, context, bindings))
        })
        .await
        .map_err(|_| Error::internal_error())?
        .map_err(|_| {
            Error::new(
                -32602,
                "Check cwd, session ID, session lock and MCP servers",
            )
        })?;
    let updates = Updates::new(out, SessionId::new(session.meta.id.as_str()));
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
        .map_err(|e| Error::new(-32000, format!("Cannot join workspace: {e:#}")))?;
    Ok(agent)
}
pub(super) async fn turn(agent: &mut Lane, request: PromptRequest, c: &Control) -> Frame {
    let input = crate::runtime::cpu(move || prompt::Prompt::parse(request.prompt))
        .await
        .map_err(|_| Error::internal_error())??;
    if c.cancel.is_cancelled() {
        return Ok(json!(PromptResponse::new(StopReason::Cancelled)));
    }
    let (tx, rx) = tokio::sync::watch::channel(None);
    let mut control = c.clone();
    let mut turn = None;
    if agent.settings.peering {
        control.workspace = Some(rx);
        if let Ok(repo) = crate::session::undo::Snapshots::new(&agent.session)
            && let Ok(checkpoint) = repo.checkpoint_for(&input.text, true).await
        {
            let t = std::sync::Arc::new(checkpoint);
            tx.send_replace(Some(t.clone()));
            turn = Some(t);
        }
    }
    drop(tx);
    let result = agent
        .turn_with_images(input.text, input.images, &control)
        .await;
    if let Some(turn) = turn {
        turn.finish().await.map_err(|_| Error::internal_error())?;
    }
    let reason = if c.cancel.is_cancelled() {
        StopReason::Cancelled
    } else {
        match result {
            Ok(Outcome::Answer) => StopReason::EndTurn,
            Ok(Outcome::Refusal) => StopReason::Refusal,
            Err(e) => match e.downcast_ref::<Limit>() {
                Some(Limit::OutputTokens) => StopReason::MaxTokens,
                Some(Limit::Steps(_)) => StopReason::MaxTurnRequests,
                Some(Limit::Filtered) => StopReason::Refusal,
                None => {
                    return Err(Error::new(
                        -32000,
                        "Turn failed. Check Freehands credentials, model and session logs.",
                    ));
                }
            },
        }
    };
    Ok(json!(PromptResponse::new(reason)))
}
