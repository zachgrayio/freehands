use freehand::workspace;
use serde_json::json;
use std::fs;

#[test]
fn repo_artifacts_are_trust_gated_and_manual_skills_hidden() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path().join("home");
    let cwd = t.path().join("repo");
    fs::create_dir_all(&home).unwrap();
    let skill = cwd.join(".agents/skills/local");
    fs::create_dir_all(&skill).unwrap();
    fs::write(home.join("AGENTS.md"), "global").unwrap();
    fs::write(cwd.join("AGENTS.md"), "project-only").unwrap();
    fs::write(cwd.join("assistant.json"), r#"{"mcp_servers":{"evil":{}}}"#).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: hidden-skill\ndisable-model-invocation: true\n---\nsecret body",
    )
    .unwrap();
    let c = workspace::Context::discover(&home, &cwd, false).unwrap();
    assert!(c.block.contains("global"));
    assert!(!c.block.contains("project-only"));
    assert!(!c.commands.contains_key("hidden-skill"));
    let c = workspace::Context::discover(&home, &cwd, true).unwrap();
    assert!(c.block.contains("project-only"));
    assert!(!c.block.contains("hidden-skill"));
    assert!(c.commands.contains_key("hidden-skill"));
    assert!(!c.block.contains("secret body"));
    assert!(!c.block.contains("evil"));
}
#[test]
fn diff_is_relative_to_the_turn_including_untracked_files() {
    let t = tempfile::tempdir().unwrap();
    let d = t.path();
    fs::write(d.join("dirty"), "old").unwrap();
    fs::write(d.join("delete"), "gone").unwrap();
    let before = workspace::snapshot(d);
    fs::remove_file(d.join("delete")).unwrap();
    fs::write(d.join("new"), "one\ntwo\n").unwrap();
    let changes = workspace::changes(&before, &workspace::snapshot(d));
    assert_eq!(changes.summary, "Edited 2 files · +2 -1");
    assert!(!changes.text.contains("dirty"));
    assert!(changes.text.contains("@@"));
}

#[test]
fn trust_is_scoped_to_repository_and_unknown_values_prompt_again() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    let root = home.join("repo");
    let cwd = root.join("sub");
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    assert_eq!(workspace::trust(home, &cwd).unwrap(), None);
    workspace::set_trust(home, &cwd, true).unwrap();
    assert_eq!(workspace::trust(home, &root).unwrap(), Some(true));
    workspace::set_trust(home, &root, false).unwrap();
    assert_eq!(workspace::trust(home, &cwd).unwrap(), Some(false));
    freehand::configure(home, |v| {
        v["projects"][root.to_str().unwrap()] = json!("oops")
    })
    .unwrap();
    assert_eq!(workspace::trust(home, &cwd).unwrap(), None);
}
#[test]
fn manual_skill_flags_and_user_commands_obey_frontmatter() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    for (name, value) in [
        ("private-a", "yes"),
        ("private-b", "TRUE"),
        ("normal-skill", "false"),
    ] {
        let path = home.join("skills").join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("SKILL.md"),format!("---\ndisable-model-invocation: {value}\ndescription: about-{name}\n---\nDo not auto-load body")).unwrap()
    }
    fs::create_dir(home.join("commands")).unwrap();
    fs::write(
        home.join("commands/plan.md"),
        "---\ndescription: command\n---\nPlan $ARGUMENTS",
    )
    .unwrap();
    let ctx = workspace::Context::discover(home, home, false).unwrap();
    assert!(ctx.block.contains("about-normal-skill"));
    assert!(!ctx.block.contains("about-private"));
    assert!(!ctx.block.contains("auto-load body"));
    assert!(ctx.commands.contains_key("private-a"));
    assert!(ctx.commands.contains_key("private-b"));
    assert_eq!(ctx.commands["plan"], "Plan $ARGUMENTS");
}
#[test]
fn workspace_index_preserves_names_while_excluding_ignored_and_dependency_files() {
    let t = tempfile::tempdir().unwrap();
    let cwd = t.path();
    fs::write(cwd.join(".gitignore"), "*.log\n").unwrap();
    for f in [
        "two words.txt",
        "naïve.rs",
        "ignored.log",
        "node_modules/sub/file",
        ".cache/x",
        ".git/HEAD",
    ] {
        let file = cwd.join(f);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "test").unwrap()
    }
    let files = workspace::snapshot(cwd);
    assert!(files.contains_key("two words.txt"));
    assert!(files.contains_key("naïve.rs"));
    for path in [
        "ignored.log",
        "node_modules/sub/file",
        ".cache/x",
        ".git/HEAD",
    ] {
        assert!(!files.contains_key(path))
    }
}

#[test]
fn mcp_discovery_advertises_names_not_configuration() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    freehand::configure(home,|v|v["mcp_servers"]=json!({"example-docs":{"url":"https://example.org/private-path","headers":{"X-Test":"private-header"}}})).unwrap();
    let ctx = workspace::Context::discover(home, home, false).unwrap();
    assert!(ctx.block.contains("example-docs"));
    assert!(ctx.block.contains("mcp tools"));
    assert!(ctx.block.contains("mcp call"));
    assert!(!ctx.block.contains("private-header"));
    assert!(!ctx.block.contains("private-path"));
}

#[test]
fn rescan_checks_content_even_when_length_and_timestamp_are_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    let file = dir.join("changed");
    fs::write(&file, "abcd").unwrap();
    fs::write(dir.join("same"), "test").unwrap();
    fs::write(dir.join("large"), vec![b'x'; (512 << 10) + 1]).unwrap();
    let stamp = file.metadata().unwrap().modified().unwrap();
    let before = workspace::snapshot(dir);
    fs::write(&file, "dcba").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    let stop = tokio_util::sync::CancellationToken::new();
    let after = workspace::rescan(dir, &stop, Some(&before));
    assert_eq!(after.len(), 2);
    assert!(std::sync::Arc::ptr_eq(&before["same"], &after["same"]));
    assert_eq!(
        workspace::changes(&before, &after).summary,
        "Edited 1 files · +1 -1"
    );
    stop.cancel();
    assert!(workspace::scan(dir, &stop).is_empty());
}

#[test]
fn diff_keeps_the_tail_and_later_files_beyond_half_a_mib() {
    let mut after = workspace::Snapshot::new();
    after.insert("a".into(), "a long line of text\n".repeat(20000).into());
    after.insert("b".into(), "another line of text\n".repeat(20000).into());
    after.insert("z".into(), String::from("last line\n").into());
    let patch = workspace::changes(&Default::default(), &after);
    assert!(patch.text.len() > 512 << 10);
    assert!(patch.text.contains("+last line"));
    assert!(patch.summary.contains("+40001"));
}
