//! The roster must outlive its creator. A writer slot alone is not proof
//! that we can update the authoritative roster entry.
pub(super) mod gate;

use super::state::{PROTOCOL, Roster};
use anyhow::{Context, Result, ensure};
use iceoryx2::{
    prelude::*,
    service::{
        builder::blackboard::{BlackboardCreateError, BlackboardOpenError},
        port_factory::blackboard::PortFactory,
    },
};
use sha2::{Digest, Sha256};
use std::{
    path::Path as FsPath,
    thread,
    time::{Duration, Instant},
};

pub(super) type Ipc = ipc_threadsafe::Service;
type Factory = PortFactory<Ipc, u8>;
mod lifecycle_lock;
use lifecycle_lock::Board;

#[cfg(test)]
fn node(home: &FsPath) -> Result<Node<Ipc>> {
    named_node(home, "test")
}

pub(super) fn named_node(home: &FsPath, name: &str) -> Result<Node<Ipc>> {
    configured_node(home, name, false)
}

// The shortest supported sockaddr_un has 104 bytes. Leave room for a slash,
// 15-byte prefix, 39 decimal digits of listener ID, suffix and terminator.
// Only wake hints use this alternate node. State, membership, bus and RPC
// always use the canonical home, even if a short wake directory is unavailable.
const SOCKET_ROOT_LIMIT: usize = 46;
const BUS_CAPACITY: usize = 32;
// At capacity a Windows node scan touches many file-backed monitors. Bound
// registration, but allow for multiple scans when a node is still starting.
const JOIN_TIMEOUT: Duration = Duration::from_secs(if cfg!(windows) { 30 } else { 15 });

#[cfg(unix)]
fn state_root(root: &FsPath, hash: &str) -> Result<std::path::PathBuf> {
    // A connection name can include a 40-byte service hash and two decimal
    // u128 port IDs. iceoryx2 constructs it in a 255-byte Path even on Unix.
    const CONNECTION_BYTES: usize = 1 + 15 + 40 + 2 + 2 * 39 + 11;
    if root.as_os_str().len() + CONNECTION_BYTES <= 255 {
        return Ok(root.to_owned());
    }
    // Use an alias, not a second directory: roster state must remain under
    // the same canonical home, including for cleanup after a crashed owner.
    let alias = short_root()?.join(format!("state-{}", &hash[..32]));
    let target = root.canonicalize()?;
    match std::os::unix::fs::symlink(&target, &alias) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(
                alias.read_link()? == target,
                "Unexpected IPC alias: {}",
                alias.display()
            );
        }
        Err(e) => return Err(e.into()),
    }
    Ok(alias)
}

#[cfg(target_os = "macos")]
pub(super) mod darwin;
#[cfg(not(target_os = "macos"))]
pub(super) fn wake_node(home: &FsPath, name: &str) -> Result<Node<Ipc>> {
    configured_node(home, name, true)
}

#[cfg(unix)]
fn short_root() -> Result<std::path::PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    // SAFETY: geteuid has no arguments or preconditions.
    let uid = unsafe { libc::geteuid() };
    let path = std::path::PathBuf::from(format!("/tmp/fh-wake-{uid}"));
    if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&path)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0,
        "Expected a private wake directory: {}",
        path.display()
    );
    Ok(path)
}

#[cfg(unix)]
fn wake_root(_: &str) -> Result<std::path::PathBuf> {
    short_root()
}

#[cfg(windows)]
fn wake_root(hash: &str) -> Result<std::path::PathBuf> {
    use std::os::windows::fs::MetadataExt;
    let path = std::env::home_dir()
        .context("Missing Windows user profile")?
        .join(".fh-wake");
    fn prepare(path: &FsPath) -> Result<()> {
        std::fs::create_dir_all(path)?;
        let m = path.symlink_metadata()?;
        ensure!(
            m.is_dir() && m.file_attributes() & 0x400 == 0,
            "Invalid wake directory: {}",
            path.display()
        );
        Ok(())
    }
    prepare(&path)?;
    // Opening and closing a node scans every Windows file-backed monitor.
    // Avoid scanning unrelated homes when the socket path budget permits.
    let scoped = path.join(&hash[..12]);
    if scoped
        .to_str()
        .is_some_and(|p| p.len() <= SOCKET_ROOT_LIMIT)
    {
        prepare(&scoped)?;
        return Ok(scoped);
    }
    Ok(path)
}

fn configured_node(home: &FsPath, name: &str, wake: bool) -> Result<Node<Ipc>> {
    let cfg = node_config(home, wake)?;
    Ok(NodeBuilder::new()
        .name(&NodeName::new(name)?)
        .config(&cfg)
        .signal_handling_mode(SignalHandlingMode::Disabled)
        .create::<Ipc>()?)
}

