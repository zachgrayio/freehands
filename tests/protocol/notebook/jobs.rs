//! Process ownership checks run against a fresh loopback agent. A grandchild
//! holds an OS file lock so the assertion doesn't depend on PID reuse.
use super::*;
use std::{fs, path::Path, process::Command};

// Keep descendants blocked until their supervisor kills them. If a test
// aborts (including a Bazel timeout), releasing this lock frees any orphan.
fn fixture_lease(dir: &Path, mode: &str) -> Result<fs::File> {
    fs::write(dir.join("fixture-mode"), mode)?;
    let lease = fs::File::create(dir.join("lease"))?;
    lease.lock()?;
    Ok(lease)
}

#[test]
#[ignore = "subprocess fixture for the process-tree tests"]
fn tree_fixture() -> Result<()> {
    // Only the nested test invocation should launch a process.
    if !Path::new("fixture-mode").is_file() {
        return Ok(());
    }
    let mode = fs::read_to_string("fixture-mode")?;
    #[cfg(unix)]
    if mode == "timeout" || Path::new("ignore-term").exists() {
        // SAFETY: only this disposable fixture ignores the grace signal.
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
    }
    #[cfg(unix)]
    if mode == "direct-session" {
        // A direct child, not an orphan. Darwin doesn't adopt grandchildren.
        // SAFETY: only change the session of this disposable fixture.
        let sid = unsafe { libc::setsid() };
        ensure!(sid > 0, "setsid: {}", std::io::Error::last_os_error());
    }
    if mode == "direct-session" || std::env::var_os("FREEHANDS_FIXTURE_LEAF").is_some() {
        let file = fs::File::create("leaf-lock")?;
        file.lock()?;
        fs::write("leaf-pid", std::process::id().to_string())?;
        fs::write("leaf-ready", b"ready")?;
        if let Ok(addr) = std::env::var("FREEHANDS_LEAF_READY") {
            std::net::TcpStream::connect(addr)?;
        }
        if matches!(mode.as_str(), "sample" | "finish") {
            std::thread::spawn(|| {
                loop {
                    std::hint::spin_loop();
                }
            });
        }
        fs::File::open("lease")?.lock_shared()?;
        return Ok(());
    }
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["--ignored", "--exact", "notebook::jobs::tree_fixture"])
        .env("FREEHANDS_FIXTURE_LEAF", "1");
    #[cfg(target_os = "linux")]
    if matches!(mode.as_str(), "escape" | "sample") {
        use std::os::unix::process::CommandExt;
        // SAFETY: setsid is async-signal-safe. Simulate a daemon leaving
        // the process group so only the per-job subreaper can collect it.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    if matches!(mode.as_str(), "exit" | "escape") {
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let ready = std::net::TcpListener::bind("127.0.0.1:0")?;
        cmd.env("FREEHANDS_LEAF_READY", ready.local_addr()?.to_string());
        let _leaf = cmd.spawn()?;
        ready.accept()?;
        // Deliberately exit without waiting for the helper.
        return Ok(());
    }
    cmd.spawn()?.wait()?;
    Ok(())
}

fn job_events(home: &Path) -> Result<Vec<Value>> {
    let session = fs::read_dir(home.join("sessions"))?
        .next()
        .context("session")??;
    let text = fs::read_to_string(session.path().join("events.jsonl"))?;
    let mut jobs = Vec::new();
    for line in text.lines() {
        let mut event: Value = serde_json::from_str(line)?;
        if event["kind"] == "notebook_job" {
            jobs.push(event["data"].take());
        }
    }
    Ok(jobs)
}

// Windows can release file locks asynchronously after process exit. Pin the
// live leaf before reset so we can check exit immediately, without PID reuse
// or a grace period. The final lock check still verifies resource cleanup.
#[cfg(windows)]
fn watch_leaf(dir: &Path) -> Result<impl Fn() -> Result<bool> + use<>> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    let pid = fs::read_to_string(dir.join("leaf-pid"))?.parse()?;
    // SAFETY: request only wait access and take ownership of the handle once.
    let process = unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        OwnedHandle::from_raw_handle(handle)
    };
    Ok(move || {
        // SAFETY: the captured process handle stays live throughout the query.
        match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(std::io::Error::last_os_error().into()),
        }
    })
}

