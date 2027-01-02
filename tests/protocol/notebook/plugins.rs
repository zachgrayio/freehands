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
fn python_executable() -> Result<std::path::PathBuf> {
    std::env::var_os("PYTHON3")
        .map(std::path::PathBuf::from)
        .or_else(|| which::which("python3").ok())
        .or_else(|| which::which("python").ok())
        .context("Python 3 required")
}
// A pyenv shim can require Bash and other PATH tools. Resolve it before
// deliberately restricting PATH to the fake mise directory.
fn isolated_python() -> Result<std::path::PathBuf> {
    let out = Command::new(python_executable()?)
        .args([
            "-I",
            "-c",
            "import json, sys; print(json.dumps(sys.executable))",
        ])
        .output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}

fn install(home: &Path, script: &str) -> Result<()> {
    let dir = home.join("example plugin");
    fs::create_dir_all(&dir)?;
    let python = python_executable()?;
    #[cfg(windows)]
    let python = if home.join("venv/Scripts/python.exe").exists() {
        home.join("venv/Scripts/python.exe")
    } else {
        python
    };
    let spec = include_str!("fixture/plugin.toml")
        .replace("\"/usr/bin/python3\"", &serde_json::to_string(&python)?);
    fs::write(dir.join("plugin.toml"), spec)?;
    fs::write(dir.join("worker.py"), script)?;
    cli(
        home,
        &["add", "python", dir.to_str().context("plugin path")?],
    )?;
    Ok(())
}
// No network or installed mise needed. Record calls relative to the provider
// and return a real interpreter so the staged protocol check is not mocked.
fn fake_mise(bin: &Path) -> Result<()> {
    #[cfg(windows)]
    fs::write(
        bin.join("mise.cmd"),
        r#"@echo off
if not defined TEST_CALLS set "TEST_CALLS=calls"
>>"%TEST_CALLS%" echo %~1 %~2
if exist override.py "%TEST_TOOL%" -I override.py %~1
if exist override.py exit /b %errorlevel%
if "%~2"=="nbb" set "TEST_TOOL=%TEST_NBB%"
if "%~1"=="which" echo %TEST_TOOL%
"#
        .replace('\n', "\r\n"),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mise = bin.join("mise");
        fs::write(
            &mise,
            r#"#!/bin/sh
echo "$*" >> "${TEST_CALLS:-calls}"
if test -f override.py; then exec "$TEST_TOOL" -I override.py "$1"; fi
if test "$2" = nbb; then TEST_TOOL="$TEST_NBB"; fi
if test "$1" = which; then echo "$TEST_TOOL"; fi
"#,
        )?;
        fs::set_permissions(mise, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

async fn mise_terminal(
    workspace: &Path,
    home: &Path,
    args: &[&str],
) -> Result<super::super::pty::Terminal> {
    mise_terminal_with(
        workspace,
        home,
        args,
        &std::path::absolute(python_executable()?)?,
    )
    .await
}

async fn mise_terminal_with(
    workspace: &Path,
    home: &Path,
    args: &[&str],
    python: &Path,
) -> Result<super::super::pty::Terminal> {
    let bin = home.join("bin");
    fs::create_dir(&bin)?;
    fake_mise(&bin)?;
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))?;
    let (_, mut term) = super::super::pty::launch_terminal_env(
        workspace,
        home,
        args,
        &[("PATH", &path), ("TEST_TOOL", python.as_os_str())],
    )
    .await?;
    term.skip_project().await;
    Ok(term)
}

#[tokio::test]
async fn mise_settings_can_extend_a_live_custom_registry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let workspace = tempfile::tempdir()?;
    let worker = include_str!("fixture/worker.py");
    install(home, worker)?;
    let config = home.join("config.json");
    let initial = r#"{"auto_providers":["python"]}"#;
    fs::write(&config, initial)?;
    let mut term = mise_terminal(workspace.path(), home, &[]).await?;

    // Drop in a new worker *after* the initial custom registry was loaded.
    let dir = home.join("code_modes/extra");
    fs::create_dir(&dir)?;
    let spec = include_str!("fixture/plugin.toml")
        .replace("/usr/bin/python3", "{tool:python}")
        .replace("name = \"python\"", "name = \"extra\"");
    fs::write(dir.join("plugin.toml"), spec)?;
    fs::write(
        dir.join("worker.py"),
        worker.replace("name=\"python\"", "name=\"extra\""),
    )?;
    fs::write(dir.join("mise.toml"), "[tools]\npython = '3.13'\n")?;
    fs::write(dir.join("mise.lock"), "fixture")?;
    term.type_keys("/settings\r");
    term.until("JSON · preview").await;
    term.type_keys("\t\x01\x1b[200~{\"auto_providers\":[\"python\",\"extra\"]}\x1b[201~");
    term.until("Modified").await;
    term.type_keys("\x13");
    term.until("Install extra via mise?").await;
    ensure!(!dir.join("calls").exists());
    assert_eq!(
        freehands::config(home)?["auto_providers"],
        json!(["python"])
    );
    // Stall the installer on a real socket. Cancel must stop the process,
    // leave the draft available, and never publish a late registration.
    let control = TcpListener::bind("127.0.0.1:0").await?;
    let wait = dir.join("override.py");
    fs::write(
        &wait,
        format!(
            "import socket\nsocket.create_connection(('127.0.0.1', {}), 30).recv(1)\n",
            control.local_addr()?.port()
        ),
    )?;
    term.type_keys("y");
    term.until("Installing extra").await;
    let (stream, _) = control.accept().await?;
    term.type_keys("\x1b");
    term.until("Installation canceled").await;
    reaped(stream).await?;
    ensure!(!home.join("code_modes/extra.toml").exists());
    assert_eq!(
        freehands::config(home)?["auto_providers"],
        json!(["python"])
    );
    fs::remove_file(wait)?;
    fs::remove_file(dir.join("calls"))?;
    term.type_keys("\x13");
    term.until("Install extra via mise?").await;
    term.type_keys("y");
    term.until("Auto providers · python, extra").await;
    assert_eq!(
        freehands::config(home)?["auto_providers"],
        json!(["python", "extra"])
    );
    assert_eq!(
        fs::read_to_string(dir.join("calls"))?
            .lines()
            .collect::<Vec<_>>(),
        ["install --locked", "which python"]
    );
    Ok(())
}

