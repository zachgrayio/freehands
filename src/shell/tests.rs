use super::*;
#[tokio::test]
async fn timeout_stops_child_and_preserves_output() {
    let dir = tempfile::tempdir().expect("failed to create temp dir");
    let p = dir.path();
    let args = Args {
        action: None,
        editing: Vec::new(),
        command: "echo before; sleep 10; echo after".into(),
        description: String::new(),
        timeout_s: Some(1),
    };
    let mut local = Local::default();
    let state = local.watch_process();
    let (text, code) = local
        .execute(&args, p, p, &p.join("out"), &CancellationToken::new())
        .await
        .expect("timed-out command should return exit status");
    assert!(
        state
            .has_changed()
            .expect("process watch channel should stay open")
    );
    assert!(
        state
            .borrow()
            .as_ref()
            .is_some_and(|s| s.finished && s.command == args.command)
    );
    assert_eq!(code, 124);
    assert!(text.contains("before"));
    assert!(!text.contains("after"));
}

#[test]
fn rejects_windows_bash_stubs() {
    for p in [
        "C:/Windows/System32/bash.exe",
        "C:/Users/name/WindowsApps/bash.exe",
    ] {
        assert!(is_wsl_stub(Path::new(p)))
    }
    assert!(!is_wsl_stub(Path::new("C:/Git/bin/bash.exe")));
}
#[tokio::test]
async fn preview_preserves_both_ends() {
    let d = tempfile::tempdir().expect("failed to create temp dir");
    let p = d.path().join("text");
    for n in [10, 100, 100000] {
        let raw = format!("{}{}", "a".repeat(n), "b".repeat(n));
        tokio::fs::write(&p, &raw)
            .await
            .expect("failed to write preview fixture");
        let text = preview(&p, 50).await.expect("preview should succeed");
        if n == 10 {
            assert_eq!(text, raw)
        } else {
            assert!(text.starts_with(&"a".repeat(25)));
            assert!(text.ends_with(&"b".repeat(25)));
            if n == 100 {
                assert!(text.contains("150 chars truncated"))
            }
        }
    }
}
#[tokio::test]
async fn invalid_timeouts_never_start_a_command() {
    let d = tempfile::tempdir().expect("failed to create temp dir");
    let p = d.path();
    for secs in [0, 86401] {
        let args = Args {
            action: None,
            editing: Vec::new(),
            command: "echo invalid".into(),
            description: String::new(),
            timeout_s: Some(secs),
        };
        assert!(
            run(&args, p, p, &p.join("out"), &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(!p.join("out").exists())
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn monitor_counts_a_busy_child_and_retains_its_last_reading_on_cancel() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let output = root.join("out");
    let mut local = Local::default();
    let mut state = local.watch_process();
    let cancel = CancellationToken::new();
    let args = Args {
        action: None,
        editing: Vec::new(),
        command: "(while :; do :; done) &\nwait".into(),
        description: String::new(),
        timeout_s: Some(10),
    };
    let tracking = track(&output, &args.command, None);
    let resources = tracking.watch();
    let run = local.execute(&args, root, root, &output, &cancel);
    let observe = async {
        let mut first = true;
        while state.changed().await.is_ok() {
            let state = state.borrow_and_update();
            let Some(s) = state.as_ref() else {
                break;
            };
            assert!(s.command.ends_with("& wait"));
            if let (Some(cpu), Some(ram)) = (s.cpu, s.ram) {
                // Exclude shell startup CPU. Only the background child remains busy.
                if !first && cpu > 0.0 && ram > 0.0 {
                    assert!(cpu <= 100.0 && ram <= 100.0);
                    cancel.cancel();
                    return;
                }
                first = false;
            }
        }
        panic!("No live descendant CPU and RAM readings");
    };
    let (result, ()) = tokio::join!(run, observe);
    assert_eq!(result?.1, 124);
    drop(tracking);
    let (cpu, ram) = *resources.borrow();
    assert!(
        cpu.is_some() && ram.is_some(),
        "missing final tool row sample"
    );
    assert!(
        state
            .borrow()
            .as_ref()
            .is_some_and(|s| s.finished && s.cpu.is_some() && s.ram.is_some())
    );
    Ok(())
}

#[tokio::test]
async fn short_commands_replace_the_previous_finished_sample_without_a_redraw() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let mut local = Local::default();
    let state = local.watch_process();
    for command in ["echo one", "echo two"] {
        let args = Args {
            action: None,
            editing: Vec::new(),
            command: command.into(),
            description: String::new(),
            timeout_s: None,
        };
        local
            .execute(
                &args,
                root,
                root,
                &root.join("out"),
                &CancellationToken::new(),
            )
            .await?;
        let snapshot = state.borrow();
        let last = snapshot
            .as_ref()
            .expect("finished process sample should be recorded");
        assert!(last.finished);
        assert_eq!(last.command, command);
    }
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn git_bash_launcher_parity() -> Result<()> {
    // In a Git Bash terminal PATH can already resolve usr/bin/bash.exe.
    let bash = bash()?;
    let Some(root) = bash
        .ancestors()
        .find(|dir| dir.join("cmd/git.exe").is_file() && dir.join("mingw64/bin/git.exe").is_file())
    else {
        return Ok(());
    };
    let wrapper = root.join("bin/bash.exe");
    let direct = launcher::Bash::resolve(wrapper.clone());
    assert_eq!(direct.path, root.join("usr/bin/bash.exe"));
    let probe = async |mut cmd: CommandWrap| -> Result<Vec<u8>> {
        cmd.command_mut()
            .arg("-c")
            .arg(r#"printf '%s\n' "$0" "$BASH" "$MSYSTEM" "$EXEPATH" "$PLINK_PROTOCOL" "$HOME" "$PATH" "$TERM"; type -P git sed find grep"#)
            .env_remove("BASH_ENV")
            .stdout(Stdio::piped());
        let mut child = cmd.spawn()?;
        let mut out = vec![];
        child
            .stdout()
            .take()
            .expect("child stdout was piped")
            .read_to_end(&mut out)
            .await?;
        ensure!(child.wait().await?.success());
        Ok(out)
    };
    let expected = probe(command(wrapper)).await?;
    let actual = probe(direct.command()).await?;
    ensure!(actual == expected, "Bash environment differs from launcher");
    Ok(())
}
