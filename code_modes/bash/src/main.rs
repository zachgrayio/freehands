//! One fresh shell per command. Keep protocol pipes private to the worker.
mod launcher;
use anyhow::{Context, Result, bail, ensure};
use freehands_code_mode::{self as wire, Action, Capabilities, Host, Worker};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn command(path: impl AsRef<std::ffi::OsStr>) -> Command {
    Command::new(path)
}
fn is_wsl_stub(path: &Path) -> bool {
    let path = path
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace(char::from(92), "/");
    path.ends_with("/system32/bash.exe") || path.ends_with("/windowsapps/bash.exe")
}
fn bash() -> Result<PathBuf> {
    #[cfg(windows)]
    if let Ok(git) = which::which("git")
        && let Some(root) = git.parent().and_then(Path::parent)
    {
        let p = root.join("bin/bash.exe");
        if p.is_file() {
            return Ok(p);
        }
    }
    let path = which::which("bash").context("Install bash or Git Bash")?;
    ensure!(
        !cfg!(windows) || !is_wsl_stub(&path),
        "Set FREEHANDS_BASH to the Git Bash executable"
    );
    Ok(path)
}

fn shell() -> Result<Command> {
    let exe = match std::env::var_os("FREEHANDS_BASH").filter(|p| !p.is_empty()) {
        Some(path) => launcher::Bash::literal(path.into()),
        None => launcher::Bash::discover()?,
    };
    Ok(exe.command())
}

fn check(code: &str) -> Result<Vec<wire::Diagnostic>> {
    // Parse stdin only. Never start a login shell, load startup code or pass
    // an unsent draft in command-line arguments visible to other processes.
    let mut parser = shell()?
        .args(["--noprofile", "--norc", "-n", "-s"])
        .env_remove("BASH_ENV")
        .env_remove("ENV")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = parser.stdin.take().context("Missing parser stdin")?;
    let mut stderr = parser.stderr.take().context("Missing parser stderr")?;
    // Bash can emit a large diagnostic before consuming all of stdin. Drain
    // both pipes concurrently, retaining only a bounded diagnostic prefix.
    let mut prefix = Vec::new();
    let (status, write) = std::thread::scope(|scope| -> Result<_> {
        let writer = scope.spawn(move || stdin.write_all(code.as_bytes()));
        let read = stderr
            .by_ref()
            .take(8192)
            .read_to_end(&mut prefix)
            .and_then(|_| io::copy(&mut stderr, &mut io::sink()));
        drop(stderr);
        let status = parser.wait()?;
        let write = writer
            .join()
            .map_err(|_| anyhow::anyhow!("Bash input writer panicked"))?;
        read?;
        Ok((status, write))
    })?;
    // An early parse error can close the read end before the writer is done.
    if status.success() {
        write?;
        return Ok(vec![]);
    }
    let message = String::from_utf8_lossy(&prefix);
    let message = message
        .lines()
        .next()
        .filter(|line| !line.is_empty())
        .unwrap_or("Bash syntax error");
    Ok(vec![wire::Diagnostic {
        start: code.len(),
        end: code.len(),
        message: message.chars().take(1024).collect(),
    }])
}

fn execute(
    code: &str,
    file: &File,
    env: Vec<(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)>,
) -> Result<i32> {
    // On Linux this worker is a subreaper. Collect completed background
    // children between calls; the supervisor drains live jobs on shutdown.
    #[cfg(target_os = "linux")]
    // SAFETY: no foreground command is in flight and no status is read.
    while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
    let mut cmd = shell()?;
    for (key, value) in env {
        cmd.env(key.as_ref(), value.as_ref());
    }
    let init = include_str!("../../protocol/rg.bash");
    // Keep a fresh shell per cell. Respect the host's explicit opt-out from
    // profile discovery here too: -lc otherwise sources it again on every call.
    let login =
        !cfg!(windows) && std::env::var_os("FREEHANDS_NOTEBOOK_LOGIN").is_none_or(|v| v != "0");
    let status = wire::worker::launch(
        cmd.arg(if login { "-lc" } else { "-c" })
            .arg(format!("{init}{code}"))
            .stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file.try_clone()?),
    )?
    .wait()?;
    Ok(status.code().unwrap_or(-1))
}
fn main() -> Result<()> {
    let mut buf = Vec::new();
    let mut ready = false;
    let mut checking = false;
    while wire::receive(io::stdin().lock(), &mut buf)? {
        let reply = match serde_json::from_slice(&buf)? {
            Host::Prompt {
                protocol: wire::VERSION,
            } if !ready => Worker::Prompt {
                protocol: wire::VERSION,
                name: "bash".into(),
                instructions: include_str!("../prompt.txt").trim().into(),
                jobs: String::new(),
            },
            Host::Initialize {
                protocol: wire::VERSION,
                check_only,
            } if !ready => {
                checking = check_only;
                ready = true;
                Worker::Ready {
                    pid: None,
                    protocol: wire::VERSION,
                    name: "bash".into(),
                    capabilities: Capabilities {
                        inspect: true,
                        diagnostics: true,
                        ..Default::default()
                    },
                }
            }
            Host::Check { code } if checking => Worker::Diagnostics {
                errors: check(&code)?,
            },
            Host::Execute {
                action: Action::Eval | Action::Inspect,
                code,
                output,
                env,
                ..
            } if ready && !checking => {
                let mut file = File::create(output.as_ref())?;
                let status = match execute(&code, &file, env) {
                    Ok(code) => code,
                    Err(e) => {
                        writeln!(file, "{e:#}")?;
                        127
                    }
                };
                Worker::Completed {
                    writes: Default::default(),
                    launches: wire::worker::take_launches(),
                    table: None,
                    status,
                    depth: 0,
                    bindings: vec![],
                }
            }
            _ => bail!("Unexpected host message"),
        };
        wire::send(io::stdout().lock(), &reply)?;
    }
    Ok(())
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
#[cfg(all(windows, test))]
#[test]
fn git_bash_launcher_parity() -> Result<()> {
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
    let probe = |mut cmd: Command| -> Result<Vec<u8>> {
        let out = cmd
            .arg("-c")
            .arg(r#"printf '%s\n' "$0" "$BASH" "$MSYSTEM" "$EXEPATH" "$PLINK_PROTOCOL" "$HOME" "$PATH" "$TERM"; type -P git sed find grep"#)
            .env_remove("BASH_ENV")
.output()?;
        ensure!(out.status.success());
        Ok(out.stdout)
    };
    ensure!(
        probe(command(wrapper))? == probe(direct.command())?,
        "Bash environment differs from launcher"
    );
    Ok(())
}

#[test]
fn draft_check_drains_large_early_errors_and_closes_stdin() -> Result<()> {
    let large = "x".repeat(128 * 1024);
    let errors = check(&format!("echo {large} )\n{large}\n"))?;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].message.contains("syntax error"));
    assert!(errors[0].message.chars().count() <= 1024);
    assert!(check(&format!("echo {large}\n")).is_ok_and(|errors| errors.is_empty()));
    Ok(())
}
