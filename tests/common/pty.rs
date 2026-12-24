//! Real terminal fixture shared by the standalone TUI and ACP interop tests.
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    io::{Read, Write},
    path::Path,
};
use tokio::{
    net::TcpListener,
    sync::mpsc,
    time::{Duration, timeout},
};

pub(crate) struct Terminal {
    _pair: portable_pty::PtyPair,
    pub(crate) child: Box<dyn portable_pty::Child + Send + Sync>,
    input: Box<dyn Write + Send>,
    output: mpsc::UnboundedReceiver<Vec<u8>>,
    display: vt100::Parser,
}
impl Drop for Terminal {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
impl Terminal {
    pub(crate) async fn until(&mut self, marker: &str) {
        // Ratatui diffs may leave unchanged cells between cursor jumps. Match
        // newly visible text as well as exact bytes (including ConPTY probes).
        let mut visible = self.display.screen().contents().contains(marker);
        let mut screen = Vec::new();
        // ConPTY can deliver a paste as individual keys, each with a redraw.
        // Allow a busy Windows runner more time while output is arriving, but
        // keep the idle limit and bound waits even if a spinner keeps drawing.
        let idle = Duration::from_secs(10);
        let limit = if cfg!(windows) { idle * 3 } else { idle };
        let found = timeout(limit, async {
            while let Ok(Some(bytes)) = timeout(idle, self.output.recv()).await {
                let start = screen.len().saturating_sub(marker.len());
                self.display.process(&bytes);
                screen.extend(bytes);
                let now = self.display.screen().contents().contains(marker);
                if (now && !visible)
                    || memchr::memmem::find(&screen[start..], marker.as_bytes()).is_some()
                {
                    return true;
                }
                visible = now;
            }
            false
        })
        .await;
        assert!(
            matches!(found, Ok(true)),
            "waiting for {marker:?}, terminal tail: {:?}",
            String::from_utf8_lossy(&screen[screen.len().saturating_sub(512)..])
        );
    }
    #[cfg(windows)]
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) async fn exit_output(mut self) -> anyhow::Result<String> {
        timeout(Duration::from_secs(10), async move {
            let status = loop {
                if let Some(status) = self.child.try_wait()? {
                    break status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            // Close the pseudoconsole before waiting for EOF. The reader
            // thread continues draining bytes after the TUI restores stdout.
            let mut output = std::mem::replace(&mut self.output, mpsc::unbounded_channel().1);
            drop(self);
            let mut tail = Vec::new();
            while let Some(bytes) = output.recv().await {
                tail.extend(bytes);
            }
            let tail = String::from_utf8_lossy(&tail).into_owned();
            anyhow::ensure!(status.success(), "{status:?}: {tail}");
            Ok(tail)
        })
        .await?
    }
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) fn click_label(&mut self, label: &str) {
        // Mouse events address physical rows, even when ConPTY joins wrapped lines.
        let screen = self.display.screen();
        let (row, col) = screen
            .rows(0, screen.size().1)
            .enumerate()
            .find_map(|(i, line)| {
                line.split_once(label)
                    .map(|(before, _)| (i + 1, before.chars().count() + 1))
            })
            .unwrap_or_else(|| panic!("missing {label:?} in {}", screen.contents()));
        self.type_keys(&format!("\x1b[<0;{col};{row}M\x1b[<0;{col};{row}m"));
    }
    pub(crate) fn type_keys(&mut self, text: &str) {
        self.input
            .write_all(text.as_bytes())
            .expect("failed to write keys to PTY");
        self.input.flush().expect("failed to flush PTY input");
    }
}

pub(crate) async fn start_terminal(
    dir: &Path,
    home: &Path,
    browse: bool,
) -> anyhow::Result<(TcpListener, Terminal)> {
    let mut args = vec!["--tool", "bash"];
    if browse {
        args.push("--resume");
    }
    launch_terminal(dir, home, &args).await
}

pub(crate) async fn launch_terminal(
    dir: &Path,
    home: &Path,
    args: &[&str],
) -> anyhow::Result<(TcpListener, Terminal)> {
    launch_terminal_env(dir, home, args, &[]).await
}

pub(crate) async fn launch_terminal_env(
    dir: &Path,
    home: &Path,
    args: &[&str],
    env: &[(&str, &std::ffi::OsStr)],
) -> anyhow::Result<(TcpListener, Terminal)> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let size = PtySize {
        rows: 30,
        cols: 100,
        ..Default::default()
    };
    let pair = native_pty_system().openpty(size)?;
    let mut cmd = CommandBuilder::new(crate::host::executable());
    cmd.args(["--auth", "api", "--memory", "self"]);
    if args.first() != Some(&"fork") {
        cmd.arg("tui");
    }
    cmd.args(args);
    cmd.cwd(dir);
    for &(key, value) in env {
        cmd.env(key, value);
    }
    cmd.env_remove("FREEHANDS_PEERING");
    cmd.env_remove("FREEHANDS_TOOL");
    cmd.env_remove("FREEHANDS_AUTO_PROVIDERS");
    cmd.env_remove("FREEHANDS_SELF_CONTINUATION");
    cmd.env("TERM", "xterm-256color");
    // The test terminal doesn't negotiate graphics. Avoid a startup probe
    // racing the first prompt for console input on a busy host.
    cmd.env("FREEHANDS_IMAGES", "blocks");
    cmd.env("FREEHANDS_HOME", home);
    cmd.env("OPENAI_API_KEY", "test-key");
    cmd.env(
        "OPENAI_BASE_URL",
        format!("http://{}/v1", server.local_addr()?),
    );
    cmd.env_remove("FREEHANDS_BASH");
    #[cfg(windows)]
    cmd.env("FREEHANDS_TEST_PROBE", std::env::current_exe()?);
    let mut reader = pair.master.try_clone_reader()?;
    let (tx, output) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut term = Terminal {
        input: pair.master.take_writer()?,
        child: pair.slave.spawn_command(cmd)?,
        output,
        display: vt100::Parser::new(size.rows, size.cols, 0),
        _pair: pair,
    };
    #[cfg(unix)]
    {
        // Simulate a legacy terminal: answer the device attributes request
        // without claiming support for extended keyboard events.
        term.until("\x1b[?u\x1b[c").await;
        term.type_keys("\x1b[?1;2c");
    }
    #[cfg(windows)]
    {
        // ConPTY asks the terminal emulator for its initial cursor position.
        term.until("\x1b[6n").await;
        term.type_keys("\x1b[1;1R");
    }
    Ok((server, term))
}
