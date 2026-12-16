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
        let mut screen = Vec::new();
        let found = timeout(Duration::from_secs(10), async {
            while let Some(bytes) = self.output.recv().await {
                let start = screen.len().saturating_sub(marker.len());
                screen.extend(bytes);
                if memchr::memmem::find(&screen[start..], marker.as_bytes()).is_some() {
                    return true;
                }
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
    peering: bool,
) -> anyhow::Result<(TcpListener, Terminal)> {
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let pair = native_pty_system().openpty(PtySize {
        rows: 30,
        cols: 100,
        ..Default::default()
    })?;
    let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_freehand"));
    cmd.args(["--auth", "api", "--memory", "self", "tui"]);
    if browse {
        cmd.arg("--resume");
    }
    cmd.cwd(dir);
    cmd.env("FREEHAND_PEERING", if peering { "1" } else { "0" });
    cmd.env("TERM", "xterm-256color");
    cmd.env("FREEHAND_HOME", home);
    cmd.env("OPENAI_API_KEY", "test-key");
    cmd.env(
        "OPENAI_BASE_URL",
        format!("http://{}/v1", server.local_addr()?),
    );
    cmd.env_remove("FREEHAND_BASH");
    #[cfg(windows)]
    cmd.env("FREEHAND_TEST_PROBE", std::env::current_exe()?);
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
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut term = Terminal {
        input: pair.master.take_writer()?,
        child: pair.slave.spawn_command(cmd)?,
        output,
        _pair: pair,
    };
    #[cfg(windows)]
    {
        // ConPTY asks the terminal emulator for its initial cursor position.
        term.until("\x1b[6n").await;
        term.type_keys("\x1b[1;1R");
    }
    Ok((server, term))
}