#[test]
fn mise_requires_approval_and_checks_before_publish() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let dir = home.join("trusted plugin");
    let bin = home.join("bin");
    fs::create_dir(&dir)?;
    fs::create_dir(&bin)?;
    let manifest = include_str!("fixture/plugin.toml")
        .replace("/usr/bin/python3", "{tool:python}")
        .replace("worker.py\"]", "worker.py\", \"{tool:python}\"]");
    fs::write(dir.join("plugin.toml"), &manifest)?;
    fs::write(dir.join("mise.toml"), "[tools]\npython = '3.13'\n")?;
    let reg = home.join("code_modes/python.toml");
    let calls = dir.join("calls");
    let python = isolated_python()?;
    let invoke = |args: &[&str], tool: &Path, directory: Option<&Path>| {
        Command::new(crate::host::executable())
            .env("FREEHANDS_HOME", home)
            .env("PATH", &bin)
            .env("TEST_TOOL", tool)
            .env("MISE_ENV", "dev")
            .env("MISE_PROFILE", "dev")
            .env("MISE_CONFIG_FILE", home.join("other.toml"))
            .env("MISE_TRUSTED_CONFIG_PATHS", home)
            .arg("code_mode")
            .args(args)
            .args(directory)
            .output()
    };
    let run = |args: &[&str], tool: &Path| invoke(args, tool, Some(&dir));
    let args = ["add", "--mise", "python"];
    let add = || run(&args, &python);
    let rejected = |out: std::process::Output, reason: &str| -> Result<()> {
        let stderr = String::from_utf8_lossy(&out.stderr);
        ensure!(
            !out.status.success() && stderr.contains(reason),
            "expected {reason}: {stderr}"
        );
        ensure!(!reg.exists(), "published after {reason}");
        Ok(())
    };
    rejected(run(&["add", "python"], &python)?, "--yes")?;
    rejected(run(&["add"], &python)?, "--yes")?;
    rejected(
        run(&["add", "--yes", "other"], &python)?,
        "Wrong plugin name",
    )?;
    rejected(add()?, "mise.lock")?;
    fs::write(dir.join("mise.lock"), "fixture")?;
    rejected(add()?, "Install mise")?;

    fake_mise(&bin)?;
    fs::write(
        dir.join("plugin.toml"),
        format!("python_requirements = true\n{manifest}"),
    )?;
    rejected(add()?, "Missing requirements.txt")?;
    ensure!(!calls.exists());
    fs::write(
        dir.join("plugin.toml"),
        manifest.replace("{tool:python}", "{tool:--help}"),
    )?;
    rejected(add()?, "Invalid tool name")?;
    ensure!(!calls.exists());
    fs::write(dir.join("plugin.toml"), manifest)?;
    // Exceed the pipe capacity. Only a terminal-safe tail should reach the CLI.
    let script = dir.join("override.py");
    fs::write(
        &script,
        r#"import os, sys
assert not {'MISE_ENV', 'MISE_PROFILE', 'MISE_CONFIG_FILE', 'MISE_TRUSTED_CONFIG_PATHS'}.intersection(os.environ)
assert os.environ['MISE_LOCKED'] == '1'
sys.stderr.buffer.write(b'first line\n' + b'x' * 262144 + b'\x1b[31mlast line\x1b[0m\x07\r\n')
sys.exit(1)
"#,
    )?;
    let failure = add()?;
    let message = String::from_utf8_lossy(&failure.stderr);
    ensure!(message.len() < 9 * 1024, "unbounded installer stderr");
    ensure!(
        message.contains("last line") && !message.contains("first line"),
        "{message}"
    );
    ensure!(
        !message.contains(['\x1b', '\x07', '\r']),
        "raw terminal controls"
    );
    rejected(failure, "mise install --locked failed")?;
    fs::write(
        &script,
        "import sys\nif sys.argv[1] == 'which': print('x' * 262144)\n",
    )?;
    rejected(add()?, "mise which output too large")?;
    fs::remove_file(script)?;
    rejected(run(&args, Path::new("plugin.toml"))?, "absolute path")?;
    // A valid prompt is insufficient: the handshake must match the manifest.
    let worker = include_str!("fixture/worker.py");
    fs::write(
        dir.join("worker.py"),
        worker.replace("\"bindings\": True", "\"bindings\": False"),
    )?;
    rejected(add()?, "registration mismatch")?;
    fs::remove_file(&calls)?;
    fs::write(dir.join("worker.py"), worker)?;
    let out = run(&["add", "--yes"], &python)?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let saved: toml::Table = toml::from_str(&fs::read_to_string(&reg)?)?;
    assert_eq!(saved["command"].as_str(), python.to_str());
    assert_eq!(saved["args"][3].as_str(), python.to_str());
    ensure!(!add()?.status.success(), "replaced existing plugin");
    assert_eq!(
        fs::read_to_string(&calls)?.lines().collect::<Vec<_>>(),
        ["install --locked", "which python"]
    );
    cli(home, &["remove", "python"])?;
    let manual = home.join("code_modes/python");
    fs::rename(&dir, &manual)?;
    let calls = manual.join("calls");
    fs::remove_file(&calls)?;
    let launch = |args: &[&str]| invoke(args, &python, None);
    let list = launch(&["list"])?;
    ensure!(list.status.success() && list.stderr.is_empty(), "{list:?}");
    ensure!(String::from_utf8(list.stdout)?.contains("python (pending"));
    rejected(launch(&["check", "python"])?, "code_mode install python")?;
    rejected(launch(&["install", "python"])?, "--yes")?;
    ensure!(!calls.exists());
    let installed = launch(&["install", "--yes", "python"])?;
    ensure!(installed.status.success(), "{installed:?}");
    let list = launch(&["list"])?;
    ensure!(list.status.success() && list.stderr.is_empty(), "{list:?}");
    assert_eq!(String::from_utf8(list.stdout)?.matches("python").count(), 1);
    cli(home, &["check", "python"])?;
    assert_eq!(
        fs::read_to_string(&calls)?.lines().collect::<Vec<_>>(),
        ["install --locked", "which python"]
    );
    // A ready drop-in wins over an older managed registration of the same name.
    let source = manual.join("plugin.toml");
    let pending = fs::read_to_string(&source)?;
    fs::copy(&reg, &source)?;
    let list = launch(&["list"])?;
    ensure!(list.status.success());
    assert_eq!(String::from_utf8(list.stdout)?.matches("python").count(), 1);
    let warning = String::from_utf8(list.stderr)?;
    ensure!(
        warning.contains("using") && warning.contains("plugin.toml"),
        "{warning}"
    );
    fs::write(source, pending)?;
    cli(home, &["remove", "python"])?;
    ensure!(cli(home, &["list"])?.contains("python (pending"));
    fs::rename(&manual, &dir)?;
    let out = add()?;
    ensure!(out.status.success(), "{out:?}");
    fs::remove_dir_all(bin)?;
    fs::remove_file(dir.join("mise.toml"))?;
    fs::remove_file(dir.join("mise.lock"))?;
    cli(home, &["check", "python"])?;
    cli(home, &["remove", "python"])?;
    ensure!(dir.join("worker.py").is_file() && !reg.exists());
    Ok(())
}

