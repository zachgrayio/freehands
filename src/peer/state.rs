//! Each transaction constructs a whole new value. Never publish the transition
//! to idle separately from the changes that happened during the reservation.
use super::paths::Paths;
use anyhow::{Context, Result, ensure};
use iceoryx2::prelude::ZeroCopySend;

pub(super) const PROTOCOL: u16 = 2;
const HISTORY: usize = 32;
const PATHS: usize = 128;
const BYTES: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy, Default, ZeroCopySend)]
pub(super) struct Member {
    pub session: [u8; 16],
    pub instance: [u8; 16],
    pub joining: u8,
    pub active: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default, ZeroCopySend)]
pub(super) struct Roster {
    pub epoch: u64,
    pub revision: u64,
    // Sum of final generations of normally departed instances. Published
    // with removal, never separately from it or on the normal edit path.
    pub retired_generations: u64,
    pub last_recovery_epoch: u64,
    pub workspace: [u8; 16],
    pub version: u16,
    pub(super) count: u8,
    pub(super) members: [Member; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Default, ZeroCopySend)]
struct Span {
    start: u16,
    len: u16,
}

#[repr(C)]
#[derive(Clone, Copy, ZeroCopySend)]
struct Arena {
    bytes: [u8; BYTES],
    spans: [Span; PATHS],
    used: u16,
    count: u16,
}

impl Arena {
    const EMPTY: Self = Self {
        bytes: [0; BYTES],
        spans: [Span { start: 0, len: 0 }; PATHS],
        used: 0,
        count: 0,
    };

    fn add<'a>(&mut self, keys: impl Iterator<Item = &'a [u8]>) -> Option<Span> {
        let start = self.count;
        let mut count = usize::from(start);
        let mut used = usize::from(self.used);
        for key in keys {
            let end = used.checked_add(key.len())?;
            let slot = self.spans.get_mut(count)?;
            self.bytes.get_mut(used..end)?.copy_from_slice(key);
            *slot = Span {
                start: used as u16,
                len: key.len() as u16,
            };
            used = end;
            count += 1;
        }
        self.used = used as u16;
        self.count = count as u16;
        Some(Span {
            start,
            len: self.count - start,
        })
    }

    fn keys(&self, range: Span) -> impl Iterator<Item = &[u8]> {
        let start = usize::from(range.start);
        self.spans[start..start + usize::from(range.len)]
            .iter()
            .map(|s| {
                let offset = usize::from(s.start);
                &self.bytes[offset..offset + usize::from(s.len)]
            })
    }
}

// Changes are newest first and contiguous. Entry i belongs to generation
// `generation - i`; the eviction watermark defines the populated prefix.
#[repr(C)]
#[derive(Clone, Copy, ZeroCopySend)]
pub(super) struct PeerState {
    epoch: u64,
    revision: u64,
    generation: u64,
    evicted_through: u64,
    command: u64,
    workspace: [u8; 16],
    session: [u8; 16],
    instance: [u8; 16],
    version: u16,
    active: Span,
    changes: [Span; HISTORY],
    arena: Arena,
}
const _: () = assert!(
    size_of::<PeerState>() <= 8192,
    "PeerState exceeds shared-memory budget"
);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Decision {
    Clear,
    Wait,
    Revalidated,
    Conflict(Rejection),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Rejection {
    MembershipChanged,
    OwnerChanged,
    DepartedWriter,
    Recovery,
    HistoryExpired,
    OverlappingChange,
    Timeout,
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self {
            Self::MembershipChanged => "membership changed",
            Self::OwnerChanged => "session changed",
            Self::DepartedWriter => "a departed peer published changes",
            Self::Recovery => "workspace recovery",
            Self::HistoryExpired => "change history expired",
            Self::OverlappingChange => "overlapping changes",
            Self::Timeout => return f.write_str("[conflict] Peer reservation timed out"),
        };
        write!(
            f,
            "[conflict] Peer changes invalidated this request ({reason}). Read the affected files again."
        )
    }
}

impl std::error::Error for Rejection {}

#[derive(Clone, Copy)]
pub(super) struct Observation {
    pub instance: [u8; 16],
    pub generation: u64,
}

impl PeerState {
    pub fn idle(workspace: [u8; 16], session: [u8; 16], instance: [u8; 16], epoch: u64) -> Self {
        Self {
            epoch,
            workspace,
            session,
            instance,
            revision: 0,
            generation: 0,
            evicted_through: 0,
            command: 0,
            version: PROTOCOL,
            active: Span::default(),
            changes: [Span::default(); HISTORY],
            arena: Arena::EMPTY,
        }
    }

