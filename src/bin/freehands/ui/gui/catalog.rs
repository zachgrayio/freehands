//! Project saved sessions and live worker state into sidebar entries.
use freehands::session::Meta;
use freehands_gui::{AgentState, SessionEntry, Workspace};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

// Disk scans never capture selection or worker state. Those may have changed
// by the time the scan finishes, or a worker may not have saved yet.
#[derive(Default)]
pub(super) struct Catalog {
    roots: Vec<PathBuf>,
    saved: Vec<Meta>,
    managed: HashSet<PathBuf>,
    pub(super) leftovers: Vec<PathBuf>,
}

impl Catalog {
    pub(super) fn load(home: &Path, launch: PathBuf) -> anyhow::Result<Self> {
        let mut roots = vec![launch.clone()];
        let mut managed = HashSet::new();
        let mut leftovers = Vec::new();
        if let Some(projects) = freehands::config(home)?["projects"].as_object() {
            for path in projects.keys().map(PathBuf::from) {
                if !path.is_absolute() || !path.is_dir() {
                    continue;
                }
                // Trust records and build files can outlive a linked checkout.
                // Only infer a row in our worktree store for a real checkout;
                // launch, saved sessions and live workers have their own rows.
                // Trust records use resolved paths, but home can be an alias
                // (e.g. /var versus /private/var on macOS). Compare the home
                // directory, not a possibly redirected worktrees subdirectory.
                if let Some(store) = path.ancestors().nth(2)
                    && store.ends_with("worktrees")
                    && let Some(base) = store.parent()
                    && (base == home || same_file::is_same_file(base, home).unwrap_or(false))
                {
                    let valid = freehands::workspace::worktree::Layout::discover(&path).is_ok_and(
                        |layout| layout.current == path && layout.is_managed(home).unwrap_or(false),
                    );
                    if !valid {
                        leftovers.push(path);
                        continue;
                    }
                    if !launch.starts_with(&path) {
                        managed.insert(path.clone());
                    }
                }
                roots.push(path);
            }
        }
        let saved = freehands::session::all(home)?;
        Ok(Self {
            roots,
            managed,
            leftovers,
            saved,
        })
    }