fn private_host(dir: &Path) -> Result<std::path::PathBuf> {
    let host = dir.join(format!("freehands{}", std::env::consts::EXE_SUFFIX));
    // Hard-link the binary, not the runfiles symlink: current_exe determines
    // where the host looks for bundled manifests.
    let source = fs::canonicalize(crate::host::executable())?;
    if fs::hard_link(&source, &host).is_err() {
        // In a Linux sandbox the runfiles mount can reject hard links. A
        // sibling test forking during fs::copy can inherit the write handle
        // until exec and make the first launch fail with ETXTBSY. Open that
        // handle only inside a separate process, and wait for its exit.
        #[cfg(target_os = "linux")]
        ensure!(
            Command::new("cp")
                .arg(source)
                .arg(&host)
                .status()?
                .success()
        );
        #[cfg(not(target_os = "linux"))]
        fs::copy(source, &host)?;
    }
    Ok(host)
}

fn pending_python(dir: &Path) -> Result<()> {
    let spec = include_str!("fixture/plugin.toml").replace("/usr/bin/python3", "{tool:python}");
    fs::create_dir_all(dir)?;
    fs::write(dir.join("plugin.toml"), spec)?;
    fs::write(dir.join("worker.py"), include_str!("fixture/worker.py"))?;
    fs::write(dir.join("mise.toml"), "[tools]\npython = '3.13'\n")?;
    fs::write(dir.join("mise.lock"), "fixture")?;
    Ok(())
}

#[tokio::test]
async fn mise_code_switch_checks_the_current_source_and_requires_approval() -> Result<()> {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let workspace = tempfile::tempdir()?;
    let mut term = mise_terminal(workspace.path(), home, &["--tool", "bash"]).await?;
    let config = freehands::config(home)?;

    // A drop-in may arrive after autocomplete took its startup snapshot.
    let dir = home.join("code_modes/python");
    pending_python(&dir)?;
    let registration = home.join("code_modes/python.toml");
    term.type_keys("/code python\r");
    term.until("Install python via mise?").await;
    term.type_keys("\r"); // default No
    term.until("Bash ▾").await;
    ensure!(!dir.join("calls").exists() && !registration.exists());

    fs::remove_file(dir.join("mise.lock"))?;
    term.type_keys("/code python\r");
    term.until("Install python via mise?").await;
    term.type_keys("y");
    term.until("Missing mise.lock").await;
    term.type_keys("\r");
    term.until("Bash ▾").await;
    ensure!(!registration.exists());

    fs::write(dir.join("mise.lock"), "fixture")?;
    term.type_keys("/code python\r");
    term.until("Install python via mise?").await;
    term.type_keys("y");
    term.until("python ▾").await;
    ensure!(registration.is_file());
    term.type_keys("/code bash\r");
    term.until("Bash ▾").await;
    term.type_keys("/code python\r");
    term.until("python ▾").await;
    assert_eq!(freehands::config(home)?, config);
    assert_eq!(
        fs::read_to_string(dir.join("calls"))?
            .lines()
            .collect::<Vec<_>>(),
        ["install --locked", "which python"]
    );
    Ok(())
}

#[test]
fn mise_shipped_definitions_are_pending_until_installed_per_user() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let host = private_host(root)?;
    let home = root.join("home");
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    fake_mise(&bin)?;
    let python = isolated_python()?;
    let shipped = root.join("optional_code_modes/python");
    let manual = home.join("code_modes/python");
    pending_python(&shipped)?;
    let run = |home: &Path, args: &[&str]| -> Result<String> {
        let out = Command::new(&host)
            .env_remove("FREEHANDS_TEST_HOST")
            .env("FREEHANDS_HOME", home)
            .env("PATH", &bin)
            .env("TEST_TOOL", &python)
            .arg("code_mode")
            .args(args)
            .output()?;
        ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8(out.stdout)?)
    };
    let pending = "python (pending: code_mode install python)";
    assert_eq!(run(&home, &["list"])?.trim(), pending);
    let err = run(&home, &["check", "python"]).expect_err("not installed yet");
    ensure!(
        err.to_string().contains("code_mode install python"),
        "{err}"
    );
    ensure!(!shipped.join("calls").exists());
    run(&home, &["install", "--yes", "python"])?;
    assert_eq!(run(&home, &["list"])?.trim(), "python");
    run(&home, &["check", "python"])?;
    assert!(home.join("code_modes/python.toml").is_file());
    assert!(!home.join("config.json").exists());
    assert_eq!(run(&root.join("other"), &["list"])?.trim(), pending);
    run(&home, &["remove", "python"])?;
    assert_eq!(run(&home, &["list"])?.trim(), pending);
    pending_python(&manual)?;
    assert_eq!(run(&home, &["list"])?.trim(), pending);
    run(&home, &["install", "--yes", "python"])?;
    for dir in [&manual, &shipped] {
        assert_eq!(
            fs::read_to_string(dir.join("calls"))?
                .lines()
                .collect::<Vec<_>>(),
            ["install --locked", "which python"]
        );
    }
    Ok(())
}

#[tokio::test]
async fn auto_skips_bundled_cpp_when_only_the_prompt_works() -> Result<()> {
    // Stage a private bundle so this works both with and without a system SDK.
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let worker = include_str!("fixture/worker.py")
        .replace("name=\"python\"", "name=\"cpp\"")
        .replace(
            "        send(type=\"ready\"",
            "        send(type=\"error\", message=\"missing SDK\") #",
        );
    install(dir.path(), &worker)?;
    let modes = dir.path().join("code_modes");
    let manifest = fs::read_to_string(modes.join("python.toml"))?
        .replace("name = \"python\"", "name = \"cpp\"");
    fs::write(modes.join("cpp.toml"), manifest)?;
    fs::write(
        modes.join("bash.toml"),
        format!(
            "name = 'bash'\nprotocol = 1\ncommand = {}\n",
            serde_json::to_string(&provider("bash"))?
        ),
    )?;
    let host = private_host(dir.path())?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut child = tokio::process::Command::new(&host)
        .env_remove("FREEHANDS_TEST_HOST")
        .env_remove("FREEHANDS_TOOL")
        .args([
            "--auth",
            "api",
            "exec",
            "--auto-providers",
            "cpp,bash",
            "show providers",
        ])
        .env("FREEHANDS_HOME", &home)
        .env("OPENAI_API_KEY", "test-key")
        .env(
            "OPENAI_BASE_URL",
            format!("http://{}/v1", server.local_addr()?),
        )
        .current_dir(dir.path())
        .kill_on_drop(true)
        .spawn()?;
    let (stream, _) = server.accept().await?;
    let mut ws = accept_async(stream).await?;
    let first = recv(&mut ws).await;
    let tools = first["tools"].as_array().context("tools")?;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "bash");
    send(&mut ws, done("end", say("done"))).await;
    ensure!(child.wait().await?.success());
    let output = Command::new(host)
        .env_remove("FREEHANDS_TEST_HOST")
        .args(["acp", "--auto-providers", "cpp"])
        .env("FREEHANDS_HOME", home)
        .output()?;
    assert!(
        !output.status.success() && String::from_utf8_lossy(&output.stderr).contains("missing SDK"),
        "{output:?}"
    );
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
    install(home.path(), include_str!("fixture/worker.py"))?;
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
    ensure!(child.wait().await?.success());
    cli(home.path(), &["remove", "python"])?;
    assert!(home.path().join("example plugin/worker.py").is_file());
    assert!(cli(home.path(), &["list"])?.contains("python (pending"));
    Ok(())
}
// Control actual interpreter handshakes over a second pipe. No polling or
// assumptions about how long an interpreter takes to launch.
async fn inspector_fixture() -> Result<(tempfile::TempDir, TcpListener)> {
    let home = tempfile::tempdir()?;
    let control = TcpListener::bind("127.0.0.1:0").await?;
    let worker = include_str!("fixture/worker.py")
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
            "        send(type=\"ready\"",
            r#"        import socket
        control = socket.create_connection(('127.0.0.1', PORT))
        namespace['__marker'] = str(control.getsockname()[1])
        if control.recv(1) != b'y':
            sys.exit(1)
        send(type="ready""#,
        )
        .replace("PORT", &control.local_addr()?.port().to_string());
    install(home.path(), &worker)?;
    let registry = home.path().join("code_modes");
    let spec = fs::read_to_string(registry.join("python.toml"))?
        .replace("name = \"python\"", "name = \"warm\"")
        .replace("prewarm_inspect = false", "prewarm_inspect = true")
        .replace("inspect = false", "inspect = true");
    fs::write(registry.join("warm.toml"), spec)?;
    Ok((home, control))
}

