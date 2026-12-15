//! ACP v1 stdio frontend. The dispatcher owns idle agents. A turn moves its
//! agent into one task, leaving a cancellation token, never a locked agent.
mod prompt;
pub(crate) mod servers;
mod updates;
mod wire;

use crate::{
    agent::{Agent, Control, Limit, Outcome},
    auth::Settings,
    session::{Mode, Session},
    workspace,
};
use agent_client_protocol_schema::v1::*;
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::{collections::HashMap, path::PathBuf};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use updates::{Editor, Updates};
use wire::{Frame, Output};

#[derive(Clone)]
struct Defaults {
    settings: Settings,
    mode: Mode,
    model: String,
    effort: String,
}
type Lane = Box<Agent<Editor>>;
struct Finished {
    id: RequestId,
    lane: Option<Lane>,
    result: Frame,
}
struct Dispatcher {
    defaults: Defaults,
    out: Output,
    initialized: bool,
    ready: HashMap<String, Lane>,
    busy: HashMap<String, CancellationToken>,
    jobs: JoinSet<Finished>,
}

pub async fn serve(
    settings: Settings,
    mode: Mode,
    model: String,
    effort: String,
) -> anyhow::Result<()> {
    let mut input = wire::input();
    let (out, writer) = Output::start();
    let mut d = Dispatcher {
        defaults: Defaults {
            settings,
            mode,
            model,
            effort,
        },
        out,
        initialized: false,
        ready: HashMap::new(),
        busy: HashMap::new(),
        jobs: JoinSet::new(),
    };
    loop {
        tokio::select! {
            biased;
            _=d.out.closed.cancelled()=>break,
            Some(done)=d.jobs.join_next(),if !d.jobs.is_empty()=>{
                let Ok(done)=done else {break;};
                if let Some(agent)=done.lane {
                    let sid=agent.session.meta.id.clone();
                    d.busy.remove(&sid);
                    d.ready.insert(sid,agent);
                }
                d.out.reply(done.id,done.result);
            }
            frame=input.recv()=>match frame {
                None=>break,
                Some(frame)=>d.receive(frame),
            }
        }
    }
    d.out.closed.cancel();
    for cancel in d.busy.values() {
        cancel.cancel();
    }
    // Let the normal interruption path reap subprocesses and repair/save history.
    let drain = async {
        while let Some(done) = d.jobs.join_next().await {
            if let Ok(Finished {
                lane: Some(agent), ..
            }) = done
            {
                d.ready.insert(agent.session.meta.id.clone(), agent);
            }
        }
    };
    if tokio::time::timeout(std::time::Duration::from_secs(15), drain)
        .await
        .is_err()
    {
        d.jobs.shutdown().await;
    }
    // rmcp's Drop initiates asynchronous cancellation. Give idle servers a
    // chance to finish before the runtime exits, with one shared deadline.
    let clients = d
        .ready
        .drain()
        .flat_map(|(_, agent)| agent.runner.bindings.clients());
    let close = stream::iter(clients).for_each_concurrent(32, |client| async move {
        let _ = client.cancel().await;
    });
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), close).await;
    drop(d);
    tokio::time::timeout(std::time::Duration::from_secs(11), writer).await??;
    Ok(())
}
fn params<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|_| Error::invalid_params())
}
fn busy() -> Error {
    Error::new(-32000, "Session already busy")
}
impl Dispatcher {
    fn receive(&mut self, frame: Frame) {
        let mut msg = match frame {
            Ok(m) if m["jsonrpc"] == "2.0" && m["method"].is_string() => m,
            Ok(_) => {
                return self
                    .out
                    .reply(RequestId::Null, Err(Error::invalid_request()));
            }
            Err(e) => return self.out.reply(RequestId::Null, Err(e)),
        };
        let args = msg["params"].take();
        if msg.get("id").is_none() {
            if msg["method"] == "session/cancel"
                && let Ok(cancel) = params::<CancelNotification>(args)
                && let Some(token) = self.busy.get(cancel.session_id.0.as_ref())
            {
                token.cancel();
            }
            return;
        }
        let Ok(id) = params::<RequestId>(msg["id"].take()) else {
            return self
                .out
                .reply(RequestId::Null, Err(Error::invalid_request()));
        };
        let result = self.dispatch(id.clone(), msg["method"].as_str().unwrap(), args);
        if let Some(reply) = result.transpose() {
            self.out.reply(id, reply);
        }
    }
    fn dispatch(
        &mut self,
        id: RequestId,
        method: &str,
        args: Value,
    ) -> Result<Option<Value>, Error> {
        if method == "initialize" {
            let init: InitializeRequest = params(args)?;
            if self.initialized || init.protocol_version.as_u16() == 0 {
                return Err(Error::invalid_request());
            }
            self.initialized = true;
            return Ok(Some(
                json!({"protocolVersion":1,"agentInfo":{"name":"freehand","version":env!("CARGO_PKG_VERSION")},"authMethods":[],"agentCapabilities":{
                    "loadSession":true,"promptCapabilities":{"image":true,"embeddedContext":true,"audio":false},
                    "mcpCapabilities":{"http":true,"sse":false}
                }}),
            ));
        }
        if !self.initialized {
            return Err(Error::invalid_request());
        }
        match method {
            "session/new" | "session/load" => {
                let (cwd, servers, resume) = if method == "session/new" {
                    let arg: NewSessionRequest = params(args)?;
                    (arg.cwd, arg.mcp_servers, None)
                } else {
                    let arg: LoadSessionRequest = params(args)?;
                    let sid = arg.session_id.to_string();
                    if self.busy.contains_key(&sid) || self.ready.contains_key(&sid) {
                        return Err(busy());
                    }
                    (arg.cwd, arg.mcp_servers, Some(sid))
                };
                if self.ready.len() + self.jobs.len() >= 64 {
                    return Err(Error::new(-32000, "Too many sessions"));
                }
                let defaults = self.defaults.clone();
                let out = self.out.clone();
                self.jobs.spawn(async move {
                    let load = resume.is_some();
                    match open(defaults, cwd, servers, resume, out).await {
                        Ok(agent) => {
                            let result = if load {
                                json!({})
                            } else {
                                json!({"sessionId":agent.session.meta.id})
                            };
                            Finished {
                                id,
                                lane: Some(agent),
                                result: Ok(result),
                            }
                        }
                        Err(e) => Finished {
                            id,
                            lane: None,
                            result: Err(e),
                        },
                    }
                });
            }
            "session/prompt" => {
                let request: PromptRequest = params(args)?;
                let sid = request.session_id.to_string();
                if self.busy.contains_key(&sid) {
                    return Err(busy());
                }
                let mut lane = self.ready.remove(&sid).ok_or_else(Error::invalid_params)?;
                let cancel = self.out.closed.child_token();
                self.busy.insert(sid.clone(), cancel.clone());
                let updates = Updates::new(self.out.clone(), sid);
                self.jobs.spawn(async move {
                    let control = Control::observed(cancel.clone(), move |event| {
                        let updates = updates.clone();
                        let cancel = cancel.clone();
                        async move {
                            if updates.event(event).await.is_err() {
                                cancel.cancel();
                            }
                        }
                    });
                    let result = turn(&mut lane, request, &control).await;
                    Finished {
                        id,
                        lane: Some(lane),
                        result,
                    }
                });
            }
            _ => return Err(Error::method_not_found()),
        }
        Ok(None)
    }
}

