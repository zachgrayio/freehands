//! A standalone interpreter exercises the public wire contract without a Rust SDK.
use super::*;
use std::{fs, path::Path, process::Command};

fn cli(home: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new(crate::host::executable())
        .env("FREEHANDS_HOME", home)
        .arg("code_mode")
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8(out.stdout)?)
}
fn install(home: &Path, script: &str) -> Result<()> {
    let dir = home.join("example plugin");
    fs::create_dir_all(&dir)?;
    let python = std::env::var_os("PYTHON3")
        .map(std::path::PathBuf::from)
        .or_else(|| which::which("python3").ok())
        .or_else(|| which::which("python").ok())
        .context("Python 3 required")?;
    #[cfg(windows)]
    let python = if home.join("venv/Scripts/python.exe").exists() {
        home.join("venv/Scripts/python.exe")
    } else {
        python
    };
    let spec = include_str!("../../../code_modes/examples/python/plugin.toml")
        .replace("\"/usr/bin/python3\"", &serde_json::to_string(&python)?);
    fs::write(dir.join("plugin.toml"), spec)?;
    fs::write(dir.join("worker.py"), script)?;
    cli(
        home,
        &["add", "python", dir.to_str().context("plugin path")?],
    )?;
    Ok(())
}
#[tokio::test]
async fn external_worker_registration_capabilities_and_reset() -> Result<()> {
    let home = tempfile::tempdir()?;
    #[cfg(windows)]
    ensure!(
        Command::new(std::env::var_os("PYTHON3").unwrap_or_else(|| "python".into()))
            .args(["-m", "venv", "--without-pip"])
            .arg(home.path().join("venv"))
            .status()?
            .success()
    );
    install(
        home.path(),
        include_str!("../../../code_modes/examples/python/worker.py"),
    )?;
    assert!(cli(home.path(), &["list"])?.lines().any(|s| s == "python"));
    cli(home.path(), &["check", "python"])?;
    let (_dir, home, mut child, mut ws) = start_session("python", home).await?;
    for (i, (action, code, expected)) in [
        (
            "eval",
            "import os\nassert 'OPENAI_API_KEY' not in os.environ\nx=21\nprint('defined')",
            "defined",
        ),
        ("pop", "", "Unsupported notebook action"),
        ("eval", "print(x*2)", "42"),
        ("eval", "os._exit(7)", "notebook reset"),
        ("eval", "print('x' in globals())", "False"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = call_mode(
            &mut ws,
            "python",
            &format!("python{i}"),
            json!({"action":action,"code":code}),
        )
        .await?;
        ensure!(text.contains(expected), "{code}: {text}");
    }
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(
        timeout(Duration::from_secs(5), child.wait())
            .await??
            .success()
    );
    cli(home.path(), &["remove", "python"])?;
    assert!(home.path().join("example plugin/worker.py").is_file());
    assert!(!cli(home.path(), &["list"])?.contains("python"));
    Ok(())
}
#[tokio::test]
async fn prewarmed_inspectors_are_consumed_once_and_refilled_after_a_wave() -> Result<()> {
    let home = tempfile::tempdir()?;
    let worker = include_str!("../../../code_modes/examples/python/worker.py")
        .replace("\r\n", "\n")
        .replace("name=\"python\"", "name=\"warm\"")
        .replace(
            "\"persistent\": True",
            "\"inspect\": True, \"persistent\": True",
        )
        .replace(
            "request[\"action\"] != \"eval\"",
            "request[\"action\"] != \"inspect\"",
        )
        .replace(
            "        continue\n    if request[\"type\"] == \"check\"",
            r#"        marker = str(os.getpid()) + '-' + os.urandom(8).hex()
        namespace['__marker'] = marker
        open(os.path.join(os.path.dirname(__file__), marker), 'w').close()
        continue
    if request["type"] == "check""#,
        );
    install(home.path(), &worker)?;
    let registry = home.path().join("code_modes");
    let spec = fs::read_to_string(registry.join("python.toml"))?
        .replace("name = \"python\"", "name = \"warm\"")
        .replace("prewarm_inspect = false", "prewarm_inspect = true")
        .replace("inspect = false", "inspect = true");
    fs::write(registry.join("warm.toml"), spec)?;
    let (_dir, home, mut child, mut ws) = start_session("warm", home).await?;
    let initialized = async |count| -> Result<Vec<String>> {
        timeout(Duration::from_secs(10), async {
            loop {
                let mut pids = Vec::new();
                for entry in fs::read_dir(home.path().join("example plugin"))? {
                    let name = entry?.file_name().to_string_lossy().into_owned();
                    if name.contains('-') {
                        pids.push(name);
                    }
                }
                if pids.len() >= count {
                    return Ok(pids);
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?
    };
    // Observe actual handshakes before sending any model code. No timing
    // threshold on inspection latency is needed to prove the pool was used.
    let first = initialized(2).await?;
    assert_eq!(first.len(), 2);
    let args = json!({"action":"inspect", "code":"assert 'used' not in globals(); used=True; print(__marker)"});
    let calls = (0..4)
        .map(|i| {
            json!({
                "type":"function_call", "name":"warm", "call_id":format!("warm{i}"),
                "arguments":args.to_string()
            })
        })
        .collect();
    send(&mut ws, done("wave", Value::Array(calls))).await;
    let reply = recv(&mut ws).await;
    let results: Vec<_> = reply["input"]
        .as_array()
        .context("results")?
        .iter()
        .filter_map(|item| item["output"].as_str())
        .collect();
    assert_eq!(results.len(), 4, "{results:?}");
    for pid in first {
        assert_eq!(
            results
                .iter()
                .filter(|s| s.lines().next() == Some(pid.as_str()))
                .count(),
            1,
            "{results:?}"
        );
    }
    assert!(
        results.iter().all(|s| s.contains("[inspect 0]")),
        "{results:?}"
    );
    // Four consumed workers and four fresh replacements.
    assert_eq!(initialized(8).await?.len(), 8);
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(
        timeout(Duration::from_secs(10), child.wait())
            .await??
            .success()
    );
    Ok(())
}

#[test]
fn worker_rejects_invalid_or_oversized_greetings() -> Result<()> {
    for (script, expected) in [
        (
            "sys.stderr.write('a'*200000); raise RuntimeError('missing interpreter package')",
            "missing interpreter package",
        ),
        (
            "import sys;sys.stdout.buffer.write(b'\\xff'*4)",
            "Oversized code-mode frame",
        ),
        (
            "import sys;sys.stdout.buffer.write(b'\\x00\\x00\\x00\\x02{}')",
            "Invalid code-mode frame",
        ),
        (
            "import sys;sys.stdout.buffer.write(b'\\x00\\x00\\x00\\x04{}')",
            "early eof",
        ),
    ] {
        let home = tempfile::tempdir()?;
        let script = format!(
            "import sys\ns=sys.stdin.buffer\ns.read(int.from_bytes(s.read(4),'big'))\n{script}"
        );
        install(home.path(), &script)?;
        let err = cli(home.path(), &["check", "python"]).expect_err("bad handshake accepted");
        ensure!(err.to_string().contains(expected), "{err}");
    }
    Ok(())
}

#[tokio::test]
async fn stateless_worker_and_descriptor_mismatch() -> Result<()> {
    let home = tempfile::tempdir()?;
    let worker = include_str!("../../../code_modes/examples/python/worker.py")
        .replace(
            "\"persistent\": True, \"bindings\": True, \"diagnostics\": True",
            "",
        )
        .replace("bindings=bindings[:512]", "bindings=[]");
    install(home.path(), &worker)?;
    let err = cli(home.path(), &["check", "python"]).expect_err("mismatched capabilities");
    ensure!(err.to_string().contains("registration mismatch"), "{err}");
    let file = home.path().join("code_modes/python.toml");
    let spec = fs::read_to_string(&file)?;
    fs::write(
        file,
        spec.split("[capabilities]").next().context("manifest")?,
    )?;
    let (_dir, _home, mut child, mut ws) = start_session("python", home).await?;
    for id in ["first", "second"] {
        let text = call_mode(
            &mut ws,
            "python",
            id,
            json!({"action":"eval","code":"print('x' in globals()); x = 1"}),
        )
        .await?;
        ensure!(
            text.contains("False") && text.contains("[eval 0]"),
            "{text}"
        );
    }
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(
        timeout(Duration::from_secs(5), child.wait())
            .await??
            .success()
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn external_worker_cannot_keep_a_detached_child_between_cells() -> Result<()> {
    let home = tempfile::tempdir()?;
    install(
        home.path(),
        include_str!("../../../code_modes/examples/python/worker.py"),
    )?;
    let (dir, _home, mut child, mut ws) = start_session("python", home).await?;
    let code = r#"import subprocess
p = subprocess.Popen(['sleep', '30'], start_new_session=True)
with open('pid', 'w') as f:
    f.write(str(p.pid))"#;
    let text = call_mode(
        &mut ws,
        "python",
        "detached",
        json!({"action":"eval","code":code}),
    )
    .await?;
    ensure!(text.contains("notebook reset"), "{text}");
    let pid: u32 = fs::read_to_string(dir.path().join("pid"))?.parse()?;
    timeout(Duration::from_secs(3), async {
        // SAFETY: signal zero probes existence without sending a signal.
        while unsafe { libc::kill(pid as i32, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .context("detached subprocess survived")?;
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(
        timeout(Duration::from_secs(5), child.wait())
            .await??
            .success()
    );
    Ok(())
}

#[tokio::test]
async fn switch_cancels_stalled_handshake_before_discarding_current_mode() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let marker = home.path().join("checking");
    let worker = include_str!("../../../code_modes/examples/python/worker.py").replace(
        "        send(type=\"ready\"",
        &format!("        open({}, 'w').close()\n        import time; time.sleep(30)\n        send(type=\"ready\"", serde_json::to_string(&marker)?),
    );
    install(home.path(), &worker)?;
    let (_, mut term) =
        super::super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "bash"]).await?;
    term.until("Trust this folder").await;
    term.type_keys("n");
    term.until("Ask anything").await;
    term.type_keys("/code python\r");
    timeout(Duration::from_secs(5), async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    term.type_keys("\x03");
    timeout(Duration::from_secs(4), term.until("Interrupted")).await?;
    term.type_keys("/code bash\r");
    term.until("Already using Bash").await;
    Ok(())
}

#[tokio::test]
async fn inspector_counts_successes_without_optional_depth() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let worker =
        include_str!("../../../code_modes/examples/python/worker.py").replace("depth=depth, ", "");
    install(home.path(), &worker)?;
    let (server, mut term) =
        super::super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "python"]).await?;
    term.until("Trust this folder").await;
    term.type_keys("n");
    term.until("Ask anything").await;
    term.type_keys("evaluate\r");
    let (stream, _) = timeout(Duration::from_secs(10), server.accept()).await??;
    let mut ws = accept_async(stream).await?;
    recv(&mut ws).await;
    term.type_keys("/code\r");
    term.until("Read only during turn").await;
    for (id, code) in [("one", "x=1"), ("fail", "1/0"), ("two", "x+=1")] {
        call_mode(&mut ws, "python", id, json!({"action":"eval","code":code})).await?;
    }
    term.until("2 cells").await;
    send(&mut ws, done("end", say("done"))).await;
    Ok(())
}

#[test]
fn list_reports_bad_manifests_and_rejects_mixed_case_ids() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path().join("code_modes/broken");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("plugin.toml"), "invalid !")?;
    let output = Command::new(crate::host::executable())
        .env("FREEHANDS_HOME", home.path())
        .args(["code_mode", "list"])
        .output()?;
    ensure!(output.status.success());
    let warning = String::from_utf8(output.stderr)?;
    ensure!(
        warning.contains("broken") && warning.contains("Invalid code-mode manifest"),
        "{warning}"
    );
    ensure!(!String::from_utf8(output.stdout)?.contains("broken"));
    for id in ["Ocaml", "PYTHON"] {
        let err = cli(home.path(), &["add", id, "."]).expect_err("mixed-case ID accepted");
        ensure!(err.to_string().contains("lowercase"), "{err}");
    }
    Ok(())
}