async fn launch(control: &TcpListener, answer: &[u8]) -> Result<TcpStream> {
    use tokio::io::AsyncWriteExt;
    let (mut stream, _) = control.accept().await?;
    stream.write_all(answer).await?;
    Ok(stream)
}

async fn reaped(mut stream: TcpStream) -> Result<()> {
    use tokio::io::AsyncReadExt;
    match stream.read_u8().await {
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
            ) =>
        {
            Ok(())
        }
        result => anyhow::bail!("expected worker socket closure: {result:?}"),
    }
}

async fn wave(ws: &mut Socket, id: &str, count: usize) {
    let args = json!({"action":"inspect", "code":"assert 'used' not in globals(); used=True; print(__marker)"});
    let calls = (0..count)
        .map(|i| {
            json!({
                "type":"function_call", "name":"warm", "call_id":format!("{id}{i}"),
                "arguments":args.to_string()
            })
        })
        .collect();
    send(ws, done(id, Value::Array(calls))).await;
}

#[tokio::test]
async fn peered_inspectors_are_consumed_once_and_reaped_on_finish() -> Result<()> {
    let (home, control) = inspector_fixture().await?;
    let (dir, home, mut peer, mut other) = start_exec("bash", home, false, &["--peer"]).await?;
    let (_dir, _home, mut child, mut ws) =
        start_exec_in("warm", home, dir, false, &["--peer"], false).await?;
    wave(&mut ws, "first", 2).await;
    for _ in 0..2 {
        launch(&control, b"y").await?;
    }
    let reply = recv(&mut ws).await;
    assert!(reply.to_string().contains("[inspect 0]"), "{reply}");
    let a = launch(&control, b"y").await?;
    let b = launch(&control, b"y").await?;
    wave(&mut ws, "second", 2).await;
    let reply = recv(&mut ws).await;
    let results: Vec<_> = reply["input"]
        .as_array()
        .context("results")?
        .iter()
        .filter_map(|item| item["output"].as_str())
        .collect();
    for worker in [a, b] {
        let marker = worker.peer_addr()?.port().to_string();
        ensure!(
            results
                .iter()
                .any(|s| s.lines().next() == Some(marker.as_str()) && s.contains("[inspect 0]")),
            "{results:?}"
        );
        reaped(worker).await?;
    }
    // Leave two real workers stalled in initialize. Finishing must interrupt
    // their handshake, not wait for the provider's ten-second timeout.
    let a = launch(&control, b"").await?;
    let b = launch(&control, b"").await?;
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    reaped(a).await?;
    reaped(b).await?;
    send(&mut other, done("peer", say("done"))).await;
    ensure!(peer.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn failed_speculation_keeps_healthy_slot_and_stops_refilling() -> Result<()> {
    let (home, control) = inspector_fixture().await?;
    let (_dir, _home, mut child, mut ws) = start_session("warm", home).await?;
    wave(&mut ws, "first", 2).await;
    for _ in 0..2 {
        launch(&control, b"y").await?;
    }
    recv(&mut ws).await;
    let failed = launch(&control, b"n").await?;
    let healthy = launch(&control, b"y").await?;
    reaped(failed).await?;
    wave(&mut ws, "next", 1).await;
    let reply = recv(&mut ws).await;
    ensure!(
        reply
            .to_string()
            .contains(&healthy.peer_addr()?.port().to_string()),
        "{reply}"
    );
    reaped(healthy).await?;
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn inspector_budget_cancellation_and_failed_launch_backoff() -> Result<()> {
    use freehands::shell::{Cell, Local, Runner, ToolMode};
    use tokio_util::sync::CancellationToken;

    let (home, control) = inspector_fixture().await?;
    let mode: ToolMode = "warm".parse().expect("test provider ID");
    mode.register(home.path()).await?;
    let dir = home.path();
    let cancel = CancellationToken::new();
    let mut first = Local::new(1);
    let mut second = Local::new(8);
    first.prepare_inspections(mode, dir, dir, 8, &cancel).await;
    let stalled = launch(&control, b"").await?;
    second.prepare_inspections(mode, dir, dir, 8, &cancel).await;
    assert_eq!(first.inspection_stats().launched, 1);
    assert_eq!(second.inspection_stats().launched, 3);
    // A dropped checkout must not orphan an interpreter whose handshake
    // hasn't returned. Observe its actual OS socket, not a mocked task.
    let args = Cell::decode_for(
        r#"{"action":"inspect","code":"print(123)","timeout_s":1}"#,
        mode,
    )?;
    let path = dir.join("output");
    {
        let pending = first.execute(&args, dir, dir, &path, &cancel);
        tokio::pin!(pending);
        assert!(futures_util::poll!(&mut pending).is_pending());
    }
    reaped(stalled).await?;
    first.finish_turn().await?;
    let mut pending = Vec::new();
    for _ in 0..3 {
        pending.push(launch(&control, b"").await?);
    }
    drop(second);
    for child in pending {
        reaped(child).await?;
    }

    first.prepare_inspections(mode, dir, dir, 1, &cancel).await;
    let stalled = launch(&control, b"").await?;
    let (_, status) = first.execute(&args, dir, dir, &path, &cancel).await?;
    assert_eq!(status, 124);
    reaped(stalled).await?;
    first.finish_turn().await?;

    first.prepare_inspections(mode, dir, dir, 1, &cancel).await;
    let failed = launch(&control, b"n").await?;
    first.wait_for_inspectors().await;
    reaped(failed).await?;
    first.prepare_inspections(mode, dir, dir, 1, &cancel).await;
    assert_eq!(first.inspection_stats().launched, 1, "retry loop");
    first.finish_turn().await?;
    first.prepare_inspections(mode, dir, dir, 1, &cancel).await;
    let idle = launch(&control, b"y").await?;
    first.wait_for_inspectors().await;
    first.prepare_inspections(mode, dir, dir, 0, &cancel).await;
    reaped(idle).await?;
    first.finish_turn().await?;
    // A narrower follow-up batch should use the untouched half of the
    // previous pool rather than paying for two more handshakes.
    let mut shrinking = Local::new(4);
    shrinking
        .prepare_inspections(mode, dir, dir, 4, &cancel)
        .await;
    let mut sockets = Vec::new();
    for _ in 0..4 {
        sockets.push(launch(&control, b"y").await?);
    }
    shrinking.wait_for_inspectors().await;
    for i in 0..4 {
        if i == 2 {
            shrinking
                .prepare_inspections(mode, dir, dir, 2, &cancel)
                .await;
            assert_eq!(
                shrinking.inspection_stats().launched,
                4,
                "replaced unused workers"
            );
        }
        let (text, status) = shrinking.execute(&args, dir, dir, &path, &cancel).await?;
        ensure!(status == 0 && text.contains("123"), "{text}");
    }
    assert_eq!(shrinking.inspection_stats().ready, 4);
    shrinking.finish_turn().await?;
    for socket in sockets {
        reaped(socket).await?;
    }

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
    let worker = include_str!("fixture/worker.py")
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
    ensure!(child.wait().await?.success());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn external_worker_cannot_keep_a_detached_child_between_cells() -> Result<()> {
    let home = tempfile::tempdir()?;
    install(home.path(), include_str!("fixture/worker.py"))?;
    let (_dir, _home, mut child, mut ws) = start_session("python", home).await?;
    let control = TcpListener::bind("127.0.0.1:0").await?;
    // Pass a connected socket only to the detached process. Its closure
    // proves termination without polling a potentially recycled PID.
    let code = format!(
        r#"import socket, subprocess, sys
with socket.create_connection(('127.0.0.1', {})) as sock:
    subprocess.Popen([sys.executable, '-c', 'import os, sys; os.read(int(sys.argv[1]), 1)', str(sock.fileno())],
                     pass_fds=(sock.fileno(),), start_new_session=True)"#,
        control.local_addr()?.port()
    );
    let text = call_mode(
        &mut ws,
        "python",
        "detached",
        json!({"action":"eval","code":code}),
    )
    .await?;
    ensure!(text.contains("notebook reset"), "{text}");
    reaped(control.accept().await?.0).await?;
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

async fn stall_worker(home: &Path, phase: &str) -> Result<TcpListener> {
    let control = TcpListener::bind("127.0.0.1:0").await?;
    let send = format!("        send(type=\"{phase}\"");
    let template = include_str!("fixture/worker.py");
    ensure!(template.contains(&send), "worker has no {phase} handshake");
    let port = control.local_addr()?.port();
    let worker = template.replace(
        &send,
        &format!("        import socket\n        socket.create_connection(('127.0.0.1', {port})).recv(1)\n{send}"),
    );
    install(home, &worker)?;
    Ok(control)
}

#[tokio::test]
async fn cancel_auto_prompt_at_startup_and_on_session_switch() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let control = stall_worker(home.path(), "prompt").await?;
    let config = home.path().join("config.json");
    let auto = r#"{"auto_providers":["python"]}"#;
    let launch = || super::super::pty::launch_terminal(dir.path(), home.path(), &[]);
    let cancel = async |term: &mut super::super::pty::Terminal| -> Result<()> {
        term.until("Preparing code modes").await;
        let stream = control.accept().await?.0;
        term.type_keys("\x1b");
        reaped(stream).await
    };
    fs::write(&config, auto)?;
    let (_, mut term) = launch().await?;
    cancel(&mut term).await?;
    term.child.wait()?;
    fs::write(&config, r#"{"tool":"bash"}"#)?;
    let (_, mut term) = launch().await?;
    term.skip_project().await;
    fs::write(&config, auto)?;
    term.type_keys("/reset\r");
    cancel(&mut term).await?;
    term.until("Interrupted").await;
    term.type_keys("/code bash\r");
    term.until("Already using Bash").await;
    Ok(())
}

#[tokio::test]
async fn switch_cancels_stalled_handshake_before_discarding_current_mode() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let control = stall_worker(home.path(), "ready").await?;
    let (_, mut term) =
        super::super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "bash"]).await?;
    term.skip_project().await;
    term.type_keys("/code python\r");
    let stream = control.accept().await?.0;
    term.type_keys("\x03");
    reaped(stream).await?;
    term.until("Interrupted").await;
    term.type_keys("/code bash\r");
    term.until("Already using Bash").await;
    Ok(())
}

#[tokio::test]
async fn inspector_counts_successes_without_optional_depth() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let worker = include_str!("fixture/worker.py").replace("depth=depth, ", "");
    install(home.path(), &worker)?;
    let (server, mut term) =
        super::super::pty::launch_terminal(dir.path(), home.path(), &["--tool", "python"]).await?;
    term.skip_project().await;
    term.type_keys("evaluate\r");
    let (stream, _) = server.accept().await?;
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
fn directory_add_reads_the_manifest_without_running_the_worker() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path().join("different name");
    fs::create_dir(&dir)?;
    let executable = serde_json::to_string(&std::path::absolute(python_executable()?)?)?;
    fs::write(
        dir.join("plugin.toml"),
        format!("name='custom'\nprotocol=1\ncommand={executable}\nargs=['-c','exit(1)']\n"),
    )?;
    cli(home.path(), &["add", dir.to_str().context("plugin path")?])?;
    ensure!(home.path().join("code_modes/custom.toml").is_file());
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

// Exercise the actual platform-specific directory staged alongside the host.
// Only mise's tool lookup is simulated; the workers and registration are real.
fn install_shipped(home: &Path, id: &str, runtime: &Path, nbb: Option<&Path>) -> Result<()> {
    let bin = home.join("test bin");
    fs::create_dir(&bin)?;
    fake_mise(&bin)?;
    let mut install = Command::new(crate::host::executable());
    if let Some(nbb) = nbb {
        install.env("TEST_NBB", std::path::absolute(nbb)?);
    }
    // Keep normal platform utilities available to venv and pip. The actual
    // session below still has an empty PATH and no mise on it.
    let path = if id == "python" {
        std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))?
    } else {
        bin.clone().into_os_string()
    };
    let output = install
        .env("FREEHANDS_HOME", home)
        .env("PATH", path)
        .env("TEST_TOOL", std::path::absolute(runtime)?)
        .env("TEST_CALLS", home.join("calls"))
        .args(["code_mode", "install", id, "--yes"])
        .output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    if id == "python" {
        let stderr = String::from_utf8_lossy(&output.stderr);
        ensure!(
            stderr.contains("locked Python wheels") && stderr.contains("Checking worker"),
            "{stderr}"
        );
    }
    fs::remove_dir_all(bin)?;
    cli(home, &["check", id])?;
    Ok(())
}

