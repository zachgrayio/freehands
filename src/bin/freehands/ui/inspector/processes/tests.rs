use super::*;
use crate::ui::{host::Tab, shared::theme::Theme};
use crossterm::event::{KeyEvent, MouseEvent};
use serde_json::json;
use std::path::Path;

fn sample() -> Inspector {
    let mut v = Inspector::default();
    v.open(Tab::Processes, false);
    let live = json!({"command":"compile","output_file":"one","duration_s":15,"cpu":85,"ram":2,
        "members":[{"pid":12,"image":r"C:\bin\rustc.exe","created":100,"cpu":111.5,"bytes":1048576,"running":true},
        {"pid":9,"created":80,"image":"old.exe","running":false}]});
    let other = json!({"command":"link","output_file":"two","duration_s":3,"cpu":5,"ram":20});
    let saved = json!({"command":"previous","output_file":"three","exit_code":0,"cpu":99,"ram":99});
    let dir = Path::new("project");
    v.page.roots = vec![
        Node::session(
            "inactive",
            "saved",
            dir,
            vec![Node::job("inactive", &saved, &saved, Some((100, 0)))],
        ),
        Node::session(
            "live",
            "build",
            dir,
            vec![
                Node::job("live", &live, &live, None),
                Node::job("live", &other, &other, None),
                Node::job("live", &saved, &saved, Some((50, 0))),
            ],
        ),
    ];
    v.tree.rebuild(&v.page.roots);
    v
}
fn click(v: &mut Inspector, x: u16, y: u16) {
    for kind in [Mouse::Down(Left), Mouse::Up(Left)] {
        v.input(Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }));
    }
}
#[test]
fn live_first_filter_sort_fold_and_copy() {
    let mut v = sample();
    let p = Theme::Light.palette();
    for size in [(1, 1), (17, 4), (52, 15), (100, 26)] {
        v.draw(size, p);
    }
    assert_eq!(v.list.width, 100);
    assert_eq!((v.tree.running, v.tree.total), (2, 4));
    assert_eq!(v.tree.entries[0].node.session, "live");
    assert_eq!(v.tree.entries[1].node.label, "link");
    assert_eq!(v.tree.entries[3].node.label, "rustc.exe");
    assert_eq!(v.tree.entries[3].node.ram, Some(1.));
    assert_eq!(v.tree.entries[4].node.label, "old.exe");
    assert!(v.tree.entries[5].node.history && !v.tree.entries[5].open);
    click(&mut v, 19, 0); // Active
    assert!(v.tree.active && v.tree.entries.iter().all(|e| e.node.live));
    click(&mut v, 85, 1); // CPU heading
    assert_eq!(v.tree.entries[1].node.label, "compile");
    let y = v.list.y + 1;
    click(&mut v, 2, y);
    assert!(!v.tree.entries[1].open);
    v.tree.rebuild(&v.page.roots);
    assert_eq!(v.tree.selected, 1);
    assert!(!v.tree.entries[1].open);
    v.input(Event::Key(Key::Right.into()));
    assert!(v.tree.entries[1].open);
    v.input(Event::Key(KeyEvent::new(
        Key::Char('c'),
        KeyModifiers::CONTROL,
    )));
    assert_eq!(v.interaction.clipboard, "compile");
    assert!(
        matches!(v.input(Event::Key(Key::Enter.into())),Some(Intent::Resume(id)) if id=="live")
    );
    v.input(Event::Key(Key::Char('m').into()));
    assert_eq!(v.tree.entries[1].node.label, "link");
    v.input(Event::Key(Key::Char('a').into()));
    assert!(!v.tree.active);
    assert_eq!(v.tree.entries[0].node.session, "live");
    v.input(Event::Key(Key::End.into()));
    v.input(Event::Key(Key::Char(' ').into()));
    assert_eq!(
        v.tree.entries.last().expect("saved job").node.label,
        "previous"
    );
}
#[test]
fn saved_sessions_rank_by_actual_job_time_and_missing_samples_sort_last() {
    let job = |id: &str, ts, cpu| {
        let sample = json!({"output_file":id,"command":id,"cpu":cpu});
        Node::job(id, &sample, &sample, Some((ts, 0)))
    };
    let root = |id: &str, children| Node::session(id, id, Path::new("test"), children);
    let roots = vec![
        root("stale", vec![job("older", 5, Some(8))]),
        root(
            "new",
            vec![job("low", 3, Some(1)), job("missing", 10, None)],
        ),
    ];
    let mut t = Tree::default();
    t.rebuild(&roots);
    assert_eq!(t.entries[1].node.label, "missing");
    t.sort = Sort::Cpu;
    t.expanded.insert("new".into(), true);
    t.rebuild(&roots);
    assert_eq!(t.entries[0].node.session, "stale");
    assert_eq!(t.entries[3].node.label, "low");
    assert_eq!(t.entries[t.selected].node.session, "new");
}
