//! ACP v1 stdio frontend. The dispatcher owns idle agents. A turn moves its
//! agent into one task, leaving a cancellation token, never a locked agent.
mod dispatch;
mod errors;
mod management;
mod notices;
mod prompt;
mod servers;
mod session;
mod updates;
mod wire;

use crate::{agent::Agent, auth::Settings, session::Mode};
use agent_client_protocol_schema::v1::RequestId;
use futures_util::{StreamExt, stream};
use std::collections::HashMap;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use updates::Editor;
use wire::{Frame, Output};

#[derive(Clone)]
struct Defaults {
    checkout: Option<std::path::PathBuf>,
    settings: Settings,
    mode: Mode,
    model: String,
    effort: String,
}
// Keep the full agent (including its socket) stationary while moving a
// lane between the idle table, the turn future and the completion queue.
type Lane = Box<Agent<Editor>>;
struct Finished {
    id: RequestId,
    // A failed open also has to clear its busy entry.
    opening: Option<String>,
    lane: Option<Lane>,
    result: Frame,
}
struct Dispatcher {
    defaults: Defaults,
    out: Output,
    initialized: bool,
    notices: Option<notices::Subscriptions>,
    ready: HashMap<String, Lane>,
    busy: HashMap<String, CancellationToken>,
    closing: HashMap<String, Vec<RequestId>>,
    releases: JoinSet<String>,
    jobs: JoinSet<Finished>,
}

/// Serve Agent Client Protocol v1 over stdio until EOF or output shutdown.
pub async fn serve(
    settings: Settings,
    mode: Mode,
    model: String,
    effort: String,
) -> anyhow::Result<()> {
    serve_at(settings, mode, model, effort, None).await
}
/// Optionally direct new ACP sessions to an explicitly launched checkout. Loads remain exact-cwd.
pub async fn serve_at(
    settings: Settings,
    mode: Mode,
    model: String,
    effort: String,
    checkout: Option<std::path::PathBuf>,
) -> anyhow::Result<()> {
    let mut input = wire::input();
    let (out, writer) = Output::start();
    let mut d = Dispatcher {
        defaults: Defaults {
            checkout,
            settings,
            mode,
            model,
            effort,
        },
        out,
        initialized: false,
        notices: None,
        ready: HashMap::new(),
        busy: HashMap::new(),
        closing: HashMap::new(),
        releases: JoinSet::new(),
        jobs: JoinSet::new(),
    };
    let mut failure = None;
    loop {
        tokio::select! {
            biased;
            _=d.out.closed.cancelled()=>break,
            Some(done)=d.jobs.join_next(),if !d.jobs.is_empty()=>{
                let done = match done {Ok(v)=>v,Err(e)=>{failure=Some(e);break;}};
                d.out.reply(done.id,done.result).await;
                if let Some(agent)=done.lane {
                    let sid=agent.session.meta.id.clone();
                    d.busy.remove(&sid);
                    if d.closing.contains_key(&sid) {
                        d.release(sid,agent);
                    } else {
                        if let Some(subscriptions) = &mut d.notices {
                            subscriptions.attach(&agent);
                        }
                        d.ready.insert(sid,agent);
                    }
                } else if let Some(sid) = done.opening {
                    d.busy.remove(&sid);
                    d.closed(&sid).await;
                }
            }
            Some(done)=d.releases.join_next(),if !d.releases.is_empty()=> {
                let sid = match done {Ok(v)=>v,Err(e)=>{failure=Some(e);break;}};
                d.closed(&sid).await;
            }
            frame=input.recv()=>match frame {
                None=>break,
                Some(frame)=>d.receive(frame).await,
            }
        }
    }
    d.out.closed.cancel();
    d.notices = None;
    // Let the normal interruption path reap subprocesses and repair/save history.
    let drain = async {
        while let Some(done) = d.jobs.join_next().await {
            match done {
                Ok(Finished {
                    lane: Some(agent), ..
                }) => {
                    d.ready.insert(agent.session.meta.id.clone(), agent);
                }
                Err(e) => {
                    failure.get_or_insert(e);
                }
                _ => {}
            }
        }
    };
    if tokio::time::timeout(std::time::Duration::from_secs(15), drain)
        .await
        .is_err()
    {
        d.jobs.shutdown().await;
    }
    tokio::join!(release(d.ready.drain().map(|(_, agent)| agent)), async {
        while let Some(done) = d.releases.join_next().await {
            if let Err(e) = done {
                failure.get_or_insert(e);
            }
        }
    });
    drop(d);
    tokio::time::timeout(std::time::Duration::from_secs(11), writer).await??;
    if let Some(e) = failure {
        return Err(e.into());
    }
    Ok(())
}

async fn release(agents: impl Iterator<Item = Lane>) {
    // Drop the agents and their locks before waiting on idle MCP servers.
    let mut clients = Vec::new();
    for mut agent in agents {
        if let Err(error) = agent.leave_workspace().await {
            eprintln!("ACP workspace departure failed: {error}");
        }
        clients.extend(agent.into_runner().bindings.clients());
    }
    let close = stream::iter(clients).for_each_concurrent(32, |client| async move {
        let _ = client.cancel().await;
    });
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), close).await;
}