#[test]
fn shipped_mise_providers_are_pending_without_setup() -> Result<()> {
    let home = tempfile::tempdir()?;
    let list = cli(home.path(), &["list"])?;
    for id in ["babashka", "nbb", "python"] {
        let expected = format!("{id} (pending: code_mode install {id})");
        ensure!(list.lines().any(|line| line == expected), "{list}");
        let error = cli(home.path(), &["install", id]).expect_err("approval required");
        ensure!(error.to_string().contains("--yes"), "{error}");
        ensure!(!home.path().join(format!("code_modes/{id}.toml")).exists());
    }
    Ok(())
}

#[test]
fn mise_shipped_manifests_and_locks_stay_in_sync() -> Result<()> {
    let bb_unix: toml::Table = toml::from_str(include_str!(
        "../../../code_modes/optional/babashka/plugin.toml"
    ))?;
    let bb_win: toml::Table = toml::from_str(include_str!(
        "../../../code_modes/optional/babashka/plugin.windows.toml"
    ))?;
    // Keep platform launcher manifests identical everywhere except command/args.
    for key in [
        "name",
        "label",
        "protocol",
        "description",
        "auto_description",
        "editor",
        "capabilities",
    ] {
        assert_eq!(bb_unix.get(key), bb_win.get(key), "babashka.{key} drifted");
    }
    assert_eq!(bb_win["command"].as_str(), Some("bb-launcher"));
    assert_eq!(
        bb_win["args"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v.as_str()),
        Some("{tool:bb}")
    );
    let nbb: toml::Table =
        toml::from_str(include_str!("../../../code_modes/optional/nbb/plugin.toml"))?;
    assert_eq!(nbb["command"].as_str(), Some("{tool:node}"));
    assert_eq!(
        nbb["args"]
            .as_array()
            .and_then(|a| a.get(1))
            .and_then(|v| v.as_str()),
        Some("{tool:nbb}")
    );
    for (id, config_src, lock_src, tool_key) in [
        (
            "babashka",
            include_str!("../../../code_modes/optional/babashka/mise.toml"),
            include_str!("../../../code_modes/optional/babashka/mise.lock"),
            "babashka",
        ),
        (
            "nbb",
            include_str!("../../../code_modes/optional/nbb/mise.toml"),
            include_str!("../../../code_modes/optional/nbb/mise.lock"),
            "node",
        ),
        (
            "python",
            include_str!("../../../code_modes/optional/python/mise.toml"),
            include_str!("../../../code_modes/optional/python/mise.lock"),
            "python",
        ),
    ] {
        let config: toml::Table = toml::from_str(config_src)?;
        let lock: toml::Table = toml::from_str(lock_src)?;
        let pins = config["tools"].as_table().context("mise.toml tools")?;
        let locked = lock["tools"].as_table().context("mise.lock tools")?;
        assert_eq!(pins.len(), locked.len(), "{id} tool count drifted");
        for (name, pin) in pins {
            let version = locked[name][0]["version"]
                .as_str()
                .context("locked version")?;
            assert_eq!(pin.as_str(), Some(version), "{id}: {name} pin drifted");
        }
        assert_eq!(lock["lockfile_version"].as_integer(), Some(5), "{id} lock");
        let entry = lock["tools"][tool_key]
            .as_array()
            .and_then(|a| a.first())
            .context("locked tool entry")?;
        for platform in [
            "platforms.linux-x64",
            "platforms.macos-arm64",
            "platforms.windows-x64",
        ] {
            let plat = entry
                .get(platform)
                .with_context(|| format!("{id} missing {platform}"))?;
            let checksum = plat["checksum"].as_str().unwrap_or_default();
            ensure!(
                checksum.starts_with("sha256:"),
                "{id} {platform}: {checksum}"
            );
            ensure!(
                plat["url"]
                    .as_str()
                    .is_some_and(|u| u.starts_with("https://"))
            );
        }
    }
    let nbb_lock: toml::Table =
        toml::from_str(include_str!("../../../code_modes/optional/nbb/mise.lock"))?;
    let nbb_entry = nbb_lock["tools"]["npm:nbb"]
        .as_array()
        .and_then(|a| a.first())
        .context("locked npm:nbb entry")?;
    let nbb_version = nbb_entry["version"].as_str().context("nbb version")?;
    let aube_path = nbb_entry["aube"]["path"].as_str().context("aube path")?;
    let staged_nbb = Path::new(crate::host::executable())
        .parent()
        .context("host dir")?
        .join("optional_code_modes/nbb");
    let aube = fs::read_to_string(staged_nbb.join(aube_path).join("aube-lock.yaml"))?;
    ensure!(
        aube.contains(&format!("nbb@{nbb_version}:")) && aube.contains("integrity: sha512-"),
        "aube lock mismatch for nbb@{nbb_version}"
    );
    Ok(())
}

