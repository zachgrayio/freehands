//! Standalone operations share the real reservation gate, including with ACP.
//! Never wait on a second workspace while holding the first.
use super::{Paths, PeerHandle, ReservationGuard, Update, undo::resolved};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) struct Leases(Vec<(PathBuf, PeerHandle, ReservationGuard)>);
impl Leases {
    // A merge or removal can write to either checkout.
    pub(crate) async fn track<T>(&self, work: impl Future<Output = T>) -> T {
        let groups = self
            .0
            .iter()
            .filter_map(|(_, _, g)| g.writers.clone())
            .collect();
        crate::shell::writers::track(groups, work).await
    }

    pub async fn acquire(home: &Path, roots: &[&Path]) -> Result<Self> {
        std::fs::create_dir_all(home)?;
        let home = resolved(home)?;
        let mut dirs = roots
            .iter()
            .map(|d| resolved(d))
            .collect::<Result<Vec<_>>>()?;
        dirs.sort_by_cached_key(|p| Sha256::digest(p.to_string_lossy().as_bytes()));
        dirs.dedup();
        // A competing admission may only be holding the gate for a few
        // microseconds. Retry the entire set, never sleep holding a subset.
        for delay in [20, 60] {
            if let Ok(leases) = Self::attempt(&home, &dirs).await {
                return Ok(leases);
            }
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        Self::attempt(&home, &dirs).await
    }
    async fn attempt(home: &Path, dirs: &[PathBuf]) -> Result<Self> {
        let mut set = Self(vec![]);
        for dir in dirs {
            let id = Uuid::new_v4();
            let grant = async {
                let mut h = PeerHandle::connect(home, dir, id).await?;
                let seen = h.observe().await?;
                let guard = h
                    .reserve(
                        &seen,
                        Paths::workspace(),
                        // A join can race the final membership sweep. Reuse the
                        // observation rather than starting another epoch on
                        // every busy reply. Never wait holding a partial set.
                        if set.0.is_empty() {
                            Duration::from_millis(200)
                        } else {
                            Duration::ZERO
                        },
                        &CancellationToken::new(),
                        || {},
                    )
                    .await?;
                Ok::<_, anyhow::Error>((h, guard))
            }
            .await;
            match grant {
                Ok((h, g)) => set.0.push((dir.clone(), h, g)),
                Err(e) => {
                    set.release(&[], "").await?;
                    return Err(e.context(format!(
                        "Cannot reserve {}. Finish active edits first",
                        dir.display()
                    )));
                }
            }
        }
        Ok(set)
    }
    pub async fn other_sessions(&self, root: &Path, own: &str) -> Result<bool> {
        let (_, handle, _) = self
            .0
            .iter()
            .find(|e| e.0 == root)
            .ok_or_else(|| anyhow::anyhow!("Missing worktree reservation"))?;
        Ok(handle
            .view()
            .await?
            .borrow()
            .peers
            .iter()
            .any(|p| p.id != own))
    }
    pub async fn exclusive(&self, root: &Path, own: Option<&str>) -> Result<()> {
        let (_, handle, _) = self
            .0
            .iter()
            .find(|e| e.0 == root)
            .ok_or_else(|| anyhow::anyhow!("Missing worktree reservation"))?;
        handle.fence(own.map(Uuid::parse_str).transpose()?).await
    }
    pub async fn release(self, changed: &[&Path], summary: &str) -> Result<()> {
        let mut result = Ok(());
        for (dir, h, g) in self.0.into_iter().rev() {
            let dirty = changed.contains(&dir.as_path());
            result = result.and(g.complete(dirty.then(Paths::workspace)).await);
            if dirty {
                let _ = h
                    .update(Update::Edited(
                        vec![".".into()],
                        String::new(),
                        String::new(),
                        summary.chars().take(128).collect(),
                    ))
                    .await;
            }
            result = result.and(h.leave().await);
        }
        result
    }
}

impl super::Peering {
    pub(crate) async fn leave(self) -> Result<()> {
        self.handle.leave().await
    }
    pub(crate) async fn depart(self, where_to: &Path) -> Result<()> {
        let _ = self
            .handle
            .update(Update::Say(
                None,
                format!("Moved to {}", where_to.display()),
            ))
            .await;
        self.handle.leave().await
    }

    // The short-lived lifecycle participant still owns main's workspace gate.
    // Give the returning session its own generation and public summary too,
    // so the next observation isn't just a departed participant's UUID.
    pub(crate) async fn announce_merge(&self, notice: &str) -> Result<()> {
        self.handle
            .read()
            .complete(Some(Paths::workspace()))
            .await?;
        self.handle
            .update(Update::Edited(
                vec![".".into()],
                String::new(),
                String::new(),
                notice.into(),
            ))
            .await?;
        self.handle.update(Update::Say(None, notice.into())).await
    }
}
