//! Run the real CLI without loading project credentials, a network, or a TUI.
use freehands::session::{self, Mode, Session, journal};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn cli(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(crate::host::executable())
        .current_dir(cwd)
        .env("FREEHANDS_HOME", home)
        .env_remove("OPENAI_API_KEY")
        .arg("sessions")
        .args(args)
        .output()
        .expect("failed to execute freehands sessions command")
}
fn success(run: Output) -> String {
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    String::from_utf8(run.stdout).expect("command stdout should be valid UTF-8")
}

#[tokio::test]
async fn lists_by_folder_and_exports_journal_including_tool_output_and_patches()
-> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    // The CLI uses current_dir(), which resolves /var to /private/var on macOS.
    let cwd = tmp.path();
    #[cfg(unix)]
    let cwd = cwd.canonicalize()?;
    #[cfg(unix)]
    let cwd = cwd.as_path();
    let home = cwd.join("home");
    let mut local = Session::open(
        &home,
        cwd,
        Mode::Local,
        "model".into(),
        "medium".into(),
        None,
    )?;
    local
        .journal("user", "\x1b[31mFirst line\x1b[0m\nSecond line")
        .await?;
    local
        .journal("assistant", "<script>alert(1)</script>")
        .await?;
    local.save().await?;
    let tool = serde_json::json!({"role":"tool","command":"echo hello", "text":"Greeting", "output":"hello\n```\n"});
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(local.dir.join("journal.jsonl"))?,
        "{tool}"
    )?;
    journal::record_diff(
        "diff",
        &local,
        "Changes".into(),
        std::sync::Arc::new("+saved change".into()),
        Default::default(),
    )
    .await?;
    let mut api = Session::open(&home, &home, Mode::Api, "model".into(), "low".into(), None)?;
    api.journal("user", "Remote history").await?;
    api.save().await?;
    let empty = success(cli(&home, &cwd.join("home/sessions"), &[]));
    assert!(empty.contains("No sessions here"));
    let rows = success(cli(&home, cwd, &[]));
    assert!(
        rows.contains("First line")
            && !rows.contains("Second line")
            && !rows.contains('\x1b')
            && !rows.contains("Remote history")
    );
    let all = success(cli(&home, cwd, &["list", "--all"]));
    assert!(all.contains("Remote history") && all.contains("First line"));
    assert_eq!(
        success(cli(&home, cwd, &["--limit", "1", "--all"]))
            .lines()
            .count(),
        1
    );
    let prefix = &local.meta.id[..10];
    let md = success(cli(&home, &home, &["export", prefix]));
    assert!(
        md.contains("## You")
            && md.contains("$ echo hello")
            && md.contains("hello\n```")
            && md.contains("+saved change")
    );
    success(cli(&home, cwd, &["export", prefix, "-o", "log.HTML"]));
    let html = fs::read_to_string(cwd.join("log.HTML"))?;
    assert!(
        html.contains("&lt;script&gt;")
            && !html.contains("<script>")
            && html.contains("+saved change")
    );
    let api = success(cli(&home, cwd, &["export", &api.meta.id, "--html"]));
    assert!(api.contains("Remote history") && api.contains("<!doctype html>"));
    Ok(())
}

#[tokio::test]
async fn rename_by_prefix_preserves_history_and_respects_the_session_lock() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let mut s = Session::open(home, home, Mode::Local, "model".into(), "low".into(), None)?;
    s.rename_async(" Mine ".into()).await?;
    assert_eq!(s.meta.title, "Mine");
    s.save().await?;
    let id = s.meta.id.clone();
    let path = s.dir.join("transcript.json");
    let before = fs::read(&path)?;
    let args = ["rename", &id[..8], "New title"];
    assert!(!cli(home, home, &args).status.success());
    drop(s);
    assert!(!cli(home, home, &["rename", &id, "  "]).status.success());
    assert_eq!(session::resolve(home, &id)?.title, "Mine");
    success(cli(home, home, &args));
    assert_eq!(session::resolve(home, &id)?.title, "New title");
    assert_eq!(fs::read(path)?, before);
    Ok(())
}