    pub(super) fn project<'a>(
        &self,
        selected: Option<&str>,
        workers: impl Iterator<Item = (&'a Meta, AgentState)>,
        external: &HashSet<String>,
    ) -> (Vec<Workspace>, Option<String>) {
        let mut folders = BTreeMap::<PathBuf, Vec<SessionEntry>>::new();
        for root in &self.roots {
            folders.entry(root.clone()).or_default();
        }
        let mut heading = None;
        let mut local: HashMap<_, _> = workers
            .map(|(m, state)| (m.id.as_str(), (m, state)))
            .collect();
        let mut add = |m: &Meta, state: AgentState, fallback: &str| {
            let title = if m.title.is_empty() {
                fallback
            } else {
                &m.title
            };
            let title = crate::ui::clean(title)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let active = selected == Some(m.id.as_str());
            let short: String = m.id.chars().take(8).collect();
            if active {
                heading = Some(format!("{}   ·   {}   {}", m.cwd.display(), short, title));
            }
            folders
                .entry(m.cwd.clone())
                .or_default()
                .push(SessionEntry {
                    title: if title.is_empty() { short } else { title },
                    state,
                    active,
                    id: m.id.clone(),
                });
        };
        for saved in &self.saved {
            if let Some((m, state)) = local.remove(saved.id.as_str()) {
                add(m, state, &saved.title);
            } else {
                let state = if external.contains(&saved.id) {
                    AgentState::Elsewhere
                } else {
                    AgentState::Stopped
                };
                add(saved, state, "");
            }
        }
        for (m, state) in local.into_values() {
            add(m, state, "");
        }
        let mut groups: Vec<_> = folders
            .into_iter()
            .map(|(path, mut sessions)| {
                // Selection and activity must not move a row.
                sessions.sort_by_cached_key(|entry| (entry.title.to_lowercase(), entry.id.clone()));
                Workspace {
                    managed: self.managed.contains(&path),
                    path,
                    sessions,
                }
            })
            .collect();
        // BTreeMap supplies the full-path tie break for equal folder names.
        groups.sort_by_cached_key(|w| {
            w.path
                .file_name()
                .unwrap_or(w.path.as_os_str())
                .to_string_lossy()
                .to_lowercase()
        });
        (groups, heading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freehands::session::{Mode, Session};

    #[tokio::test]
    async fn background_worktree_survives_a_stale_scan_and_an_external_session_is_discovered()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let launch = home.join("launch");
        let checkout = home.join("worktrees/repo/topic");
        let gone = home.join("worktrees/repo/gone");
        std::fs::create_dir_all(&launch)?;
        std::fs::create_dir_all(&checkout)?;
        let key = gone.to_str().expect("test path");
        freehands::configure(home, |v| v["projects"][key] = serde_json::json!("trusted"))?;
        let scan = || Catalog::load(home, launch.clone());
        let open =
            |path: &Path| Session::open(home, path, Mode::Local, "m".into(), "low".into(), None);
        let first = open(&launch)?;
        let stale = scan()?;
        let mut new = open(&checkout)?;
        let (starting, _) = stale.project(
            Some(&new.meta.id),
            std::iter::once((&new.meta, AgentState::Starting)),
            &HashSet::new(),
        );
        assert!(
            starting
                .iter()
                .flat_map(|w| &w.sessions)
                .any(|r| r.id == new.meta.id && r.active && r.state == AgentState::Starting)
        );
        new.save().await?;
        let view = |catalog: &Catalog| {
            catalog
                .project(
                    Some(&first.meta.id),
                    [
                        (&first.meta, AgentState::Idle),
                        (&new.meta, AgentState::Working),
                    ]
                    .into_iter(),
                    &HashSet::new(),
                )
                .0
        };
        for groups in [view(&stale), view(&scan()?)] {
            assert_eq!(groups.len(), 2);
            let rows = &groups
                .iter()
                .find(|w| w.path == checkout)
                .expect("new worktree")
                .sessions;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, new.meta.id);
            assert!(!rows[0].active);
            assert_eq!(rows[0].state, AgentState::Working);
        }
        assert_eq!(freehands::config(home)?["projects"][key], "trusted");
        let mut external = open(&checkout)?;
        external.save().await?;
        let id = external.meta.id.clone();
        drop(external);
        let external_row = || -> anyhow::Result<Option<SessionEntry>> {
            Ok(view(&scan()?)
                .into_iter()
                .flat_map(|g| g.sessions)
                .find(|row| row.id == id))
        };
        assert_eq!(
            external_row()?.expect("discovered").state,
            AgentState::Stopped
        );
        freehands::session::rename(home, &id, "new name")?;
        assert_eq!(external_row()?.expect("renamed").title, "new name");
        freehands::session::trash(home, &id)?;
        assert!(external_row()?.is_none());
        Ok(())
    }