    pub fn for_epoch(mut self, epoch: u64) -> Result<Self> {
        self.epoch = epoch;
        self.revision = self.revision.checked_add(1).context("Revision overflow")?;
        Ok(self)
    }

    pub fn command(&self) -> u64 {
        self.command
    }

    pub fn busy(&self) -> bool {
        self.command != 0
    }

    // A dead member cannot acknowledge a new epoch. Only recovery may
    // inspect its older final value while the roster still requests an ack.
    pub fn validate_final(&self, roster: &Roster, member: &Member) -> Result<()> {
        let mut final_epoch = *roster;
        if member.joining == 1 && (1..roster.epoch).contains(&self.epoch) {
            final_epoch.epoch = self.epoch;
        }
        self.validate(&final_epoch, member)
    }

    pub fn validate(&self, roster: &Roster, member: &Member) -> Result<()> {
        ensure!(
            self.version == PROTOCOL
                && self.workspace == roster.workspace
                && self.session == member.session
                && self.instance == member.instance
                && self.epoch == roster.epoch,
            "Peer identity or epoch mismatch"
        );
        let count = self
            .generation
            .checked_sub(self.evicted_through)
            .context("Invalid generation")?;
        ensure!(
            count <= HISTORY as u64
                && usize::from(self.arena.count) <= PATHS
                && usize::from(self.arena.used) <= BYTES
                && self.busy() == (self.active.len != 0),
            "Invalid peer arena"
        );
        for span in &self.arena.spans[..usize::from(self.arena.count)] {
            ensure!(
                span.len > 0
                    && usize::from(span.start) + usize::from(span.len)
                        <= usize::from(self.arena.used),
                "Invalid peer path"
            );
        }
        for span in self.changes[..count as usize].iter().chain([&self.active]) {
            ensure!(
                usize::from(span.start) + usize::from(span.len) <= usize::from(self.arena.count),
                "Invalid peer range"
            );
        }
        Ok(())
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn paths(&self) -> Vec<String> {
        // Shared read markers are a wire detail, not user edit targets.
        if self
            .arena
            .keys(self.active)
            .eq([b".".as_slice(), b".\0read"])
        {
            return vec![];
        }
        self.arena
            .keys(self.active)
            .map(|k| String::from_utf8_lossy(k).replace('\0', "/"))
            .collect()
    }
    pub fn observe(&self) -> Observation {
        Observation {
            instance: self.instance,
            generation: self.generation,
        }
    }

    pub fn check(&self, observed: Observation, request: &Paths, latest_reads: bool) -> Decision {
        // The gate validates the live state's epoch against the current roster.
        // History belongs to a physical instance and survives acknowledgement.
        if self.version != PROTOCOL || observed.instance != self.instance {
            return Decision::Conflict(Rejection::OwnerChanged);
        }
        if !(self.evicted_through..=self.generation).contains(&observed.generation) {
            return Decision::Conflict(Rejection::HistoryExpired);
        }
        let reader = request.is_reader();
        let mut grant = Decision::Clear;
        for change in &self.changes[..(self.generation - observed.generation) as usize] {
            if request.overlaps(self.arena.keys(*change)) {
                // Never waive an unknown or workspace-wide change (e.g. a
                // cancelled writer, failed verification or oversized batch).
                if !reader || !latest_reads || self.arena.keys(*change).any(|k| k == b".") {
                    return Decision::Conflict(Rejection::OverlappingChange);
                }
                grant = Decision::Revalidated;
            }
        }
        let shared = reader && request.keys().eq(self.arena.keys(self.active));
        if !shared && request.overlaps(self.arena.keys(self.active)) {
            Decision::Wait
        } else {
            grant
        }
    }

    pub fn begin(&self, command: u64, requested: &Paths) -> Result<Self> {
        ensure!(
            command != 0 && self.command == 0 && requested.keys().len() > 0,
            "Invalid reservation"
        );
        let mut next = self.transition(command)?;
        next.active = next
            .arena
            .add(requested.keys())
            .context("Widen oversized requests before admission")?;
        next.retain(self, 0);
        Ok(next)
    }

    // An oversized request must overlap everything during the *check*,
    // not just get widened at publication after checking disjoint keys.
    pub fn fit(requested: Paths) -> Paths {
        if requested.keys().len() > PATHS
            || requested.keys().map(<[u8]>::len).sum::<usize>() > BYTES
        {
            Paths::workspace()
        } else {
            requested
        }
    }

    pub fn complete(&self, command: u64, changes: Option<&Paths>) -> Result<Self> {
        ensure!(
            command == self.command && (command != 0 || changes.is_some()),
            "Completion from a different command"
        );
        let mut next = self.transition(0)?;
        if let Some(changes) = changes {
            ensure!(changes.keys().len() > 0, "Use None for no changes");
            next.generation = self
                .generation
                .checked_add(1)
                .context("Generation overflow")?;
            next.changes[0] = next.arena.add(changes.keys()).unwrap_or_else(|| {
                next.arena
                    .add(Paths::workspace().keys())
                    .expect("empty arena fits root")
            });
        }
        next.retain(self, usize::from(changes.is_some()));
        Ok(next)
    }

    fn transition(&self, command: u64) -> Result<Self> {
        let mut next = Self::idle(self.workspace, self.session, self.instance, self.epoch);
        next.command = command;
        next.generation = self.generation;
        next.revision = self.revision.checked_add(1).context("Revision overflow")?;
        Ok(next)
    }

    fn retain(&mut self, old: &Self, mut used: usize) {
        let count = (old.generation - old.evicted_through) as usize;
        for range in &old.changes[..count] {
            if used == HISTORY {
                break;
            }
            let Some(copy) = self.arena.add(old.arena.keys(*range)) else {
                break;
            };
            self.changes[used] = copy;
            used += 1;
        }
        self.evicted_through = self.generation - used as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reservations_and_stale_observations() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = Paths::normalize(dir.path(), false, &["src/auth.rs"])?;
        let b = Paths::normalize(dir.path(), false, &["src/config.rs"])?;
        let idle = PeerState::idle([1; 16], [2; 16], [3; 16], 1);
        let seen = idle.observe();
        let editing = idle.begin(1, &a)?;
        let reader = idle.begin(2, &Paths::reader())?;
        assert_eq!(reader.check(seen, &Paths::reader(), false), Decision::Clear);
        assert_eq!(reader.check(seen, &a, false), Decision::Wait);
        assert_eq!(editing.check(seen, &Paths::reader(), false), Decision::Wait);
        assert_eq!(editing.check(seen, &a, false), Decision::Wait);
        assert_eq!(editing.check(seen, &b, false), Decision::Clear);
        assert!(editing.complete(2, None).is_err());
        assert_eq!(
            editing.complete(1, None)?.check(seen, &a, false),
            Decision::Clear
        );
        let mut state = editing.complete(1, Some(&a))?;
        assert_eq!(
            state.check(seen, &a, false),
            Decision::Conflict(Rejection::OverlappingChange)
        );
        assert_eq!(state.check(seen, &b, false), Decision::Clear);
        let refresh = state.observe();
        for _ in 0..HISTORY {
            state = state.begin(2, &a)?.complete(2, Some(&a))?;
        }
        assert_eq!(state.evicted_through, 1);
        assert_eq!(
            state.check(seen, &b, false),
            Decision::Conflict(Rejection::HistoryExpired)
        );
        assert_eq!(state.check(refresh, &b, false), Decision::Clear);
        state.instance = [9; 16];
        assert_eq!(
            state.check(refresh, &b, false),
            Decision::Conflict(Rejection::OwnerChanged)
        );
        Ok(())
    }

    #[test]
    fn whole_generations_or_workspace_invalidation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let names: Vec<_> = (0..=PATHS).map(|i| format!("file-{i}")).collect();
        let refs: Vec<_> = names.iter().map(String::as_str).collect();
        let full = Paths::normalize(dir.path(), false, &refs[..PATHS])?;
        let huge = Paths::normalize(dir.path(), false, &refs)?;
        let x = Paths::normalize(dir.path(), false, &["x"])?;
        let idle = PeerState::idle([1; 16], [2; 16], [3; 16], 1);

        let seen = idle.observe();
        let busy = idle.begin(2, &x)?.complete(2, Some(&full))?.begin(1, &x)?;
        assert_eq!(busy.evicted_through, 1);
        assert_eq!(
            busy.check(seen, &x, false),
            Decision::Conflict(Rejection::HistoryExpired)
        );
        assert_eq!(
            idle.begin(2, &x)?
                .complete(2, Some(&huge))?
                .check(seen, &x, false),
            Decision::Conflict(Rejection::OverlappingChange)
        );
        assert_eq!(PeerState::fit(huge), Paths::workspace());
        Ok(())
    }
}
