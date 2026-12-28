//! Real terminal fixture shared by the standalone TUI and ACP interop tests.
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
};
use tokio::{net::TcpListener, sync::mpsc};

#[cfg(unix)]
const PROBE: &str = "\x1b[?u\x1b[c";
#[cfg(windows)]
const PROBE: &str = "\x1b[6n";

// The terminal can write its first frame before we answer the probe. Keep
// it for the next until(), even if the PTY returns both in one read.
fn read_probe(reader: &mut impl BufRead) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let marker = PROBE.as_bytes();
    while !bytes.ends_with(marker) {
        match reader.read_until(marker[marker.len() - 1], &mut bytes) {
            Ok(0) => break,
            Ok(_) => (),
            // PTY EOF can be EIO on Linux. Preserve any diagnostics the
            // child printed before it exited without sending the probe.
            Err(_) if !bytes.is_empty() => break,
            Err(err) => return Err(err),
        }
    }
    Ok(bytes)
}

#[test]
fn first_frame_survives_a_coalesced_or_split_probe() -> std::io::Result<()> {
    let wire = format!("setup{PROBE}Trust this folder?");
    for capacity in [1, PROBE.len(), wire.len()] {
        let mut reader = BufReader::with_capacity(capacity, wire.as_bytes());
        assert_eq!(read_probe(&mut reader)?, format!("setup{PROBE}").as_bytes());
        let mut frame = String::new();
        reader.read_to_string(&mut frame)?;
        assert_eq!(frame, "Trust this folder?");
    }
    Ok(())
}

pub(crate) struct Terminal {
    _master: Box<dyn portable_pty::MasterPty + Send>,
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
    // The composer placeholder is also drawn on loading frames, while the
    // TUI still discards input. Only the opened session has a trust banner.
    pub(crate) async fn skip_project(&mut self) {
        self.until("Trust this folder").await;
        self.type_keys("n");
        self.until("Untrusted folder").await;
    }
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) async fn until_gone(&mut self, marker: &str) {
        while self.display.screen().contents().contains(marker) {
            let bytes = self
                .output
                .recv()
                .await
                .expect("terminal closed before redraw");
            self.display.process(&bytes);
        }
    }
    // OSC 2 can repeat the activity in the tab title while a fullscreen
    // inspector still owns the keyboard. Wait for the actual chat frame.
    #[allow(dead_code)] // Shared with ACP.
    pub(crate) async fn until_visible(&mut self, marker: &str) {
        while !self.display.screen().contents().contains(marker) {
            let bytes = self
                .output
                .recv()
                .await
                .expect("terminal closed before redraw");
            self.display.process(&bytes);
        }
    }
    // A bare Escape is also the legacy Alt prefix. Observe the selection
    // repaint before sending another key, even when no glyph has changed.
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) async fn toggle_selection(&mut self, keys: &str, marker: &str) {
        let background = |screen: &vt100::Screen| {
            let (rows, cols) = screen.size();
            let width = u16::try_from(marker.len()).expect("ASCII fixture");
            for y in 0..rows {
                for x in 0..=cols - width {
                    let cell = screen.cell(y, x)?;
                    if marker.starts_with(cell.contents())
                        && screen.contents_between(y, x, y, x + width) == marker
                    {
                        return Some(cell.bgcolor());
                    }
                }
            }
            None
        };
        let before = background(self.display.screen()).expect("draft not displayed");
        self.type_keys(keys);
        while let Some(bytes) = self.output.recv().await {
            self.display.process(&bytes);
            if background(self.display.screen()).is_some_and(|after| after != before) {
                return;
            }
        }
        panic!("terminal closed before {marker:?} selection changed");
    }
    pub(crate) async fn until(&mut self, marker: &str) {
        // Ratatui diffs may leave unchanged cells between cursor jumps. Match
        // newly visible text as well as exact bytes (including ConPTY probes).
        let mut visible = self.display.screen().contents().contains(marker);
        let mut screen = Vec::new();
        while let Some(bytes) = self.output.recv().await {
            self.display.process(&bytes);
            screen.extend(bytes);
            let now = self.display.screen().contents().contains(marker);
            if (now && !visible) || memchr::memmem::find(&screen, marker.as_bytes()).is_some() {
                return;
            }
            visible = now;
            // Keep a diagnostic tail and enough bytes to match split markers.
            let keep = marker.len().max(512);
            screen.drain(..screen.len().saturating_sub(keep));
        }
        panic!(
            "terminal closed waiting for {marker:?}, tail: {:?}",
            String::from_utf8_lossy(&screen)
        );
    }
    #[cfg(windows)]
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) async fn exit_output(mut self) -> anyhow::Result<String> {
        let status = self.child.wait()?;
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
    }
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) fn label_position(&self, label: &str) -> (usize, usize) {
        // Mouse events address physical rows, even when ConPTY joins wrapped lines.
        let screen = self.display.screen();
        screen
            .rows(0, screen.size().1)
            .enumerate()
            .find_map(|(i, line)| {
                line.split_once(label)
                    .map(|(before, _)| (i + 1, before.chars().count() + 1))
            })
            .unwrap_or_else(|| panic!("missing {label:?} in {}", screen.contents()))
    }
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) fn click_label(&mut self, label: &str) {
        let (row, col) = self.label_position(label);
        self.type_keys(&format!("\x1b[<0;{col};{row}M\x1b[<0;{col};{row}m"));
    }
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) fn cancel_drag(&mut self, label: &str) {
        // Key input between drag and release cancels selection without touching
        // the machine clipboard. The last key acknowledges release in the UI.
        let (row, col) = self.label_position(label);
        let end = col + 2;
        self.type_keys(&format!(
            "\x1b[<0;{col};{row}M\x1b[<32;{end};{row}Mq7x\x1b[<0;{end};{row}mz"
        ));
    }
    #[allow(dead_code)] // The ACP fixture shares this module.
    pub(crate) fn screen(&self) -> String {
        self.display.screen().contents()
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
    cmd.env("FREEHANDS_TEST_PROBE", std::env::current_exe()?);
    let mut reader = BufReader::new(pair.master.try_clone_reader()?);
    let (tx, output) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        if let Ok(bytes) = read_probe(&mut reader) {
            let _ = tx.send(bytes);
        }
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
        _master: pair.master,
    };
    // Otherwise a failed CLI launch leaves our own slave open, so the
    // reader cannot report EOF while we are waiting for the first probe.
    drop(pair.slave);
    #[cfg(unix)]
    {
        // Simulate a legacy terminal: answer the device attributes request
        // without claiming support for extended keyboard events.
        term.until(PROBE).await;
        term.type_keys("\x1b[?1;2c");
    }
    #[cfg(windows)]
    {
        // ConPTY asks the terminal emulator for its initial cursor position.
        term.until(PROBE).await;
        term.type_keys("\x1b[1;1R");
    }
    Ok((server, term))
}
