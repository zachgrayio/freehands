//! Project saved sessions and live worker state into sidebar entries.
pub(super) type Catalog = (Vec<freehands_gui::Workspace>, Option<String>);

pub(super) fn build(
    home: &std::path::Path,
    launch: std::path::PathBuf,
    current: Option<freehands::session::Meta>,
    live: &std::collections::HashMap<String, freehands_gui::AgentState>,
) -> anyhow::Result<Catalog> {
    use freehands_gui::{SessionEntry, Workspace};
    use std::{collections::BTreeMap, path::PathBuf};
    let mut folders = BTreeMap::<PathBuf, Vec<SessionEntry>>::new();
    folders.entry(launch).or_default();
    if let Some(projects) = freehands::config(home)?["projects"].as_object() {
        for path in projects
            .keys()
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
        {
            folders.entry(path).or_default();
        }
    }
    let mut saved = freehands::session::all(home)?;
    let selected = current.as_ref().map(|m| m.id.clone());
    let mut heading = None;
    if let Some(mut active) = current {
        if let Some(index) = saved.iter().position(|m| m.id == active.id) {
            let meta = saved.swap_remove(index);
            if active.title.is_empty() {
                active.title = meta.title;
            }
        }
        let title = crate::ui::clean(&active.title)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        heading = Some(format!(
            "{}   ·   {}   {}",
            active.cwd.display(),
            active.id.chars().take(8).collect::<String>(),
            title
        ));
        saved.push(active);
    }
    for m in saved {
        let title = crate::ui::clean(&m.title)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        folders.entry(m.cwd).or_default().push(SessionEntry {
            title: if title.is_empty() {
                m.id.chars().take(8).collect()
            } else {
                title
            },
            state: live
                .get(&m.id)
                .copied()
                .unwrap_or(freehands_gui::AgentState::Stopped),
            active: selected.as_ref() == Some(&m.id),
            id: m.id,
        });
    }
    let mut groups: Vec<_> = folders
        .into_iter()
        .map(|(path, mut sessions)| {
            // Selection, activity and last-write time must not move a row.
            sessions.sort_by_cached_key(|entry| (entry.title.to_lowercase(), entry.id.clone()));
            Workspace { path, sessions }
        })
        .collect();
    // BTreeMap iteration supplies the full-path tie break for equal folder names.
    groups.sort_by_cached_key(|w| {
        w.path
            .file_name()
            .unwrap_or(w.path.as_os_str())
            .to_string_lossy()
            .to_lowercase()
    });
    Ok((groups, heading))
}

#[cfg(test)]
mod tests {
    use super::*;
    use freehands::session::{Mode, Session};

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
        let (groups, heading) = build(home, launch.clone(), None, &Default::default())?;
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
        let live = std::collections::HashMap::from([
            (last.clone(), AgentState::Working),
            (active.meta.id.clone(), AgentState::Idle),
        ]);
        for saved in [false, true] {
            if saved {
                active.meta.title = "Selected".into();
                active.save().await?;
            }
            let (groups, heading) = build(home, launch.clone(), Some(active.meta.clone()), &live)?;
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
            let (groups, _) = build(home, launch.clone(), Some(selected), &live)?;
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