pub(super) fn node_config(home: &FsPath, wake: bool) -> Result<Config> {
    let root = home.join("peers/iox2");
    std::fs::create_dir_all(&root)?;
    let root = root.to_str().context("IPC home is not UTF-8")?;
    let mut cfg = Config::default();
    // These are creation defaults, not minimums for opening a live service.
    // Older peers created the same bus with eight slots and no history.
    cfg.defaults.publish_subscribe.publisher_history_size = BUS_CAPACITY;
    cfg.defaults.publish_subscribe.subscriber_max_buffer_size = BUS_CAPACITY;
    let hash = format!("{:x}", Sha256::digest(root));
    let short = wake && root.len() > SOCKET_ROOT_LIMIT;
    #[cfg(unix)]
    let alias;
    let alternate;
    let path = if short {
        alternate = wake_root(&hash)?;
        let dir = alternate.to_str().context("Wake directory is not UTF-8")?;
        ensure!(
            dir.len() <= SOCKET_ROOT_LIMIT,
            "Wake directory exceeds socket path limit: {dir}"
        );
        dir
    } else {
        #[cfg(unix)]
        {
            alias = state_root(FsPath::new(root), &hash)?;
            alias.to_str().context("IPC alias is not UTF-8")?
        }
        #[cfg(windows)]
        root
    };
    cfg.global.set_root_path(&Path::new(path.as_bytes())?);
    let prefix = format!("{}{}_", if short { "fw" } else { "fh" }, &hash[..12]);
    cfg.global.prefix = FileName::new(prefix.as_bytes())?;
    // Keep the control and workspace socket paths below the AF_UNIX limit.
    cfg.global.service.event_connection_suffix = FileName::new(b".e")?;
    // Blind cleanup destroys the only proof of a crashed writer's identity
    // before the roster can check its children. Only the separate short wake
    // namespace has no state to protect.
    cfg.global.node.cleanup_dead_nodes_on_creation = short;
    cfg.global.node.cleanup_dead_nodes_on_destruction = short;
    cfg.global.service.cleanup_dead_nodes_on_open = short;
    Ok(cfg)
}

#[cfg(test)]
fn open(node: &Node<Ipc>, name: &ServiceName) -> Result<Board> {
    open_roster(node, name, [0; 16], || Ok(false))
}

