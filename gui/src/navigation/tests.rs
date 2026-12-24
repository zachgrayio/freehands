use super::sidebar::filtered;
use super::*;
#[test]
fn only_local_open_sessions_have_dots_and_count_as_active() {
    let mut group = Workspace {
        path: "project".into(),
        managed: false,
        sessions: vec![],
    };
    for state in [
        AgentState::Stopped,
        AgentState::Starting,
        AgentState::Idle,
        AgentState::Working,
        AgentState::Stopping,
        AgentState::Elsewhere,
    ] {
        assert_eq!(state.label() == "●", state.running());
        group.sessions.push(SessionEntry {
            state,
            id: format!("{state:?}"),
            title: String::new(),
            active: false,
        });
    }
    assert_eq!(group.active_count(), 2);
}

#[test]
fn filter_matches_path_or_title_without_losing_selection() {
    let group = Workspace {
        path: "Team/Client".into(),
        managed: true,
        sessions: (0..8)
            .map(|i| SessionEntry {
                id: i.to_string(),
                title: format!("Session {i}"),
                active: i == 7,
                state: AgentState::Stopped,
            })
            .collect(),
    };
    assert_eq!(filtered(&group, ""), group.sessions);
    assert_eq!(filtered(&group, "team/cli"), group.sessions);
    assert_eq!(filtered(&group, "ion 7"), group.sessions[7..]);
    assert!(filtered(&group, "unmatched").is_empty());
}

#[test]
fn nested_session_requires_folder_preview_instead_of_empty_worktree_removal() {
    let mut groups = [
        Workspace {
            path: "repo/topic".into(),
            managed: true,
            sessions: vec![],
        },
        Workspace {
            path: "repo/topic-old".into(),
            managed: false,
            sessions: vec![SessionEntry {
                id: "hidden".into(),
                title: "nested".into(),
                active: false,
                state: AgentState::Stopped,
            }],
        },
    ];
    assert!(sidebar::empty_worktree(&groups, &groups[0].path));
    groups[1].path = groups[0].path.join("nested");
    assert!(!sidebar::empty_worktree(&groups, &groups[0].path));
}

#[test]
fn full_menu_reports_rejection_without_replacing_prior_click() {
    let (tx, mut rx) = mpsc::channel(1);
    assert!(enqueue(&tx, Action::View(Tab::Chat)).is_ok());
    assert!(enqueue(&tx, Action::Delete("test".into())).is_err());
    assert!(matches!(rx.try_recv(), Ok(Action::View(Tab::Chat))));
    assert!(enqueue(&tx, Action::View(Tab::Processes)).is_ok());
}

#[test]
fn preview_keeps_background_workers_and_elsewhere_visible_after_switching() {
    let mut rows: Vec<_> = (0..9)
        .map(|i| SessionEntry {
            id: i.to_string(),
            title: i.to_string(),
            active: i == 0,
            state: AgentState::Stopped,
        })
        .collect();
    rows[6].state = AgentState::Working;
    rows[7].state = AgentState::Idle;
    rows[8].state = AgentState::Elsewhere;
    assert_eq!(
        sidebar::preview(&rows)
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["0", "1", "2", "3", "4", "6", "7", "8"]
    );
}

#[tokio::test]
async fn sidebar_receives_new_sessions_after_many_window_updates() {
    use zgui::reactive::{Mounted, flush, install};

    install().ok();
    let window = Mounted::new();
    let (tx, rx) = watch::channel(Chrome::default());
    let nav = window.with(|| Navigation::new(mpsc::channel(1).0, rx, NodeRef::new()));
    // Like the native event loop, pump ZGUI without yielding to Tokio. Deliver
    // each update separately so watch cannot coalesce them into one change.
    for _ in 0..256 {
        tx.send_modify(|s| s.ready = !s.ready);
        flush();
    }
    tx.send_modify(|s| {
        s.workspaces = Arc::new(vec![Workspace {
            path: "repo".into(),
            managed: false,
            sessions: vec![SessionEntry {
                id: "new".into(),
                title: "New session".into(),
                active: true,
                state: AgentState::Starting,
            }],
        }]);
    });
    flush();
    nav.state
        .with_untracked(|s| assert_eq!(s.workspaces, tx.borrow().workspaces));
    window.unmount();
}

#[test]
fn heading_can_reveal_leftover_folders_without_duplicate_workspace_rows() {
    let active = Workspace {
        path: "one".into(),
        managed: false,
        sessions: vec![],
    };
    let leftovers = [PathBuf::from("one"), PathBuf::from("two")];
    assert_eq!(
        sidebar::workspace_paths(std::slice::from_ref(&active), &leftovers, false),
        [PathBuf::from("one")]
    );
    assert_eq!(
        sidebar::workspace_paths(&[active], &leftovers, true),
        leftovers
    );
}

#[test]
fn sidebar_drag_width_is_clamped() {
    use super::{SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, SIDEBAR_WIDTH, sidebar_width};
    assert_eq!(sidebar_width(SIDEBAR_WIDTH), 268.);
    assert_eq!(sidebar_width(0.), SIDEBAR_MIN_WIDTH);
    assert_eq!(sidebar_width(-100.), SIDEBAR_MIN_WIDTH);
    assert_eq!(sidebar_width(10_000.), SIDEBAR_MAX_WIDTH);
    assert_eq!(sidebar_width(333.), 333.);
}
