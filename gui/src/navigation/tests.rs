use super::sidebar::filtered;
use super::*;
#[test]
fn only_local_open_sessions_have_dots_and_count_as_active() {
    let mut group = Workspace {
        path: "project".into(),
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
fn full_menu_reports_rejection_without_replacing_prior_click() {
    let (tx, mut rx) = mpsc::channel(1);
    assert!(enqueue(&tx, Action::View(Tab::Chat)).is_ok());
    assert!(enqueue(&tx, Action::Delete("test".into())).is_err());
    assert!(matches!(rx.try_recv(), Ok(Action::View(Tab::Chat))));
    assert!(enqueue(&tx, Action::View(Tab::Processes)).is_ok());
}