fn bb_launcher() -> String {
    crate::host::resolve(env!("FREEHANDS_BB_LAUNCHER"))
}

// echo is a cmd built-in on Windows, not an executable on PATH.
#[cfg(windows)]
const BB_SHELL: &str = r#"(process/shell (System/getenv "ComSpec") "/d" "/c" "echo" "from-shell")"#;
#[cfg(unix)]
const BB_SHELL: &str = r#"(process/shell "/bin/echo" "from-shell")"#;

fn locked_runtime(rlocation: &str) -> Result<std::path::PathBuf> {
    let path = std::path::PathBuf::from(crate::host::resolve_rlocation(rlocation));
    ensure!(
        path.is_file(),
        "Missing locked test runtime: {}",
        path.display()
    );
    Ok(path)
}

// Install the staged Python provider against local, locked wheels. Only mise's
// interpreter lookup is faked; venv, pip, the extension and the host are real.
fn offline_python(home: &Path) -> Result<std::path::PathBuf> {
    let dir = home.join("code_modes/python");
    fs::create_dir_all(&dir)?;
    let shipped = Path::new(crate::host::executable())
        .parent()
        .context("host dir")?
        .join("optional_code_modes/python");
    for entry in fs::read_dir(shipped)? {
        let entry = entry?;
        if entry.path().is_file() {
            fs::copy(entry.path(), dir.join(entry.file_name()))?;
        }
    }
    for wheel in [
        env!("FREEHANDS_TEST_NUMPY"),
        env!("FREEHANDS_TEST_POLARS"),
        env!("FREEHANDS_TEST_POLARS_RUNTIME"),
    ] {
        let wheel = locked_runtime(wheel)?;
        fs::copy(&wheel, dir.join(wheel.file_name().context("wheel name")?))?;
    }
    let lock = dir.join("requirements.txt");
    let requirements = fs::read_to_string(&lock)?;
    fs::remove_file(&lock)?;
    fs::write(lock, format!("--no-index\n--find-links .\n{requirements}"))?;
    locked_runtime(env!("FREEHANDS_TEST_PYTHON"))
}