async fn tree(mode: &str) -> Result<()> {
    let (dir, home, mut child, mut ws) = job_session(match mode {
        "bash" => "bash",
        "starlark" | "javascript" => mode,
        _ => "ocaml",
    })
    .await?;
    let _lease = fixture_lease(dir.path(), mode)?;
    let exe = serde_json::to_string(&std::env::current_exe()?)?;
    let deadline = if mode == "timeout" {
        " ~timeout_s:2"
    } else {
        ""
    };
    let code = format!(
        r#"let build = spawn{deadline} {exe} ["--ignored"; "--exact"; "notebook::jobs::tree_fixture"];;"#
    );
    if mode == "bash" {
        let path = std::env::current_exe()?
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/")
            .replace('\'', "'\\''");
        let command = format!("'{path}' --ignored --exact notebook::jobs::tree_fixture");
        let args = json!({"command":command});
        let calls = json!([{"type":"function_call","name":"bash","call_id":"launch","arguments":args.to_string()}]);
        send(&mut ws, done("launch", calls)).await;
    } else if matches!(mode, "starlark" | "javascript") {
        let prefix = if mode == "javascript" { "const " } else { "" };
        let code = format!(
            r#"{prefix}build = spawn({exe}, ["--ignored", "--exact", "notebook::jobs::tree_fixture"])"#
        );
        let text = call_mode(
            &mut ws,
            mode,
            "launch",
            json!({"action":"eval","code":code}),
        )
        .await?;
        ensure!(text.contains("[new notebook 0]"), "{text}");
    } else if mode == "foreground" {
        let code = code.replace("spawn", "run");
        let args = json!({"action":"eval", "description":"foreground", "code":code});
        let calls = json!([{"type":"function_call", "name":"ocaml", "call_id":"launch", "arguments":args.to_string()}]);
        send(&mut ws, done("launch", calls)).await;
    } else {
        let text = eval(&mut ws, "launch", &code).await?;
        ensure!(text.contains("val build : int"), "{text}");
    }
    wait_for_file(&dir.path().join("leaf-ready")).await?;
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.path().join("leaf-lock"))?;
    if !matches!(mode, "exit" | "escape") {
        ensure!(
            lock.try_lock().is_err(),
            "fixture must own lock before stop"
        );
    }
    match mode {
        "death" | "foreground" | "bash" => child.start_kill()?,
        #[cfg(unix)]
        "interrupt" | "interrupt-await" => {
            if mode == "interrupt-await" {
                let args = json!({"action":"eval","description":"wait for job","code":r#"let () = write "collecting" "yes" in await build;;"#});
                send(&mut ws,done("collect",json!([{"type":"function_call","name":"ocaml","call_id":"collect","arguments":args.to_string()}]))).await;
                wait_for_file(&dir.path().join("collecting")).await?;
            }
            let pid = child.id().context("CLI exited early")?;
            // SAFETY: signal only our own unreaped test CLI, never a shared group.
            ensure!(unsafe { libc::kill(pid as i32, libc::SIGINT) } == 0);
        }
        _ => {
            if matches!(mode, "reset" | "starlark" | "javascript") {
                #[cfg(windows)]
                let exited = watch_leaf(dir.path())?;
                #[cfg(windows)]
                ensure!(!exited()?, "fixture exited before reset");
                let (tool, wait, fresh, expected) = if mode == "reset" {
                    ("ocaml", "await build;;", "41+1;;", "int = 42")
                } else {
                    (mode, "wait(build)", "41 + 1", "42")
                };
                let text = call_mode(
                    &mut ws,
                    tool,
                    "timeout",
                    json!({"action":"eval","timeout_s":1,"description":"await job","code":wait}),
                )
                .await?;
                ensure!(text.contains("Timeout; notebook reset"), "{text}");
                #[cfg(windows)]
                ensure!(exited()?, "{mode} reset left the tree running");
                #[cfg(unix)]
                {
                    lock.try_lock()
                        .with_context(|| format!("{mode} reset left the tree running"))?;
                    lock.unlock()?;
                }
                let text = call_mode(
                    &mut ws,
                    tool,
                    "fresh",
                    json!({"action":"eval","description":"fresh","code":fresh}),
                )
                .await?;
                ensure!(text.contains(expected), "{text}");
            } else if mode == "cancel" {
                let text = eval(&mut ws, "kill", "cancel build;;").await?;
                ensure!(text.contains("unit = ()"), "{text}");
            } else {
                let text = eval(&mut ws, "collect", "await build;;").await?;
                let expected = if mode == "timeout" {
                    "int = 124"
                } else {
                    "int = 0"
                };
                ensure!(text.contains(expected), "{text}");
            }
            send(&mut ws, done("finish", say("done"))).await;
        }
    }
    let status = child.wait().await?;
    if !matches!(mode, "death" | "foreground" | "bash") && !mode.starts_with("interrupt") {
        ensure!(status.success(), "{status}");
    }
    lock.lock()
        .with_context(|| format!("{mode}: grandchild lock"))?;
    if !matches!(mode, "death" | "foreground" | "bash") {
        let jobs = job_events(home.path())?;
        ensure!(jobs.len() == 1, "{mode}: {jobs:?}");
        let job = &jobs[0];
        ensure!(job["cpu_seconds"].is_number(), "{job}");
        let reason = match mode {
            "exit" | "escape" => "exit",
            "timeout" => "timeout",
            _ => "cancelled",
        };
        ensure!(job["reason"] == reason, "{mode}: {job}");
    }
    Ok(())
}

#[tokio::test]
async fn javascript_timeout_drains_job_tree_before_reuse() -> Result<()> {
    tree("javascript").await
}
#[tokio::test]
async fn starlark_timeout_drains_job_tree_before_reuse() -> Result<()> {
    tree("starlark").await
}
// Run the agent in-process so the mock model can see the same live samples
// as the inspector. Only finish the turn after observing this exact leaf.
async fn measured_tree(mode: &str) -> Result<()> {
    let (root, server, mut agent) = setup(Mode::Local).await;
    agent.settings.tool = "ocaml".parse().expect("OCaml provider");
    agent.settings.peering = false;
    let _lease = fixture_lease(root.path(), mode)?;
    let exe = serde_json::to_string(&std::env::current_exe()?)?;
    let model = async {
        let mut ws = accept_async(server.accept().await?.0).await?;
        recv(&mut ws).await;
        let code = format!(
            r#"let build = spawn {exe} ["--ignored"; "--exact"; "notebook::jobs::tree_fixture"];;"#
        );
        let text = eval(&mut ws, "launch", &code).await?;
        ensure!(text.contains("val build : int"), "{text}");
        wait_for_file(&root.path().join("leaf-ready")).await?;
        let pid: u32 = fs::read_to_string(root.path().join("leaf-pid"))?.parse()?;
        loop {
            let sampled = freehands::shell::active_processes().iter().any(|job| {
                job["cpu"].as_f64().is_some_and(|x| x > 0.)
                    && job["ram"].as_f64().is_some_and(|x| x > 0.)
                    && job["members"].as_array().is_some_and(|rows| {
                        rows.iter()
                            .any(|row| row["pid"] == pid && row["running"] == true)
                    })
            });
            if sampled {
                break;
            }
            tokio::task::yield_now().await;
        }
        send(&mut ws, done("finish", say("done"))).await;
        Ok::<_, anyhow::Error>(())
    };
    let (control, _) = Control::new();
    tokio::try_join!(agent.turn("measure job", &control), model)?;
    fs::File::open(root.path().join("leaf-lock"))?.lock_shared()?;
    let jobs = job_events(&root.path().join("home"))?;
    ensure!(jobs.len() == 1, "{mode}: {jobs:?}");
    let job = &jobs[0];
    ensure!(
        job["reason"] == "cancelled" && job["cpu_seconds"].is_number(),
        "{job}"
    );

    ensure!(job["cpu"].as_f64().is_some_and(|x| x > 0.));
    ensure!(job["ram"].as_f64().is_some_and(|x| x > 0.));
    let peak = if cfg!(windows) {
        "peak_job_commit_bytes"
    } else {
        "max_child_rss_bytes"
    };
    ensure!(job[peak].as_u64().is_some_and(|x| x > 0), "{job}");
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn job_samples_busy_grandchild_in_another_session() -> Result<()> {
    measured_tree("sample").await
}
#[tokio::test]
async fn turn_end_drains_and_measures_uncollected_jobs() -> Result<()> {
    measured_tree("finish").await
}
#[cfg(unix)]
#[tokio::test]
async fn solo_bash_background_work_spans_fresh_shells_and_stops_at_turn_end() -> Result<()> {
    let (dir, _home, mut child, mut ws) = job_session("bash").await?;
    let launch = r#"export ONLY_HERE=1
mkfifo go ready hold
nohup bash -c 'read -r _ <go; echo ready >ready; read -r _ <hold' </dev/null >log 2>&1 & echo $! >pid"#;
    let output = call_mode(&mut ws, "bash", "start", json!({"command":launch})).await?;
    ensure!(output.contains("[eval 0]"), "{output}");
    let check = r#"test -z "$ONLY_HERE" || exit 1
echo go >go
cat ready"#;
    let output = call_mode(&mut ws, "bash", "check", json!({"command":check})).await?;
    ensure!(
        output.contains("ready") && output.contains("[eval 0]"),
        "{output}"
    );
    let pid = fs::read_to_string(dir.path().join("pid"))?
        .trim()
        .parse::<i32>()?;
    ensure!(pid > 1);
    // SAFETY: signal zero only checks whether the background child still exists.
    let running = || unsafe { libc::kill(pid, 0) == 0 };
    ensure!(running());
    send(&mut ws, done("end", say("done"))).await;
    ensure!(child.wait().await?.success());
    ensure!(!running(), "Bash job outlived its turn");
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn peered_bash_drains_detached_writers_before_returning() -> Result<()> {
    let (dir, _home, mut child, mut ws) =
        start_exec("bash", tempfile::tempdir()?, false, &["--peer"]).await?;
    let args = json!({"action":"eval", "code":"mkfifo hold; nohup bash -c 'read -r _ <hold' </dev/null >log 2>&1 & echo $! >pid"});
    let output = call_mode(&mut ws, "bash", "start", args).await?;
    ensure!(output.contains("[eval 0]"), "{output}");
    let pid = fs::read_to_string(dir.path().join("pid"))?
        .trim()
        .parse::<u32>()?;
    ensure!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "Writer survived a peered tool call"
    );
    send(&mut ws, done("end", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn parent_death_stops_shell_tree() -> Result<()> {
    tree("bash").await
}
#[tokio::test]
async fn parent_death_stops_foreground_tree() -> Result<()> {
    tree("foreground").await
}
#[tokio::test]
async fn parent_death_stops_job_tree() -> Result<()> {
    tree("death").await
}
#[tokio::test]
async fn leader_exit_stops_job_tree() -> Result<()> {
    tree("exit").await
}
#[cfg(unix)]
#[tokio::test]
async fn interrupt_between_cells_drains_job_tree() -> Result<()> {
    tree("interrupt").await
}
#[cfg(target_os = "linux")]
#[tokio::test]
async fn subreaper_collects_detached_descendant() -> Result<()> {
    tree("escape").await
}

#[cfg(unix)]
#[tokio::test]
async fn interrupt_during_await_drains_job_tree() -> Result<()> {
    tree("interrupt-await").await
}
#[tokio::test]
async fn cell_timeout_during_await_drains_before_notebook_reuse() -> Result<()> {
    tree("reset").await
}
#[tokio::test]
async fn cancel_stops_job_tree() -> Result<()> {
    tree("cancel").await
}
#[tokio::test]
async fn deadline_forces_stubborn_tree_to_stop() -> Result<()> {
    tree("timeout").await
}

#[tokio::test]
async fn launch_failures_release_slots_and_simultaneous_exits_preserve_history() -> Result<()> {
    let (_dir, home, mut child, mut ws) = job_session("ocaml").await?;
    let text = eval(
        &mut ws,
        "batch-jobs",
        r#"
        let launch () = spawn "git" ["--version"] in
        (try ignore (spawn "freehands-no-such-program" []); assert false with Failure _ -> ());
        let jobs = List.init 8 (fun _ -> launch ()) in
        (try ignore (launch ()); assert false with Failure _ -> ());
        List.iter (fun job -> assert (await job = 0)) jobs;
        assert (await (launch ()) = 0);;"#,
    )
    .await?;
    ensure!(text.contains("unit = ()"), "{text}");
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    let jobs = job_events(home.path())?;
    assert_eq!(jobs.len(), 9);
    let mut outputs = std::collections::HashSet::new();
    for job in &jobs {
        assert_eq!(job["exit_code"], 0);
        ensure!(job["cpu_seconds"].is_number());
        ensure!(outputs.insert(job["output_file"].as_str().context("output")?));
    }
    Ok(())
}

/// Start a disposable supervisor with SIGTERM blocked. A correctly launched
/// command receives TERM, completes within the configured grace, and reports
/// the real exit code separately from the timeout indication.
#[cfg(unix)]
#[tokio::test]
async fn supervisor_unblocks_signals_and_allows_graceful_timeout() -> Result<()> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    let dir = tempfile::tempdir()?;
    let mut command = tokio::process::Command::new(crate::host::executable());
    command
        .current_dir(dir.path())
        .args([
            "--internal-job",
            "1",
            "/bin/sh",
            "-c",
            // Block in a shell builtin (not a child that could swallow TERM).
            // Require the supervisor to let the handler finish after TERM.
            r#"mkfifo hold release
exec 3<>hold
trap ': >handling; read -r _ <release; exit 23' TERM
read -r _ <&3"#,
        ])
        .env("FREEHANDS_JOB_GRACE_MS", "2000")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // SAFETY: change the child mask only, with async-signal-safe functions.
    unsafe {
        command.pre_exec(|| {
            let mut mask = std::mem::zeroed();
            if libc::sigemptyset(&mut mask) != 0
                || libc::sigaddset(&mut mask, libc::SIGTERM) != 0
                || libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut supervisor = command.spawn()?;
    let lease = supervisor.stdin.take().context("supervisor lease")?;
    let mut reply = supervisor.stdout.take().context("supervisor reply")?;
    let pid = reply.read_u32().await?;
    wait_for_file(&dir.path().join("handling")).await?;
    tokio::fs::write(dir.path().join("release"), b"go\n").await?;
    let code = reply.read_i32().await?;
    let timed_out = reply.read_u8().await?;
    drop(lease);
    ensure!(supervisor.wait().await?.success());
    ensure!(
        pid > 0 && code == 23 && timed_out == 1,
        "pid={pid} exit={code} timeout={timed_out}"
    );
    Ok(())
}

#[tokio::test]
async fn foreground_helper_cleanup_preserves_bindings_and_managed_build() -> Result<()> {
    foreground_cleanup("exit").await
}

#[cfg(unix)]
#[tokio::test]
async fn direct_session_child_preserves_bindings_and_managed_build() -> Result<()> {
    foreground_cleanup("direct-session").await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn detached_foreground_helper_preserves_bindings_and_managed_build() -> Result<()> {
    foreground_cleanup("escape").await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn starlark_drains_detached_helper_ignoring_term() -> Result<()> {
    drain_ignoring_term("starlark").await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn blood_drains_detached_helper_ignoring_term() -> Result<()> {
    drain_ignoring_term("blood").await
}

#[cfg(target_os = "linux")]
async fn drain_ignoring_term(provider: &str) -> Result<()> {
    let (dir, _home, mut child, mut ws) = job_session(provider).await?;
    let _lease = fixture_lease(dir.path(), "escape")?;
    fs::write(dir.path().join("ignore-term"), b"")?;
    let exe = serde_json::to_string(&std::env::current_exe()?)?;
    let (code, check, launch) = if provider == "blood" {
        (
            format!(
                r##"let saved = 42
run(r#"[{exe},"--ignored","--exact","notebook::jobs::tree_fixture"]"#)
saved"##
            ),
            "saved",
            "42",
        )
    } else {
        (
            format!(
                r#"saved = 42
run({exe}, ["--ignored", "--exact", "notebook::jobs::tree_fixture"])"#
            ),
            "print(saved)",
            "[new notebook 0]",
        )
    };
    for (id, code, expected) in [("launch", code.as_str(), launch), ("check", check, "42")] {
        let text = call_mode(&mut ws, provider, id, json!({"action":"eval","code":code})).await?;
        ensure!(
            text.contains(expected) && !text.contains("notebook reset"),
            "{text}"
        );
        let lock = fs::File::open(dir.path().join("leaf-lock"))?;
        ensure!(lock.try_lock().is_ok(), "detached helper survived cell");
    }
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

async fn foreground_cleanup(mode: &str) -> Result<()> {
    let (dir, _home, mut child, mut ws) = job_session("ocaml").await?;
    let _lease = fixture_lease(dir.path(), mode)?;
    let hold = hold_job(dir.path())?;
    let start = format!("let build = spawn {};;", held_command()?);
    let text = eval(&mut ws, "start", &start).await?;
    ensure!(text.contains("val build : int"), "{text}");
    let exe = serde_json::to_string(&std::env::current_exe()?)?;
    let code = if mode == "direct-session" {
        format!(
            r#"let result =
  let listener = Unix.socket ~cloexec:true Unix.PF_INET Unix.SOCK_STREAM 0 in
  Unix.bind listener (Unix.ADDR_INET (Unix.inet_addr_loopback, 0));
  Unix.listen listener 1;
  let port = match Unix.getsockname listener with Unix.ADDR_INET (_, p) -> p | _ -> assert false in
  Unix.putenv "FREEHANDS_LEAF_READY" (Printf.sprintf "127.0.0.1:%d" port);
  let _pid = Unix.create_process {exe} [|{exe}; "--ignored"; "--exact"; "notebook::jobs::tree_fixture"|]
    Unix.stdin Unix.stdout Unix.stderr in
  let ready, _ = Unix.accept listener in
  Unix.close ready; Unix.close listener; 0;;"#
        )
    } else {
        format!(
            r#"let result = run {exe} ["--ignored"; "--exact"; "notebook::jobs::tree_fixture"];;"#
        )
    };
    let text = eval(&mut ws, "foreground", &code).await?;
    ensure!(text.contains("val result : int = 0"), "{text}");
    ensure!(dir.path().join("leaf-ready").exists());
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.path().join("leaf-lock"))?;
    ensure!(lock.try_lock().is_ok(), "foreground helper survived cell");
    let text = eval(
        &mut ws,
        "poll",
        r#"assert (not (poll build)); write "go" "yes";;"#,
    )
    .await?;
    ensure!(text.contains("unit = ()"), "{text}");
    drop(hold);
    let text = eval(&mut ws, "collect", "result + await build;;").await?;
    ensure!(text.contains("int = 7"), "{text}");
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}
