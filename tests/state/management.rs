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

#[test]
fn version_and_retired_commands_never_touch_a_profile() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("unused");
    let run = |args: &[&str]| {
        Command::new(crate::host::executable())
            .current_dir(tmp.path())
            .env("FREEHANDS_HOME", &home)
            .env_remove("OPENAI_API_KEY")
            .args(args)
            .output()
    };
    for flag in ["--version", "-V"] {
        let output = run(&[flag])?;
        assert!(output.stderr.is_empty());
        assert_eq!(success(output).trim_end(), "freehands 0.1.0");
    }
    for args in [
        &["ask", "fixture", "--save"][..],
        &["notebook", "javascript"],
        &["sessions", "check", "123"],
    ] {
        let output = run(args)?;
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
    }
    assert!(!home.exists());
    Ok(())
}

#[test]
fn nested_help_accepts_global_options_without_initializing_the_profile() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let run = |args: &[&str]| {
        Command::new(crate::host::executable())
            .current_dir(dir.path())
            .env_remove("OPENAI_API_KEY")
            .env_remove("FREEHANDS_HOME")
            .arg("--home=relative profile")
            .args(args)
            .output()
    };
    for (args, flag) in [
        (&["exec", "--help"][..], "--max-turns"),
        (&["sessions", "export", "--help"], "--html"),
        (&["peer", "say", "--help"], "--to"),
        (&["worktree", "finish", "--help"], "--delete-branch"),
        (&["mcp", "add", "--help"], "--url"),
        (&["code-mode", "add", "--help"], "--mise"),
        (&["code_mode", "install", "--help"], "--yes"),
    ] {
        let output = run(args)?;
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        let text = success(output);
        assert!(
            text.contains(flag) && !text.contains("--logout"),
            "{args:?}: {text}"
        );
    }
    for args in [
        &["sessions", "--limit=1", "list", "--all"][..],
        &["sessions", "list", "--all", "--limit=1", "--model=local"],
    ] {
        assert_eq!(success(run(args)?), "No sessions yet.\n");
    }
    for args in [
        &["exec", "--max-turns=0"][..],
        &["sessions", "list", "--yes"],
        &["login", "--logout", "--logout"],
        &["mcp", "add", "server", "missing-separator"],
    ] {
        let output = run(args)?;
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
    }
    assert!(!dir.path().join("relative profile").exists());
    Ok(())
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