#[test]
fn python_notebook_failed_wheel_install_discards_private_runtime() -> Result<()> {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let python = offline_python(home)?;
    // Keep the test offline, but require a wheel which cannot exist.
    fs::write(
        home.join("code_modes/python/requirements.txt"),
        "--no-index\nfreehands-not-a-wheel==0.0.0\n",
    )?;
    let err = install_shipped(home, "python", &python, None)
        .expect_err("pip should reject the nonexistent offline wheel");
    ensure!(
        err.to_string().contains("Installing Python runtime wheels"),
        "{err}"
    );
    assert!(!home.join("code_modes/python.toml").exists());
    assert!(fs::read_dir(home.join("runtimes"))?.next().is_none());
    Ok(())
}

#[test]
fn python_notebook_removal_preserves_an_unmarked_venv() -> Result<()> {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let dir = home.join("runtimes/python-external");
    let python = if cfg!(windows) {
        dir.join("Scripts/python.exe")
    } else {
        dir.join("bin/python")
    };
    fs::create_dir_all(python.parent().expect("venv interpreter directory"))?;
    fs::write(&python, "leave intact")?;
    let root = home.join("code_modes");
    fs::create_dir(&root)?;
    let mut plugin: toml::Table = toml::from_str(include_str!("fixture/plugin.toml"))?;
    plugin.insert(
        "command".into(),
        toml::Value::String(python.display().to_string()),
    );
    fs::write(root.join("python.toml"), toml::to_string(&plugin)?)?;
    cli(home, &["remove", "python"])?;
    assert_eq!(fs::read_to_string(python)?, "leave intact");
    Ok(())
}

#[tokio::test]
async fn python_notebook_ui_approval_survives_verifier_exit() -> Result<()> {
    let home = tempfile::tempdir()?;
    let home = home.path();
    let workspace = tempfile::tempdir()?;
    let python = offline_python(home)?;
    let mut term = mise_terminal_with(workspace.path(), home, &["--tool", "bash"], &python).await?;
    let registration = home.join("code_modes/python.toml");
    term.type_keys("/code python\r");
    term.until("Install Python via mise?").await;
    assert!(!registration.exists() && !home.join("runtimes").exists());
    term.type_keys("y");
    term.until("Python ▾").await;
    term.type_keys("/code bash\r");
    term.until("Bash ▾").await;
    drop(term);
    // A fresh host must be able to find the venv, without mise or the verifier.
    let manifest: toml::Table = toml::from_str(&fs::read_to_string(&registration)?)?;
    assert!(!manifest.contains_key("python_requirements"));
    cli(home, &["check", "python"])?;
    cli(home, &["remove", "python"])?;
    assert!(fs::read_dir(home.join("runtimes"))?.next().is_none());
    Ok(())
}

