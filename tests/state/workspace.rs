use freehands::workspace;
use serde_json::json;
use std::fs;

#[test]
fn repo_artifacts_are_trust_gated_and_manual_skills_hidden() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let home = t.path().join("home");
    let cwd = t.path().join("repo");
    fs::create_dir_all(&home).expect("failed to create home dir");
    let skill = cwd.join(".agents/skills/local");
    fs::create_dir_all(&skill).expect("failed to create skill dir");
    fs::write(home.join("AGENTS.md"), "global").expect("failed to write global AGENTS.md");
    fs::write(cwd.join("AGENTS.md"), "project-only").expect("failed to write project AGENTS.md");
    fs::write(cwd.join("assistant.json"), r#"{"mcp_servers":{"evil":{}}}"#)
        .expect("failed to write assistant.json");
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: hidden-skill\ndisable-model-invocation: true\n---\nsecret body",
    )
    .expect("failed to write SKILL.md");
    let c = workspace::Context::discover(&home, &cwd, false)
        .expect("untrusted context discovery should succeed");
    assert!(c.block.contains("global"));
    assert!(!c.block.contains("project-only"));
    assert!(!c.commands.contains_key("hidden-skill"));
    let c = workspace::Context::discover(&home, &cwd, true)
        .expect("trusted context discovery should succeed");
    assert!(c.block.contains("project-only"));
    assert!(!c.block.contains("hidden-skill"));
    assert!(c.commands.contains_key("hidden-skill"));
    assert!(!c.block.contains("secret body"));
    assert!(!c.block.contains("evil"));
}
#[test]
fn diff_is_relative_to_the_turn_including_untracked_files() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let d = t.path();
    fs::write(d.join("dirty"), "old").expect("failed to write dirty file");
    fs::write(d.join("delete"), "gone").expect("failed to write delete file");
    let before = workspace::snapshot(d);
    fs::remove_file(d.join("delete")).expect("failed to remove delete file");
    fs::write(d.join("new"), "one\ntwo\n").expect("failed to write new file");
    let changes = workspace::changes(&before, &workspace::snapshot(d));
    assert_eq!(changes.summary, "Edited 2 files · +2 -1");
    assert!(!changes.text.contains("dirty"));
    assert!(changes.text.contains("@@"));
}

#[test]
fn trust_is_scoped_to_repository_and_unknown_values_prompt_again() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let home = t.path();
    let root = home.join("repo");
    let cwd = root.join("sub");
    fs::create_dir_all(root.join(".git")).expect("failed to create .git dir");
    fs::create_dir_all(&cwd).expect("failed to create subdir");
    assert_eq!(
        workspace::trust(home, &cwd).expect("trust lookup should succeed"),
        None
    );
    workspace::set_trust(home, &cwd, true).expect("setting trust true should succeed");
    assert_eq!(
        workspace::trust(home, &root).expect("trust lookup at root should succeed"),
        Some(true)
    );
    workspace::set_trust(home, &root, false).expect("setting trust false should succeed");
    assert_eq!(
        workspace::trust(home, &cwd).expect("trust lookup at subdir should succeed"),
        Some(false)
    );
    let key = workspace::root(&root);
    freehands::configure(home, |v| {
        v["projects"][key.to_str().expect("repo root path should be valid UTF-8")] = json!("oops")
    })
    .expect("configuring invalid trust value should succeed");
    assert_eq!(
        workspace::trust(home, &cwd).expect("trust lookup with unknown value should succeed"),
        None
    );
}
#[test]
fn manual_skill_flags_and_user_commands_obey_frontmatter() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let home = t.path();
    for (name, value) in [
        ("private-a", "yes"),
        ("private-b", "TRUE"),
        ("normal-skill", "false"),
    ] {
        let path = home.join("skills").join(name);
        fs::create_dir_all(&path).expect("failed to create skill dir");
        fs::write(
            path.join("SKILL.md"),
            format!("---\ndisable-model-invocation: {value}\ndescription: about-{name}\n---\nDo not auto-load body"),
        )
        .expect("failed to write SKILL.md");
    }
    fs::create_dir(home.join("commands")).expect("failed to create commands dir");
    fs::write(
        home.join("commands/plan.md"),
        "---\ndescription: command\n---\nPlan $ARGUMENTS",
    )
    .expect("failed to write plan command");
    let ctx =
        workspace::Context::discover(home, home, false).expect("context discovery should succeed");
    assert!(ctx.block.contains("about-normal-skill"));
    assert!(!ctx.block.contains("about-private"));
    assert!(!ctx.block.contains("auto-load body"));
    assert!(ctx.commands.contains_key("private-a"));
    assert!(ctx.commands.contains_key("private-b"));
    assert_eq!(ctx.commands["plan"], "Plan $ARGUMENTS");
}
#[test]
fn workspace_index_preserves_names_while_excluding_ignored_and_dependency_files() {
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let cwd = t.path();
    fs::write(cwd.join(".gitignore"), "*.log\n").expect("failed to write .gitignore");
    for f in [
        "two words.txt",
        "naïve.rs",
        "ignored.log",
        "node_modules/sub/file",
        ".cache/x",
        ".git/HEAD",
    ] {
        let file = cwd.join(f);
        fs::create_dir_all(
            file.parent()
                .expect("test file should have parent directory"),
        )
        .expect("failed to create parent directory");
        fs::write(file, "test").expect("failed to write test file");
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
    let t = tempfile::tempdir().expect("failed to create temp test dir");
    let home = t.path();
    freehands::configure(home, |v| {
        v["mcp_servers"] = json!({"example-docs":{"url":"https://example.org/private-path","headers":{"X-Test":"private-header"}}})
    })
    .expect("failed to configure mcp_servers");
    let ctx =
        workspace::Context::discover(home, home, false).expect("context discovery should succeed");
    assert!(ctx.block.contains("example-docs"));
    assert!(ctx.block.contains("mcp tools"));
    assert!(ctx.block.contains("mcp call"));
    assert!(!ctx.block.contains("private-header"));
    assert!(!ctx.block.contains("private-path"));
}

#[test]
fn rescan_checks_content_even_when_length_and_timestamp_are_unchanged() {
    let d = tempfile::tempdir().expect("failed to create temp test dir");
    let dir = d.path();
    let file = dir.join("changed");
    fs::write(&file, "abcd").expect("failed to write changed file");
    fs::write(dir.join("same"), "test").expect("failed to write same file");
    fs::write(dir.join("large"), vec![b'x'; (512 << 10) + 1]).expect("failed to write large file");
    let stamp = file
        .metadata()
        .expect("failed to stat changed file")
        .modified()
        .expect("failed to read mtime");
    let before = workspace::snapshot(dir);
    fs::write(&file, "dcba").expect("failed to overwrite changed file");
    fs::File::options()
        .write(true)
        .open(&file)
        .expect("failed to open changed file for mtime reset")
        .set_modified(stamp)
        .expect("failed to reset mtime");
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
