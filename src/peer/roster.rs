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
type Board = PortFactory<Ipc, u8>;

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

// On Windows the monitor file appears before its ACL and owner lock are
// installed. A concurrent last-owner scan can misidentify it as dead. Share
// the startup fence across processes in the same IPC home; never hold the
// roster writer while waiting for it. The OS drops the lock on process exit.
#[cfg(windows)]
fn startup_guard(home: &FsPath) -> Result<std::fs::File> {
    let dir = home.join("peers");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("startup.lock");
    let deadline = Instant::now() + JOIN_TIMEOUT;
    loop {
        if let Some(guard) = crate::storage::try_lock(&path)? {
            return Ok(guard);
        }
        ensure!(
            Instant::now() < deadline,
            "Peer monitor initialization timed out"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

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

#[cfg(windows)]
fn short_root() -> Result<std::path::PathBuf> {
    use std::os::windows::fs::MetadataExt;
    let path = std::env::home_dir()
        .context("Missing Windows user profile")?
        .join(".fh-wake");
    std::fs::create_dir_all(&path)?;
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_dir() && m.file_attributes() & 0x400 == 0,
        "Invalid wake directory: {}",
        path.display()
    );
    Ok(path)
}

fn configured_node(home: &FsPath, name: &str, wake: bool) -> Result<Node<Ipc>> {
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
        alternate = short_root()?;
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
    Ok(NodeBuilder::new()
        .name(&NodeName::new(name)?)
        .config(&cfg)
        .signal_handling_mode(SignalHandlingMode::Disabled)
        .create::<Ipc>()?)
}

#[cfg(test)]
fn open(node: &Node<Ipc>, name: &ServiceName) -> Result<Board> {
    open_roster(node, name, [0; 16])
}

fn open_roster(node: &Node<Ipc>, name: &ServiceName, workspace: [u8; 16]) -> Result<Board> {
    // On Windows creation spans several files and ACL updates. Do not let
    // two local creators both observe a partially initialized backing store.
    #[cfg(windows)]
    let _opening = {
        static OPEN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        OPEN.lock()
            .map_err(|_| anyhow::anyhow!("Roster opener panicked"))?
    };
    let start = Instant::now();
    let mut open_only = false;
    loop {
        match node
            .service_builder(name)
            .blackboard_opener::<u8>()
            .max_readers(16)
            .max_nodes(24)
            .open()
        {
            Ok(board) => return Ok(board),
            // A concurrent creator may not have finished opening all backing
            // stores yet. Once we see an incomplete service, only retry open:
            // never replace a potentially live roster, even if it disappears.
            Err(BlackboardOpenError::ServiceInCorruptedState) => open_only = true,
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
                    Ok(board) => return Ok(board),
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
        ensure!(start.elapsed() < JOIN_TIMEOUT, "Roster opening timed out");
        thread::sleep(
            (start.elapsed() / 4).clamp(Duration::from_millis(2), Duration::from_millis(50)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        process::{Command, Stdio},
    };
    const HOLDER: &str = "FREEHAND_TEST_ROSTER_HOLDER";
    const NAME: &str = "fh/0123456789abcdef/roster";

    #[test]
    fn holder() -> Result<()> {
        let Some(home) = std::env::var_os(HOLDER) else {
            return Ok(());
        };
        let node = node(FsPath::new(&home))?;
        let board = open(&node, &NAME.try_into()?)?;
        let writer = board.writer_builder().create()?;
        let _entry = if std::env::var_os("FREEHAND_TEST_WITH_ENTRY").is_some() {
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
        if std::env::var_os("FREEHAND_TEST_ENTRY_ONLY").is_some() {
            drop(writer);
        }
        println!("READY:{}", node.id().value());
        std::io::stdout().flush()?;
        thread::sleep(Duration::from_secs(10));
        anyhow::bail!("Expected parent to terminate this child")
    }

    #[test]
    fn abandoned_mutable_entry_after_writer_drop() -> Result<()> {
        ensure!(crash(true, true)?);
        Ok(())
    }

    fn crash(with_entry: bool, entry_only: bool) -> Result<bool> {
        let home = tempfile::tempdir()?;
        let node = node(home.path())?;
        let board = open(&node, &NAME.try_into()?)?;
        let reader = board.reader_builder().create()?;
        let value = reader.entry::<Roster>(&0)?;
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.args(["--exact", "peer::roster::tests::holder", "--nocapture"])
            .env(HOLDER, home.path())
            .stdout(Stdio::piped());
        if with_entry {
            cmd.env("FREEHAND_TEST_WITH_ENTRY", "1");
        }
        if entry_only {
            cmd.env("FREEHAND_TEST_ENTRY_ONLY", "1");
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
        let start = Instant::now();
        let mut removed = None;
        while removed.is_none() {
            Node::<Ipc>::list(node.config(), |state| {
                if Some(state.node_id().value()) == holder
                    && let NodeState::Dead(dead) = state
                {
                    match dead.try_remove_stale_resources() {
                        Err(
                            iceoryx2::node::NodeCleanupFailure::AnotherInstanceIsCleaningUpTheNode,
                        ) => (),
                        result => removed = Some(result),
                    }
                }
                CallbackProgression::Continue
            })?;
            ensure!(
                start.elapsed() < Duration::from_secs(4),
                "Dead node was not detected"
            );
            thread::sleep(Duration::from_millis(5));
        }
        removed
            .expect("detected dead holder")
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