#[tokio::test]
async fn python_notebook() -> Result<()> {
    let home = tempfile::tempdir()?;
    let python = offline_python(home.path())?;
    let dir = home.path().join("code_modes/python");
    install_shipped(home.path(), "python", &python, None)?;
    let runtimes = home.path().join("runtimes");
    let managed = fs::read_dir(&runtimes)?
        .next()
        .context("missing venv")??
        .path();
    ensure!(managed.join("pyvenv.cfg").is_file());
    let (_dir, home, mut child, mut ws) = start_exec("python", home, true, &[]).await?;
    for (i, (action, code, expected)) in [
        (
            "eval",
            "x = np.arange(6); df = pl.DataFrame({'n': x}); df.height",
            "6",
        ),
        (
            "eval",
            "job = spawn('rg', ['--version']); print(wait(job).output)",
            "ripgrep",
        ),
        ("inspect", "'df' in globals()", "False"),
        ("pop", "", "Popped"),
        ("eval", "df['n'].sum()", "15"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = call_mode(
            &mut ws,
            "python",
            &format!("py{i}"),
            json!({"action":action,"code":code}),
        )
        .await?;
        ensure!(
            !text.contains("Traceback (most recent call last)") && text.contains(expected),
            "{code}: {text}"
        );
    }
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    let unrelated = runtimes.join("python-manual");
    fs::create_dir(&unrelated)?;
    cli(home.path(), &["remove", "python"])?;
    ensure!(!managed.exists() && unrelated.exists() && dir.join("worker.py").exists());
    Ok(())
}

fn babashka() -> Result<std::path::PathBuf> {
    match std::env::var_os("BB") {
        Some(path) => Ok(std::path::PathBuf::from(path)),
        None => locked_runtime(env!("FREEHANDS_TEST_BB")),
    }
}

// Both examples use the host supervisor. Their sessions have an empty PATH
// so run, parallel and managed jobs must all use the bundled ripgrep.
async fn check_clojure_jobs(ws: &mut Socket, mode: &str) -> Result<()> {
    let bind = |name: &str, expr: &str| {
        if mode == "nbb" {
            format!("(def {name} (await {expr}))")
        } else {
            format!("(def {name} {expr})")
        }
    };
    let spawn = bind("build", r#"(spawn "rg" ["--version"] 30)"#);
    let start = format!("{spawn} (prn (number? build))");
    let poll = format!("{} (prn (boolean? ready))", bind("ready", "(poll build)"));
    let cancel = format!("{} (prn (nil? stopped))", bind("stopped", "(cancel build)"));
    for (i, (action, code, expected)) in [
        ("eval", r#"(:out (run "rg" "--version"))"#, "ripgrep"),
        ("eval", r#"(parallel [["rg" "--version"]])"#, "ripgrep"),
        ("inspect", spawn.as_str(), "spawn needs an unpeered eval"),
        ("eval", start.as_str(), "true"),
        ("eval", poll.as_str(), "true"),
        ("eval", "(wait-job build)", "ripgrep"),
        ("eval", "(poll build)", "Unknown or collected job"),
        ("eval", start.as_str(), "true"),
        ("eval", cancel.as_str(), "true"),
        ("eval", "(wait-job build)", "Unknown or collected job"),
        ("eval", "(poll \"invalid\")", "Expected a positive job ID"),
        ("eval", "(twice x)", "42"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = call_mode(
            ws,
            mode,
            &format!("job{i}"),
            json!({"action":action,"code":code}),
        )
        .await?;
        ensure!(text.contains(expected), "{mode} {action} {code}: {text}");
    }
    Ok(())
}

// Runs the Babashka provider end to end using the locked `bb` from mise.lock
// (or an explicit `BB` override). Unix uses /bin/sh and Windows uses bb-launcher.
#[tokio::test]
async fn babashka_example_worker() -> Result<()> {
    let bb = babashka()?;
    let home = tempfile::tempdir()?;
    install_shipped(home.path(), "babashka", &bb, None)?;
    let (_dir, _home, mut child, mut ws) = start_exec("babashka", home, true, &[]).await?;
    for (i, (action, code, expected)) in [
        (
            "eval",
            "(def x 21) (defn twice [n] (* 2 n))",
            "new notebook",
        ),
        ("eval", "(twice x)", "42"),
        ("eval", "(def x 99) (throw (ex-info \"boom\" {}))", "boom"),
        ("eval", "(println (twice x))", "42"),
        ("inspect", "(prn (resolve 'x))", "nil"),
        ("eval", BB_SHELL, "from-shell"),
        ("eval", "(def y 1) y", "1"),
        ("stack", "", "5 cells"),
        ("pop", "", "Restored 4 cells"),
        ("eval", "(prn (resolve 'y))", "nil"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = call_mode(
            &mut ws,
            "babashka",
            &format!("bb{i}"),
            json!({"action":action,"code":code}),
        )
        .await?;
        ensure!(text.contains(expected), "{action} {code}: {text}");
    }
    check_clojure_jobs(&mut ws, "babashka").await?;
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

// The host on macOS and Linux requires a notebook worker to have no child
// processes, so only Windows sessions use bb-launcher. Drive its bridge
// directly here so every platform with `bb` covers it.
#[test]
fn babashka_launcher_bridges_protocol_frames() -> Result<()> {
    use std::io::{Read, Write};
    let bb = babashka()?;
    let dir = tempfile::tempdir()?;
    let worker = dir.path().join("worker.clj");
    fs::write(
        &worker,
        include_str!("../../../code_modes/optional/babashka/worker.clj"),
    )?;
    let output = dir.path().join("cell output.txt");
    let mut child = Command::new(bb_launcher())
        .arg(bb)
        .arg(&worker)
        .env("PATH", dir.path())
        .env_remove("FREEHANDS_EXE")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let mut to = child.stdin.take().context("stdin")?;
    let mut from = child.stdout.take().context("stdout")?;
    let mut request = |body: Value| -> Result<Value> {
        let body = serde_json::to_vec(&body)?;
        to.write_all(&u32::try_from(body.len())?.to_be_bytes())?;
        to.write_all(&body)?;
        to.flush()?;
        let mut size = [0; 4];
        from.read_exact(&mut size)?;
        let mut reply = vec![0; u32::from_be_bytes(size) as usize];
        from.read_exact(&mut reply)?;
        Ok(serde_json::from_slice(&reply)?)
    };
    let ready = request(json!({"type":"initialize","protocol":1}))?;
    ensure!(ready["type"] == "ready", "{ready}");
    // Babashka is a child of the launcher, not the launcher itself.
    ensure!(ready["pid"] != child.id(), "{ready}");
    let large = "λ".repeat(300_000);
    for (code, status, expected) in [
        ("(def x 21) (* 2 x)", 0, "42"),
        // The cell cannot reach the protocol stream through stdout or stdin.
        ("(.println System/out \"raw\") (prn (read-line))", 0, "nil"),
        (BB_SHELL, 0, "from-shell"),
        (r#"(run "rg" "--version")"#, 1, "Missing FREEHANDS_EXE"),
        ("(throw (ex-info \"boom\" {}))", 1, "boom"),
        (
            "(println (apply str (repeat 300000 \"λ\")))",
            0,
            large.as_str(),
        ),
    ] {
        let reply = request(json!({
            "type":"execute","action":"eval","code":code,
            "output":output,"env":[],"description":""
        }))?;
        let text = fs::read_to_string(&output)?;
        ensure!(
            reply["type"] == "completed" && reply["status"] == status && text.contains(expected),
            "{code}: {reply} {}",
            text.chars().take(400).collect::<String>()
        );
    }
    let checked = request(json!({"type":"check","code":"(defn f ["}))?;
    ensure!(
        checked["errors"].as_array().is_some_and(|v| v.len() == 1),
        "{checked}"
    );
    // End-of-file from the host shuts Babashka and the launcher down.
    drop(request);
    drop(to);
    ensure!(child.wait()?.success());
    Ok(())
}

// Runs the nbb provider end to end using the locked Node.js and nbb from
// mise.lock (or explicit `NODE` / `NBB_NODE_MODULES` overrides).
#[tokio::test]
async fn nbb_example_worker() -> Result<()> {
    let node = match std::env::var_os("NODE") {
        Some(path) => std::path::PathBuf::from(path),
        None => locked_runtime(env!("FREEHANDS_TEST_NODE"))?,
    };
    let nbb_bin = match std::env::var_os("NBB_NODE_MODULES") {
        Some(dir) => {
            let modules = std::path::PathBuf::from(dir);
            ensure!(
                modules.join("nbb").is_dir(),
                "Missing nbb in {}",
                modules.display()
            );
            modules.join(".bin/nbb")
        }
        None => locked_runtime(env!("FREEHANDS_TEST_NBB_BIN"))?,
    };
    let home = tempfile::tempdir()?;
    install_shipped(home.path(), "nbb", &node, Some(&nbb_bin))?;
    let (_dir, _home, mut child, mut ws) = start_exec("nbb", home, true, &[]).await?;
    for (i, (action, code, expected)) in [
        (
            "eval",
            "(def x 21) (defn twice [n] (* 2 n))",
            "new notebook",
        ),
        ("eval", "(twice x)", "42"),
        ("eval", "(def x 99) (throw (ex-info \"boom\" {}))", "boom"),
        ("eval", "(println (twice x))", "42"),
        ("inspect", "(prn (resolve 'x))", "nil"),
        ("eval", "(js/Promise.resolve (+ x 1))", "22"),
        (
            "eval",
            "(:out (run js/process.execPath \"-e\" \"console.log(6*7)\"))",
            "42",
        ),
        ("eval", "(def y 1) y", "1"),
        ("stack", "", "6 cells"),
        ("pop", "", "Restored 5 cells"),
        ("eval", "(prn (resolve 'y))", "nil"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = call_mode(
            &mut ws,
            "nbb",
            &format!("nbb{i}"),
            json!({"action":action,"code":code}),
        )
        .await?;
        ensure!(text.contains(expected), "{action} {code}: {text}");
    }
    check_clojure_jobs(&mut ws, "nbb").await?;
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}