#[tokio::test]
async fn removal_requires_unique_id_exclusive_access_and_confirmation() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let mut s = Session::open(home, home, Mode::Local, "model".into(), "low".into(), None)?;
    s.rename("Mine")?;
    s.save().await?;
    let id = s.meta.id.clone();
    let dir = s.dir.clone();
    assert!(session::rename(home, &id, "Replace").is_err());
    assert!(session::trash(home, &id).is_err());
    assert!(!cli(home, home, &["rm", &id, "-y"]).status.success());
    drop(s);
    assert!(!cli(home, home, &["rm", &id]).status.success());
    let other = format!("{}-0000-0000-0000-000000000000", &id[..8]);
    let duplicate = home.join("sessions").join(&other);
    fs::create_dir(&duplicate)?;
    let meta = fs::read_to_string(dir.join("session.json"))?;
    fs::write(duplicate.join("session.json"), meta.replace(&id, &other))?;
    assert!(!cli(home, home, &["rm", &id[..8], "-y"]).status.success());
    assert!(dir.is_dir() && duplicate.is_dir());
    session::rename(home, &id, "Revised")?;
    assert_eq!(session::resolve(home, &id)?.title, "Revised");
    session::trash(home, &id)?;
    assert!(home.join("trash").join(&id).join("session.json").is_file());
    success(cli(home, home, &["rm", &id[..8], "-y"]));
    assert!(!duplicate.exists() && !home.join("trash").join(&other).exists());
    assert!(home.join("trash").join(&id).exists());
    Ok(())
}

#[tokio::test]
async fn worktree_report_matches_registered_roots_and_nested_session_locks() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    let main = tmp.path().join("main");
    let linked = tmp.path().join("other checkout");
    let nested = linked.join("nested");
    fs::create_dir_all(&main)?;
    let git = |args: &[&str]| -> anyhow::Result<()> {
        let out = Command::new("git").current_dir(&main).args(args).output()?;
        anyhow::ensure!(out.status.success(), "{args:?}: {out:?}");
        Ok(())
    };
    git(&["init", "-q", "-b", "trunk"])?;
    // Git for Windows often enables conversion outside the repository.
    // Exercise the same clean CRLF checkout on every platform.
    git(&["config", "core.autocrlf", "true"])?;
    fs::write(main.join(".gitignore"), "ignored\n")?;
    git(&["add", ".gitignore"])?;
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.org",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-qm",
        "base",
    ])?;
    git(&[
        "worktree",
        "add",
        "-qb",
        "feat/report",
        "--",
        linked.to_str().expect("UTF-8 temp directory"),
    ])?;
    fs::create_dir_all(&nested)?;
    fs::write(linked.join("ignored"), "untracked but ignored")?;
    let check = |args: &[&str]| -> anyhow::Result<String> {
        let expected = freehands::workspace::worktree::list(&home, &nested)?;
        let out = Command::new(crate::host::executable())
            .current_dir(&nested)
            .env("FREEHANDS_HOME", &home)
            .args(args)
            .output()?;
        assert_eq!(success(out), format!("{expected}\n"));
        Ok(expected)
    };
    let open = |cwd: &Path| {
        Session::open(
            &home,
            cwd,
            Mode::Local,
            "model".into(),
            "medium".into(),
            None,
        )
    };
    let linked = freehands::workspace::worktree::Layout::discover(&linked)?.current;
    let resolved_nested = linked.join("nested");
    let mut recent = open(&linked)?;
    recent.meta.title = "linked session".into();
    recent.save().await?;
    let prefix = recent.meta.id[..8].to_owned();
    drop(recent);
    let mut live = open(&resolved_nested)?;
    live.save().await?;
    let report = check(&["worktree"])?;
    assert!(
        report.contains(&live.meta.id) && report.contains(&format!("recent {prefix}")),
        "{report}"
    );
    assert_eq!(report.matches("· clean").count(), 2);
    drop(live);
    assert_eq!(fs::read(linked.join(".gitignore"))?, b"ignored\r\n");
    fs::write(linked.join(".gitignore"), b"changed\r\n")?;
    assert_eq!(check(&["worktree"])?.matches("· dirty").count(), 1);
    fs::write(linked.join(".gitignore"), b"ignored\r\n")?;
    // Do not let a coarse filesystem timestamp hide the attribute change.
    fs::File::options()
        .write(true)
        .open(linked.join(".gitignore"))?
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))?;
    let attributes = main.join(".git/info/attributes");
    fs::write(&attributes, ".gitignore -text\n")?;
    assert_eq!(check(&["worktree"])?.matches("· dirty").count(), 1);
    fs::write(&attributes, ".gitignore text eol=crlf\n")?;
    assert_eq!(check(&["worktree"])?.matches("· clean").count(), 2);
    fs::write(nested.join("change"), "new file")?;
    fs::write(main.join(".gitignore"), "changed\n")?;
    git(&["add", ".gitignore"])?;
    let report = check(&["worktree", "list"])?;
    assert_eq!(report.matches("· dirty · 0 active").count(), 2);
    Ok(())
}