#[derive(Debug)]
pub(crate) struct RosterUnavailable(&'static str);

impl std::fmt::Display for RosterUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for RosterUnavailable {}

fn open_roster(
    node: &Node<Ipc>,
    name: &ServiceName,
    workspace: [u8; 16],
    recover: impl FnOnce() -> Result<bool>,
) -> Result<Board> {
    let mut recover = Some(recover);
    let start = Instant::now();
    let lock = lifecycle_lock::Lifecycle::new(&lifecycle_lock::path(node, name))?;
    let mut open_only = false;
    let factory = loop {
        let guard = lock.acquire(start)?;
        match node
            .service_builder(name)
            .blackboard_opener::<u8>()
            .max_readers(16)
            .max_nodes(24)
            .open()
        {
            Ok(board) => break board,
            // A concurrent creator may not have finished opening all backing
            // stores yet. Once we see an incomplete service, only retry open:
            // never replace a potentially live roster, even if it disappears.
            Err(BlackboardOpenError::ServiceInCorruptedState) => {
                // Both lifecycle locks are held. Only a verified last-owner
                // cleanup may switch a retry back from open-only to create.
                if let Some(recover) = recover.take()
                    && Ipc::details(name, node.config(), MessagingPattern::Blackboard)?
                        .is_some_and(|s| s.dynamic_details.is_none())
                {
                    ensure!(
                        recover()?,
                        RosterUnavailable("Cannot rule out a live roster owner")
                    );
                    // A stale descriptor can outlast its node and service tag.
                    // Recheck after dead-node cleanup, which normally removes it.
                    if let Some(details) =
                        Ipc::details(name, node.config(), MessagingPattern::Blackboard)?
                    {
                        ensure!(
                            details.dynamic_details.is_none(),
                            RosterUnavailable("Roster changed during recovery")
                        );
                        // SAFETY: both lifecycle locks are held, the owner scan
                        // excluded every possible user of this exact roster,
                        // and no one can open it until we release the locks.
                        unsafe {
                            node.force_remove_service(name, MessagingPattern::Blackboard)?;
                        }
                    }
                    open_only = false;
                    continue;
                }
                open_only = true;
            }
            #[cfg(windows)]
            Err(
                BlackboardOpenError::InternalFailure | BlackboardOpenError::InsufficientPermissions,
            ) => open_only = true,
            Err(BlackboardOpenError::DoesNotExist) if open_only => (),
            Err(BlackboardOpenError::DoesNotExist) if !open_only => {
                match node
                    .service_builder(name)
                    .blackboard_creator::<u8>()
                    .max_readers(16)
                    .max_nodes(24)
                    .add(
                        0,
                        Roster {
                            version: PROTOCOL,
                            workspace,
                            ..Roster::default()
                        },
                    )
                    .create()
                {
                    Ok(board) => break board,
                    Err(
                        BlackboardCreateError::AlreadyExists
                        | BlackboardCreateError::IsBeingCreatedByAnotherInstance,
                    ) => (),
                    Err(BlackboardCreateError::ServiceInCorruptedState) => open_only = true,
                    // A concurrent Windows creator can still be setting the
                    // backing files' ACLs. The PAL can report that race as an
                    // internal failure instead of AlreadyExists. Only open the
                    // winner's service; never create a second roster on retry.
                    #[cfg(windows)]
                    Err(
                        BlackboardCreateError::InternalFailure
                        | BlackboardCreateError::InsufficientPermissions,
                    ) => open_only = true,
                    Err(e) => return Err(e.into()),
                }
            }
            Err(BlackboardOpenError::IsMarkedForDestruction) => (),
            Err(e) => return Err(e.into()),
        }
        drop(guard);
        // A missing backing store cannot be repaired by retrying open.
        // Allow a short publication race on Unix; Windows ACL setup and
        // file-backed cleanup can legitimately require the full deadline.
        let limit = if cfg!(unix) && open_only {
            Duration::from_millis(250)
        } else {
            JOIN_TIMEOUT
        };
        ensure!(
            start.elapsed() < limit,
            RosterUnavailable("Roster opening timed out")
        );
        thread::sleep(
            (start.elapsed() / 4).clamp(Duration::from_millis(2), Duration::from_millis(50)),
        );
    };
    Ok(Board::new(factory, lock))
}

// Iceoryx2 serializes cleanup across *all* nodes in a process, even with
// distinct homes. Keep deliberate owner deaths parallel, but give each case
// its own process, as the Windows core-test wrapper already does.
#[cfg(test)]
fn isolated_crash_case() -> Result<bool> {
    const CHILD: &str = "FREEHANDS_CRASH_CASE";
    let current = thread::current();
    let Some(case) = current.name().filter(|s| s.starts_with("peer::roster::")) else {
        // Single-threaded libtest can run the test directly on main.
        return Ok(false);
    };
    if cfg!(windows) || std::env::var(CHILD).as_deref() == Ok(case) {
        return Ok(false);
    }
    let result = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", case])
        .env(CHILD, case)
        .output()?;
    ensure!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains(case),
        "{case} failed: {result:?}"
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
    };
    const HOLDER: &str = "FREEHANDS_TEST_ROSTER_HOLDER";
    const NAME: &str = "fh/0123456789abcdef/roster";

    #[test]
    fn holder() -> Result<()> {
        let Some(home) = std::env::var_os(HOLDER) else {
            return Ok(());
        };
        let node = node(FsPath::new(&home))?;
        let board = open(&node, &NAME.try_into()?)?;
        let writer = board.writer_builder().create()?;
        let _entry = if std::env::var_os("FREEHANDS_TEST_WITH_ENTRY").is_some() {
            let entry = writer.entry::<Roster>(&0)?;
            entry.update_with_copy(Roster {
                version: PROTOCOL,
                revision: 41,
                ..Roster::default()
            });
            Some(entry)
        } else {
            None
        };
        if std::env::var_os("FREEHANDS_TEST_ENTRY_ONLY").is_some() {
            drop(writer);
        }
        println!("READY:{}", node.id().value());
        std::io::stdout().flush()?;
        std::io::stdin().read_line(&mut String::new())?;
        anyhow::bail!("Expected parent to terminate this child")
    }

    #[test]
    fn abandoned_mutable_entry_after_writer_drop() -> Result<()> {
        ensure!(crash(true, true)?);
        Ok(())
    }

    fn crash(with_entry: bool, entry_only: bool) -> Result<bool> {
        if isolated_crash_case()? {
            return Ok(true);
        }
        let home = tempfile::tempdir()?;
        let node = node(home.path())?;
        let board = open(&node, &NAME.try_into()?)?;
        let reader = board.reader_builder().create()?;
        let value = reader.entry::<Roster>(&0)?;
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.args(["--exact", "peer::roster::tests::holder", "--nocapture"])
            .env(HOLDER, home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if with_entry {
            cmd.env("FREEHANDS_TEST_WITH_ENTRY", "1");
        }
        if entry_only {
            cmd.env("FREEHANDS_TEST_ENTRY_ONLY", "1");
        }
        let mut child = cmd.spawn()?;
        let output = BufReader::new(child.stdout.take().expect("piped child output"));
        let holder = output
            .lines()
            .map_while(Result::ok)
            .find_map(|s| s.split_once("READY:")?.1.parse::<u128>().ok());
        let occupied = board.writer_builder().create().is_err();
        let _ = child.kill();
        child.wait()?;
        ensure!(
            holder.is_some() && occupied,
            "Child did not hold this roster"
        );
        // The process was reaped and no other cleaner runs in this case.
        let mut dead = None;
        Node::<Ipc>::list(node.config(), |state| {
            if Some(state.node_id().value()) == holder
                && let NodeState::Dead(node) = state
            {
                dead = Some(node);
            }
            CallbackProgression::Continue
        })?;
        dead.context("Dead node was not detected")?
            .try_remove_stale_resources()
            .context("Cleaning dead holder")?;
        ensure!(
            value.get().revision == if with_entry { 41 } else { 0 },
            "Roster replaced"
        );
        let writer = board
            .writer_builder()
            .create()
            .context("Recovering Writer")?;
        match writer.entry::<Roster>(&0) {
            Ok(entry) => entry.update_with_copy(Roster {
                version: PROTOCOL,
                revision: 42,
                ..Roster::default()
            }),
            Err(iceoryx2::port::writer::EntryHandleMutError::HandleAlreadyExists) => {
                // A recovered Writer does not imply a recovered entry. Never
                // replace the service: the original reader must still see 41.
                drop(writer);
                ensure!(
                    with_entry && value.get().revision == 41,
                    "Unexpected producer leak"
                );
                let reopened = open(&node, &NAME.try_into()?)?;
                let retry = reopened.writer_builder().create()?;
                ensure!(
                    retry.entry::<Roster>(&0).is_err(),
                    "Unexpected second roster"
                );
                ensure!(value.get().revision == 41, "Lost committed value");
                return Ok(false);
            }
            Err(e) => return Err(e.into()),
        }
        assert_eq!(value.get().revision, 42);
        Ok(true)
    }

    #[test]
    fn recover_writer() -> Result<()> {
        ensure!(crash(false, false)?);
        Ok(())
    }
    #[test]
    fn recover_entry_or_refuse_writes() -> Result<()> {
        if !crash(true, false)? {
            eprintln!("Roster still readable but blocked: producer not recovered");
        }
        Ok(())
    }
    #[test]
    fn require_entry_recovery() -> Result<()> {
        ensure!(
            crash(true, false)?,
            "Mutable roster entry was not recovered; cannot enable peering"
        );
        Ok(())
    }
}

#[cfg(test)]
mod lifecycle {
    use super::*;

    fn update(board: &Board, rev: u64) -> Result<()> {
        let writer = board.writer_builder().create()?;
        let entry = writer.entry::<Roster>(&0)?;
        entry.update_with_copy(Roster {
            version: PROTOCOL,
            revision: rev,
            ..Roster::default()
        });
        Ok(())
    }

    #[test]
    fn home_isolation_and_creator_departure() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let name = "fh/0000000000000000/roster".try_into()?;
        let creator = node(a.path())?;
        let initial = open(&creator, &name)?;
        update(&initial, 10)?;
        let n1 = node(a.path())?;
        let n2 = node(a.path())?;
        let first = open(&n1, &name)?;
        let second = open(&n2, &name)?;
        let r1 = first.reader_builder().create()?;
        let r2 = second.reader_builder().create()?;
        let other = node(b.path())?;
        let isolated = open(&other, &name)?;
        let separate = isolated.reader_builder().create()?;
        update(&isolated, 20)?;
        drop(initial);
        drop(creator);
        assert_eq!(r1.entry::<Roster>(&0)?.get().revision, 10);
        update(&first, 30)?;
        assert_eq!(r2.entry::<Roster>(&0)?.get().revision, 30);
        assert_eq!(separate.entry::<Roster>(&0)?.get().revision, 20);
        Ok(())
    }

    #[test]
    fn simultaneous_creators_share_one_writer() -> Result<()> {
        let home = tempfile::tempdir()?;
        let nodes = [node(home.path())?, node(home.path())?];
        for i in 0..32 {
            race_creators(&nodes, &format!("fh/{i:016x}/roster").as_str().try_into()?)?;
        }
        Ok(())
    }
    fn race_creators(nodes: &[Node<Ipc>; 2], name: &ServiceName) -> Result<()> {
        let barrier = std::sync::Barrier::new(2);
        let [first, second] = thread::scope(|s| {
            nodes
                .each_ref()
                .map(|n| {
                    s.spawn(|| {
                        barrier.wait();
                        open(n, name)
                    })
                })
                .map(|handle| handle.join().expect("roster opener"))
        });
        let (first, second) = (first?, second?);
        let occupied = first.writer_builder().create()?;
        assert!(second.writer_builder().create().is_err());
        drop(occupied);
        update(&second, 7)?;
        let reader = first.reader_builder().create()?;
        assert_eq!(reader.entry::<Roster>(&0)?.get().revision, 7);
        Ok(())
    }
}