async fn open(
    d: Defaults,
    cwd: PathBuf,
    servers: Vec<McpServer>,
    resume: Option<String>,
    out: Output,
) -> Result<Lane, Error> {
    let load = resume.is_some();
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
            let trusted = workspace::trust(home, &cwd)? == Some(true);
            let context = workspace::Context::discover(home, &cwd, trusted)?.block;
            let bindings = servers::Bindings::new(home, &session, servers)?;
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
    let updates = Updates::new(out, session.meta.id.clone());
    if load {
        updates.replay(&session.dir).await?;
    } else {
        session.save().await.map_err(|_| Error::internal_error())?;
    }
    let editor = Editor { updates, bindings };
    Ok(Box::new(Agent::with_runner(
        d.settings, session, context, editor,
    )))
}
async fn turn(agent: &mut Lane, request: PromptRequest, c: &Control) -> Frame {
    let input = crate::cpu(move || prompt::Prompt::parse(request.prompt))
        .await
        .map_err(|_| Error::internal_error())??;
    if c.cancel.is_cancelled() {
        return Ok(json!(PromptResponse::new(StopReason::Cancelled)));
    }
    let result = agent.turn_with_images(input.text, input.images, c).await;
    let reason = if c.cancel.is_cancelled() {
        StopReason::Cancelled
    } else {
        match result {
            Ok(Outcome::Answer) => StopReason::EndTurn,
            Ok(Outcome::Refusal) => StopReason::Refusal,
            Err(e) => match e.downcast_ref::<Limit>() {
                Some(Limit::OutputTokens) => StopReason::MaxTokens,
                Some(Limit::Steps) => StopReason::MaxTurnRequests,
                Some(Limit::Filtered) => StopReason::Refusal,
                None => {
                    return Err(Error::new(
                        -32000,
                        "Turn failed. Check Freehand credentials, model and session logs.",
                    ));
                }
            },
        }
    };
    Ok(json!(PromptResponse::new(reason)))
}
