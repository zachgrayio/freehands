//! Short-lived, read-only workspace discovery. Never register a CLI client as an editor.
use super::{
    bus::{self, Envelope, Message},
    roster::{Ipc, named_node},
    state::Member,
};
use crate::session::undo;
use anyhow::{Context, Result, ensure};
use iceoryx2::{node::NodeView, prelude::*};
use sha2::{Digest, Sha256};
use std::{
    path::Path as FsPath,
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Local workspace coordination via `freehands peer`.
#[derive(clap::Subcommand)]
#[non_exhaustive]
pub enum Command {
    /// List live participants and their public state as JSON.
    List,
    /// Ask the calling session to publish a short message.
    Say {
        /// Target an unambiguous session ID prefix.
        #[arg(long)]
        to: Option<String>,
        /// Public message (at most 1 KiB).
        message: String,
    },
    /// Query current context, including excerpts only if allowed by the sender.
    Context {
        /// Session ID prefix.
        id: String,
    },
    /// Display recent verified checkpoint patches.
    Diff {
        /// Session ID prefix.
        id: String,
    },
}
fn select(members: &[Member], prefix: &str) -> Result<Member> {
    let mut matches = members
        .iter()
        .filter(|m| Uuid::from_bytes(m.session).to_string().starts_with(prefix));
    let m = *matches.next().context("Peer not found")?;
    ensure!(
        !prefix.is_empty() && matches.next().is_none(),
        "Ambiguous session prefix"
    );
    Ok(m)
}

/// IDs advertised by live participants anywhere in this profile. This is only
/// a display hint; session locks still decide whether a resume is allowed.
#[cfg(feature = "gui")]
pub fn live_sessions(home: &FsPath) -> Result<std::collections::HashSet<String>> {
    let mut live = std::collections::HashSet::new();
    if !home.join("peers/iox2/nodes").is_dir() {
        return Ok(live);
    }
    let home = undo::resolved(home)?;
    // Listing needs only the namespace. Creating and dropping an observer on
    // every poll deletes monitor files under other concurrent Windows scans.
    let config = super::roster::node_config(&home, false)?;
    Node::<Ipc>::list(&config, |n| {
        if let NodeState::Alive(a) = n
            && let Some(details) = a.details()
            && let Some(name) = details.name().as_str().strip_prefix("fh/")
            && let Some((scope, session)) = name.split_once('/')
            && scope.len() == 16
            && u64::from_str_radix(scope, 16).is_ok()
            && let Ok(id) = Uuid::parse_str(session)
        {
            live.insert(id.to_string());
        }
        CallbackProgression::Continue
    })?;
    Ok(live)
}

/// Execute a user- or Bash-invoked peer command without starting an agent.
pub fn run(home: &FsPath, cwd: &FsPath, command: Command) -> Result<String> {
    let root = undo::resolved(cwd)?;
    let home = undo::resolved(home)?;
    let hash = Sha256::digest(root.to_str().context("Invalid workspace path")?);
    let workspace = hash[..16].try_into()?;
    let scope = format!("fh/{:016x}", u64::from_be_bytes(hash[..8].try_into()?));
    let node = named_node(&home, &format!("fh-cli/{}", std::process::id()))?;
    let instance = node.id().value().to_be_bytes();
    let mut members = vec![];
    Node::<Ipc>::list(node.config(), |n| {
        if let NodeState::Alive(a) = n
            && let Some(d) = a.details()
            && let Some(id) = d.name().as_str().strip_prefix(&format!("{scope}/"))
            && let Ok(sid) = Uuid::parse_str(id)
        {
            members.push(Member {
                session: *sid.as_bytes(),
                instance: a.id().value().to_be_bytes(),
                ..Default::default()
            });
        }
        CallbackProgression::Continue
    })?;
    members.sort_by_key(|m| m.session);
    let mut say = None;
    let targets = match &command {
        Command::List if members.is_empty() => return Ok("[]".into()),
        Command::List => members.clone(),
        Command::Context { id } | Command::Diff { id } => vec![select(&members, id)?],
        Command::Say { to, message } => {
            ensure!(
                !message.trim().is_empty() && message.len() <= 1024,
                "Expected a 1–1024 byte message"
            );
            let dir = std::env::var_os("FREEHANDS_SESSION")
                .context("Run peer say from a Freehands session")?;
            let id = FsPath::new(&dir)
                .file_name()
                .and_then(|s| s.to_str())
                .context("Missing sender session ID")?;
            say = Some((
                to.as_ref()
                    .map(|v| select(&members, v))
                    .transpose()?
                    .map(|m| m.instance),
                message.clone(),
            ));
            vec![select(&members, id)?]
        }
    };
    #[cfg(target_os = "macos")]
    let wake = super::roster::darwin::Wake::bind(instance)?;
    #[cfg(not(target_os = "macos"))]
    let wake_owner = super::roster::wake_node(&home, "fh-wake-cli")?;
    #[cfg(not(target_os = "macos"))]
    let wake = wake_owner
        .service_builder(&format!("{scope}/wake").as_str().try_into()?)
        .event()
        .open()?
        .notifier_builder()
        .create()?;
    let mut rows = vec![];
    for m in targets {
        let sid = Uuid::from_bytes(m.session);
        let client = node
            .service_builder(&format!("{scope}/p/{sid}").as_str().try_into()?)
            .request_response::<[u8], [u8]>()
            .open()?
            .client_builder()
            .initial_max_slice_len(2048)
            .create()?;
        let request = *Uuid::new_v4().as_bytes();
        let kind = if let Some((to, text)) = say.take() {
            Message::Relay {
                request,
                target: m.instance,
                to,
                text,
            }
        } else {
            Message::ContextReq {
                request,
                target: m.instance,
                include_recent: matches!(command, Command::Context { .. }),
            }
        };
        let bytes = bus::encode(&Envelope {
            workspace,
            session: [0; 16],
            instance,
            seq: 0,
            kind,
        })?;
        let mut loan = client.loan_slice(bytes.len())?;
        loan.payload_mut().copy_from_slice(&bytes);
        let pending = loan.send()?;
        #[cfg(target_os = "macos")]
        wake.send(m.instance, super::roster::gate::worker::exchange::REQUEST)?;
        #[cfg(not(target_os = "macos"))]
        wake.notify_with_custom_event_id(EventId::new(
            super::roster::gate::worker::exchange::REQUEST,
        ))?;
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            ensure!(
                Instant::now() < until,
                "Peer {sid} did not reply; delivery unconfirmed"
            );
            let Some(reply) = pending.receive()? else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let e = bus::receive(reply.payload(), workspace, instance, true)?;
            ensure!(
                e.instance == m.instance && e.session == m.session,
                "Peer restarted"
            );
            let Message::ContextRes {
                request: reply_id,
                snapshot,
                active_paths,
                notes,
                excerpts,
                generation,
                ..
            } = e.kind
            else {
                continue;
            };
            ensure!(request == reply_id, "Unexpected reply");
            if matches!(command, Command::Say { .. }) {
                return Ok("Published note (delivery unconfirmed)".into());
            }
            if matches!(command, Command::Diff { .. }) {
                return patches(&home, &root, &scope, sid, &notes);
            }
            // Keep the legacy JSON key for scripts consuming `peer context`.
            let row = serde_json::json!({
                "id": sid.to_string(), "title": snapshot.title, "phase": snapshot.phase,
                "task": snapshot.task, "outbox_md": snapshot.outbox_md,
                "shared_md": snapshot.outbox_md, "editing": active_paths,
                "edited": snapshot.edited, "generation": generation, "excerpts": excerpts
            });
            if matches!(command, Command::Context { .. }) {
                return Ok(serde_json::to_string_pretty(&row)?);
            }
            rows.push(row);
            break;
        }
    }
    Ok(serde_json::to_string_pretty(&rows)?)
}
fn patches(
    home: &FsPath,
    root: &FsPath,
    scope: &str,
    sid: Uuid,
    pairs: &[String],
) -> Result<String> {
    if pairs.is_empty() {
        return Ok("No verified shared checkpoints".into());
    }
    let name = root
        .file_name()
        .context("Missing workspace name")?
        .to_string_lossy();
    let db = git2::Repository::open_bare(
        home.join("snapshots")
            .join(format!("{name}-{}", &scope[3..])),
    )?;
    let session = home.join("sessions").join(sid.to_string());
    let mut out = Vec::new();
    for pair in pairs {
        let (a, b) = pair.split_once(' ').context("Invalid checkpoint pair")?;
        let paths = undo::command_paths(&session, a, b)?;
        for (name, claimed) in &paths {
            if !claimed {
                use std::io::Write;
                writeln!(out, "Observed only: {}", name.escape_debug())?;
            }
        }
        if !paths.values().any(|claimed| *claimed) {
            continue;
        }
        let tree = |id: &str| db.find_commit(git2::Oid::from_str(id)?)?.tree();
        let (before, after) = (tree(a)?, tree(b)?);
        db.diff_tree_to_tree(Some(&before), Some(&after), None)?
            .print(git2::DiffFormat::Patch, |delta, _, line| {
                let path = delta.new_file().path().and_then(FsPath::to_str);
                if path.and_then(|name| paths.get(name)) != Some(&true) {
                    return true;
                }
                if matches!(line.origin(), '+' | '-' | ' ') {
                    out.push(line.origin() as u8);
                }
                out.extend_from_slice(line.content());
                true
            })?;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(all(test, feature = "gui"))]
#[test]
fn gui_discovery_observes_without_registering_a_node() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = undo::resolved(dir.path())?;
    let root = home.join("peers/iox2");
    std::fs::create_dir_all(&root)?;
    assert!(live_sessions(&home)?.is_empty());
    assert!(root.read_dir()?.next().is_none());
    let id = Uuid::new_v4().to_string();
    let owner = named_node(&home, &format!("fh/0123456789abcdef/{id}"))?;
    assert_eq!(live_sessions(&home)?, std::collections::HashSet::from([id]));
    drop(owner);
    assert!(live_sessions(&home)?.is_empty());
    Ok(())
}
