//! Crash evidence for a single admission. The existing, opaque command ID
//! tags tracked commands. Legacy sequential IDs never certify quiescence.
//! This is not a lock: only the roster admits a command.
use process_wrap::tokio::CommandWrap;
use std::{io, sync::Arc};
#[cfg(unix)]
#[path = "writers/unix.rs"]
mod os;
#[cfg(windows)]
#[path = "writers/windows.rs"]
mod os;

const TAG: u64 = 0xf100_0000_0000_0000;
const MASK: u64 = 0x00ff_ffff_ffff_ffff;

#[derive(Clone, Debug)]
pub(crate) struct Writers {
    pub(crate) id: u64,
    group: Arc<os::Group>,
    dispatch: Arc<()>,
}

#[derive(Clone, Default)]
struct Scope {
    groups: Vec<Writers>,
    reserved: bool,
}

tokio::task_local! { static ACTIVE: Scope; }

impl Writers {
    pub(crate) fn settled(&self, sid: uuid::Uuid) -> bool {
        if Arc::strong_count(&self.dispatch) != 1 {
            return false;
        }
        // Only reached for a confirmed abandoned grant. Stop the reusable
        // notebook, too: an idle leader cannot certify a cancelled evaluation.
        #[cfg(windows)]
        if matches!(quiet(self.id, sid), Ok(false)) {
            self.group.stop_abandoned();
        }
        matches!(quiet(self.id, sid), Ok(true))
    }
    #[cfg(windows)]
    pub(crate) fn next_command(&self) -> Self {
        Self {
            id: TAG | (uuid::Uuid::new_v4().as_u128() as u64 & MASK),
            group: self.group.clone(),
            dispatch: Arc::new(()),
        }
    }
    pub(crate) fn new(sid: uuid::Uuid) -> io::Result<Self> {
        let id = TAG | (uuid::Uuid::new_v4().as_u128() as u64 & MASK);
        let group = Arc::new(os::Group::create(id, sid)?);
        Ok(Self {
            id,
            group,
            dispatch: Arc::new(()),
        })
    }
}

pub(crate) async fn track<T>(groups: Vec<Writers>, work: impl Future<Output = T>) -> T {
    track_command(groups, true, work).await
}

pub(crate) async fn track_command<T>(
    groups: Vec<Writers>,
    reserved: bool,
    work: impl Future<Output = T>,
) -> T {
    // Nested rollback can affect both the source and newly created checkout.
    let mut all = ACTIVE.try_with(Clone::clone).unwrap_or_default();
    all.groups.extend(groups);
    all.reserved |= reserved;
    ACTIVE.scope(all, work).await
}

/// A reusable editor server belongs to the session, not the command
/// which happened to make the first MCP request.
pub(crate) async fn session_scope<T>(work: impl Future<Output = T>) -> T {
    ACTIVE.scope(Scope::default(), work).await
}

/// Peered cells must not start jobs that outlive their execution, even
/// when a read has no writer group and takes no path reservation.
pub(super) fn coordinated() -> bool {
    ACTIVE.try_with(|_| ()).is_ok()
}

// A prestarted process cannot inherit a command's writer group.
pub(super) fn has_reservation() -> bool {
    ACTIVE.try_with(|scope| scope.reserved).unwrap_or(false)
}

pub(super) fn attach(cmd: &mut CommandWrap) {
    let _ = ACTIVE.try_with(|scope| os::attach(cmd, &scope.groups));
}

pub(crate) fn quiet(id: u64, sid: uuid::Uuid) -> io::Result<bool> {
    if id & !MASK != TAG {
        return Ok(false);
    }
    os::quiet(id, sid)
}

pub(crate) fn retire(id: u64) {
    if id & !MASK == TAG {
        os::retire(id);
    }
}

#[cfg(windows)]
pub(crate) fn session_quiet(sid: uuid::Uuid) -> io::Result<bool> {
    os::quiet(0, sid)
}

// On Unix each new reservation publishes its own session IDs. A reused
// notebook doesn't fork again, so register it before handing it a new cell.
#[cfg(unix)]
pub(super) fn reuse(pid: u32) -> io::Result<()> {
    ACTIVE
        .try_with(|scope| os::reuse(pid, &scope.groups))
        .unwrap_or(Ok(()))
}

#[cfg(unix)]
pub(crate) use os::Owner;
#[cfg(unix)]
pub(super) use os::alone;

#[cfg(test)]
#[tokio::test]
async fn nested_read_does_not_hide_a_write_reservation() {
    assert!(!has_reservation());
    track(Vec::new(), async {
        track_command(Vec::new(), false, async {
            assert!(has_reservation());
        })
        .await;
    })
    .await;
    assert!(!has_reservation());
}