#[tokio::test]
async fn worktree_cli_fences_nested_sessions_and_aborts_conflicting_merges() -> anyhow::Result<()> {
    use freehands::workspace::{self, worktree::Layout};
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("home");
    let main = tmp.path().join("main");
    fs::create_dir_all(&main)?;
    let git = |root: &Path, args: &[&str]| -> anyhow::Result<String> {
        Ok(success(
            Command::new("git").current_dir(root).args(args).output()?,
        ))
    };
    let cli = |root: &Path, args: &[&str]| {
        Command::new(crate::host::executable())
            .current_dir(root)
            .env("FREEHANDS_HOME", &home)
            .env_remove("OPENAI_API_KEY")
            .arg("worktree")
            .args(args)
            .output()
    };
    git(&main, &["init", "-q", "-b", "trunk"])?;
    for (name, value) in [
        ("user.name", "Example"),
        ("user.email", "user@example.org"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(&main, &["config", name, value])?;
    }
    let main = Layout::discover(&main)?.main;
    fs::create_dir_all(&home)?;
    workspace::set_trust(&home, &main, true)?;
    fs::write(main.join(".gitignore"), "local/\n")?;
    fs::write(main.join(".worktreeinclude"), "local/*\n!local/skip\n")?;
    fs::create_dir(main.join("local"))?;
    fs::write(main.join("local/keep"), [0, 1, 255])?;
    fs::write(main.join("local/skip"), "not included")?;
    fs::write(main.join("file"), "base\n")?;
    git(&main, &["add", "."])?;
    git(&main, &["commit", "-qm", "base"])?;
    git(&main, &["tag", "start"])?;
    for bad in ["HEAD", "trunk", "bad..name", "CON.txt"] {
        assert!(!cli(&main, &["add", bad])?.status.success(), "{bad}");
    }
    fs::write(main.join(".worktreeinclude"), "../escape\n")?;
    assert!(!cli(&main, &["add", "broken"])?.status.success());
    assert_eq!(Layout::discover(&main)?.branches()?.len(), 1);
    assert!(git(&main, &["branch", "--list", "broken"])?.is_empty());
    git(&main, &["restore", ".worktreeinclude"])?;
    fs::write(main.join("file"), "main\n")?;
    git(&main, &["commit", "-qam", "main"])?;
    let path = success(cli(&main, &["add", "feat/one", "--base", "start"])?);
    let linked = Path::new(path.trim());
    assert!(linked.ends_with("feat-one"));
    assert!(linked.starts_with(main.parent().expect("parent").join("home/worktrees")));
    assert_eq!(workspace::trust(&home, linked)?, Some(true));
    assert_eq!(fs::read(linked.join("local/keep"))?, [0, 1, 255]);
    assert!(!linked.join("local/skip").exists());
    assert_eq!(fs::read_to_string(linked.join("file"))?, "base\n");
    assert!(!cli(linked, &["rm", "feat/one"])?.status.success());
    fs::write(linked.join("file"), "linked\n")?;
    assert!(!cli(&main, &["finish", "feat/one"])?.status.success());
    git(linked, &["commit", "-qam", "linked"])?;
    assert!(!cli(linked, &["merge"])?.status.success());
    assert!(!main.join(".git/MERGE_HEAD").exists());
    assert_eq!(fs::read_to_string(main.join("file"))?, "main\n");
    git(linked, &["restore", "--source=trunk", "file"])?;
    git(linked, &["commit", "-qam", "resolve"])?;
    let nested = linked.join("nested");
    fs::create_dir(&nested)?;
    let mut live = Session::open(
        &home,
        &nested,
        Mode::Local,
        "model".into(),
        "medium".into(),
        None,
    )?;
    live.save().await?;
    let before = git(&main, &["rev-parse", "HEAD"])?;
    assert!(!cli(&main, &["finish", "feat/one", "-d"])?.status.success());
    assert_eq!(git(&main, &["rev-parse", "HEAD"])?, before);
    drop(live);
    assert_eq!(
        success(cli(&main, &["finish", "feat/one", "-d"])?),
        format!("Merged feat/one into trunk Removed {}\n", linked.display())
    );
    assert!(!linked.exists());
    assert!(git(&main, &["branch", "--list", "feat/one"])?.is_empty());
    assert_eq!(workspace::trust(&home, linked)?, None);
    assert_eq!(workspace::trust(&home, &main)?, Some(true));
    Ok(())
}

// Only a default-home launch performs this one-time import. Isolate the
// user's profile (Windows' std::env::home_dir may use a known-folder API).
#[cfg(unix)]
fn default_home(user: &Path) -> Command {
    let mut cmd = Command::new(crate::host::executable());
    cmd.current_dir(user)
        .env("HOME", user)
        .env_remove("FREEHANDS_HOME")
        .env_remove("OPENAI_API_KEY");
    cmd
}

#[cfg(unix)]
#[tokio::test]
async fn legacy_import_defers_the_whole_busy_checkout_and_never_reimports() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let user = tmp.path().canonicalize()?;
    let old = user.join(".freehand");
    let new = user.join(".freehands");
    let other = user.join("elsewhere");
    fs::create_dir(&other)?;
    let saved = async |cwd: &Path| -> anyhow::Result<Session> {
        let mut s = Session::open(&old, cwd, Mode::Local, "model".into(), "low".into(), None)?;
        s.meta.title = "Original".into();
        s.begin("original transcript");
        s.save().await?;
        Ok(s)
    };
    let held = saved(&user).await?;
    let sibling = saved(&user).await?.meta.id.clone();
    let closed = saved(&other).await?.meta.id.clone();
    for name in ["auth.json", "config.json"] {
        fs::write(old.join(name), "never copy")?;
    }
    let legacy = old.join("sessions");
    let bogus = legacy.join("00000000-0000-0000-0000-000000000000");
    fs::create_dir(&bogus)?;
    fs::write(
        bogus.join("session.json"),
        r#"{"id":"00000000-0000-0000-0000-000000000000","cwd":"/","interactive":true}"#,
    )?;
    std::os::unix::fs::symlink(&old, legacy.join(&closed).join("link"))?;
    success(
        default_home(&user)
            .arg("--home")
            .arg(&new)
            .arg("sessions")
            .output()?,
    );
    success(cli(&new, &user, &[]));
    let dest = new.join("sessions");
    assert!(!dest.join(&closed).exists());
    let list = || default_home(&user).args(["sessions", "--all"]).output();
    let first = success(list()?);
    assert!(first.contains(&closed) && !first.contains(&sibling));
    assert!(!dest.join(&held.meta.id).exists() && !dest.join(&sibling).exists());
    assert!(!dest.join(&closed).join("link").exists());
    assert!(!new.join("auth.json").exists() && !new.join("config.json").exists());
    assert!(!new.join(".imported-rust-v1").exists());
    let existing = dest.join(&closed).join("transcript.json");
    fs::write(&existing, "newer")?;
    drop(held);
    std::thread::scope(|scope| -> anyhow::Result<()> {
        let other = scope.spawn(list);
        success(list()?);
        success(other.join().expect("first importer")?);
        Ok(())
    })?;
    assert!(new.join(".imported-rust-v1").is_file());
    assert_eq!(fs::read_to_string(existing)?, "newer");
    assert_eq!(fs::read_dir(&dest)?.count(), 3);
    let path = Path::new(&sibling).join("transcript.json");
    assert_eq!(fs::read(dest.join(&path))?, fs::read(legacy.join(path))?);
    fs::remove_dir_all(dest.join(&sibling))?;
    success(list()?);
    assert!(!dest.join(&sibling).exists() && legacy.join(&sibling).exists());
    Ok(())
}