    #[test]
    fn leftover_files_do_not_keep_a_removed_worktree_in_the_sidebar() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let launch = home.join("repo");
        let gone = home.join("worktrees/repo-12345678/newJIT");
        let ordinary = home.join("other/worktrees/repo/project");
        for path in [&launch, &gone, &ordinary] {
            std::fs::create_dir_all(path)?;
        }
        let leftover = gone.join("README.md");
        std::fs::write(&leftover, "keep")?;
        freehands::configure(home, |config| {
            for path in [&gone, &ordinary] {
                config["projects"][path.to_str().expect("test path")] =
                    serde_json::json!("trusted");
            }
        })?;
        let catalog = Catalog::load(home, launch)?;
        assert_eq!(catalog.leftovers.as_slice(), std::slice::from_ref(&gone));
        let (groups, _) = catalog.project(None, std::iter::empty(), &HashSet::new());
        assert!(!groups.iter().any(|w| w.path == gone));
        assert!(groups.iter().any(|w| w.path == ordinary));
        assert_eq!(std::fs::read_to_string(leftover)?, "keep");
        Ok(())
    }

    #[tokio::test]
    async fn empty_managed_worktree_is_available_from_the_workspace_row() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let root = home.join("repo");
        let repo = git2::Repository::init(&root)?;
        let sig = git2::Signature::now("Tester", "test@example.org")?;
        let tree = repo.find_tree(repo.index()?.write_tree()?)?;
        repo.commit(Some("HEAD"), &sig, &sig, "fixture", &tree, &[])?;
        freehands::workspace::set_trust(home, &root, true)?;
        let wt = freehands::workspace::worktree::add(home, &root, Some("settingsui"), None).await?;
        let scan = |home: &Path, launch| {
            Catalog::load(home, launch)
                .map(|c| c.project(None, std::iter::empty(), &HashSet::new()).0)
        };
        // Worktree creation resolves the destination. Exercise an equivalent
        // home spelling even when the system temp directory has no aliases.
        let alias = root.join("..");
        for base in [home, alias.as_path()] {
            let rows = scan(base, root.clone())?;
            assert!(
                rows.iter()
                    .any(|w| w.path == wt && w.sessions.is_empty() && w.managed)
            );
            assert_eq!(rows.iter().filter(|w| w.managed).count(), 1);
            assert!(scan(base, wt.clone())?.iter().all(|w| !w.managed));
        }
        Ok(())
    }

    #[tokio::test]
    async fn catalog_groups_by_full_path_without_a_global_limit() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path();
        let launch = home.join("launch");
        let empty = home.join("empty");
        let a = home.join("one/client app");
        let b = home.join("two/client app");
        for path in [&launch, &empty, &a, &b] {
            std::fs::create_dir_all(path)?;
        }
        freehands::configure(home, |v| {
            v["projects"][empty.to_str().expect("UTF-8 workspace path")] =
                serde_json::json!("untrusted")
        })?;
        let open = |path: &std::path::Path| {
            Session::open(
                home,
                path,
                Mode::Local,
                "model".into(),
                "medium".into(),
                None,
            )
        };
        for i in 0..12 {
            let mut saved = open(&a)?;
            saved.meta.title = match i {
                0 => "alpha".into(),
                1 => "Alpha".into(),
                _ => format!("Title {i}"),
            };
            saved.save().await?;
        }
        let mut active = open(&b)?;
        let (groups, heading) =
            Catalog::load(home, launch.clone())?.project(None, std::iter::empty(), &HashSet::new());
        assert!(heading.is_none());
        assert_eq!(
            groups
                .iter()
                .find(|g| g.path == a)
                .expect("saved workspace")
                .sessions
                .len(),
            12
        );
        for path in [&empty, &launch] {
            assert!(
                groups
                    .iter()
                    .any(|g| g.path == *path && g.sessions.is_empty())
            );
        }
        let order = |groups: &[freehands_gui::Workspace]| {
            groups
                .iter()
                .map(|g| {
                    (
                        g.path.clone(),
                        g.sessions.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let mut original = order(&groups);
        original.insert(1, (b.clone(), vec![active.meta.id.clone()]));
        let titles = &groups
            .iter()
            .find(|g| g.path == a)
            .expect("saved workspace")
            .sessions;
        assert!(
            titles
                .windows(2)
                .all(|w| (w[0].title.to_lowercase(), &w[0].id)
                    < (w[1].title.to_lowercase(), &w[1].id))
        );
        use freehands_gui::AgentState;
        let last = groups
            .iter()
            .find(|g| g.path == a)
            .expect("saved workspace")
            .sessions
            .last()
            .expect("last session")
            .id
            .clone();
        let background_meta = freehands::session::resolve(home, &last)?;
        for saved in [false, true] {
            if saved {
                active.meta.title = "Selected".into();
                active.save().await?;
            }
            let (groups, heading) = Catalog::load(home, launch.clone())?.project(
                Some(&active.meta.id),
                [
                    (&active.meta, AgentState::Idle),
                    (&background_meta, AgentState::Working),
                ]
                .into_iter(),
                &HashSet::new(),
            );
            let heading = heading.expect("active session heading");
            assert!(heading.contains(b.to_str().expect("UTF-8 workspace path")));
            assert!(heading.contains(&active.meta.id[..8]));
            let selected = groups
                .iter()
                .find(|g| g.path == b)
                .expect("selected workspace");
            assert_eq!(selected.sessions.len(), 1);
            assert!(selected.sessions[0].active);
            assert_eq!(selected.sessions[0].id, active.meta.id);
            assert_eq!(selected.sessions[0].state, AgentState::Idle);
            let background = groups
                .iter()
                .find(|g| g.path == a)
                .expect("background workspace")
                .sessions
                .last()
                .expect("last session");
            assert_eq!(order(&groups), original);
            assert_eq!(background.id, last);
            assert_eq!(background.state, AgentState::Working);
            assert!(!background.active);
        }
        let saved = freehands::session::all(home)?;
        for id in [&last, &active.meta.id, &last] {
            let selected = saved
                .iter()
                .find(|m| m.id == *id)
                .expect("saved session")
                .clone();
            let (groups, _) = Catalog::load(home, launch.clone())?.project(
                Some(&selected.id),
                std::iter::empty(),
                &HashSet::new(),
            );
            let marked: Vec<_> = groups
                .iter()
                .flat_map(|g| &g.sessions)
                .filter(|s| s.active)
                .map(|s| &s.id)
                .collect();
            assert_eq!(marked, [id]);
            assert_eq!(order(&groups), original);
        }
        Ok(())
    }
}
