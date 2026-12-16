//! Exercise the real TUI on its own PTY (ConPTY on Windows), never the test runner's console.
use super::*;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};
use tokio::{sync::mpsc, time::sleep};

struct Terminal {
    _pair: portable_pty::PtyPair,
    child: Box<dyn portable_pty::Child + Send + Sync>,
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
    async fn until(&mut self, marker: &str) {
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
    fn type_keys(&mut self, text: &str) {
        self.input
            .write_all(text.as_bytes())
            .expect("failed to write keys to PTY");
        self.input.flush().expect("failed to flush PTY input");
    }
}

// Run this test executable again *inside* Bash. CREATE_NO_WINDOW can give a
// program a private console, so check for the TUI's PID, not just a handle.
#[cfg(windows)]
fn probe_console(pid: u32) {
    let mut pids = [0; 128];
    // SAFETY: pids supplies the specified number of writable DWORDs.
    let n = unsafe {
        windows_sys::Win32::System::Console::GetConsoleProcessList(
            pids.as_mut_ptr(),
            pids.len() as u32,
        )
    };
    assert!(
        (n as usize) <= pids.len(),
        "unexpectedly large console group"
    );
    assert!(
        !pids[..n as usize].contains(&pid),
        "Bash shares the TUI console"
    );
    fs::write("isolated", "").expect("failed to write isolation marker");
}

async fn connect(server: &TcpListener) -> anyhow::Result<Socket> {
    timeout(Duration::from_secs(10), async {
        let (stream, _) = server.accept().await?;
        Ok(accept_async(stream).await?)
    })
    .await?
}

async fn wait_for_file(path: &Path) -> anyhow::Result<()> {
    timeout(Duration::from_secs(10), async {
        while !path.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

async fn run_tool(ws: &mut Socket, id: &str, command: &str) {
    let args =
        json!({"command": command, "description": "Check terminal isolation", "timeout_s": 20});
    let output = json!([{"type":"function_call", "name":"bash", "call_id":id, "arguments":args.to_string()}]);
    send(ws, done(id, output)).await;
}

#[tokio::test]
async fn typing_during_tools_preserves_the_draft() -> anyhow::Result<()> {
    #[cfg(windows)]
    if let Ok(pid) = std::env::var("FREEHAND_TEST_TUI_PID") {
        probe_console(pid.parse()?);
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    term.type_keys("run\r");
    let mut ws = connect(&server).await?;
    assert_eq!(recv(&mut ws).await["input"][1]["content"][0]["text"], "run");
    #[cfg(windows)]
    let probe = format!(
        r#"FREEHAND_TEST_TUI_PID={} "$FREEHAND_TEST_PROBE" --exact terminal::typing_during_tools_preserves_the_draft"#,
        term.child
            .process_id()
            .expect("TUI child should have a process ID")
    );
    #[cfg(unix)]
    let probe = "if ! { : </dev/tty; } 2>/dev/null; then : >isolated; fi";
    let command = format!(
        r#"{probe}
printf '\033[6n\033[?1003h'; printf '\033[?1006h' >&2
: >ready
while [[ ! -e release ]]; do sleep 0.05; done"#
    );
    run_tool(&mut ws, "run", &command).await;
    wait_for_file(&dir.path().join("ready")).await?;
    term.until("isolation").await;
    term.type_keys("literal [12;34R ");
    term.type_keys("\x1b[<64;5;6M\x1b[<65;5;6M\x1b[200~[200~\x1b[201~");
    // A frame may split the typed word over several redraws. Synchronize on
    // a single visible glyph that does not occur in the activity line.
    term.type_keys("draftZ");
    term.until("Z").await;
    // F3 during a running command must neither send the filter nor drop
    // the draft. SS3 R is the xterm F3 sequence.
    term.type_keys("\x1bOR");
    term.until("Search").await;
    term.type_keys("impossible");
    term.until("No match").await;
    term.type_keys("\x1b");
    term.until("draftZ").await;
    fs::write(dir.path().join("release"), "")?;
    let next = recv(&mut ws).await;
    let result = next["input"]
        .as_array()
        .expect("next input should be an array")
        .iter()
        .find(|v| v["type"] == "function_call_output")
        .expect("next input should include function_call_output");
    assert!(
        dir.path().join("isolated").exists(),
        "Tool attached to terminal: {result:?}"
    );
    assert!(
        result["output"]
            .as_str()
            .expect("tool output should be a string")
            .contains("\x1b[6n\x1b[?1003h\x1b[?1006h")
    );
    send(&mut ws, done("end", say("finished"))).await;
    term.until("finished").await;
    term.type_keys(" ok\r");
    let second = recv(&mut ws).await;
    let last = second["input"]
        .as_array()
        .expect("second input should be an array")
        .last()
        .expect("second input should not be empty");
    assert_eq!(last["content"][0]["text"], "literal [12;34R [200~draftZ ok");
    // Interrupt a second, running command, then submit the draft via a fresh
    // connection. No prior terminal report or stale input may appear in it.
    run_tool(&mut ws, "cancel", ": >sleeping; sleep 30").await;
    wait_for_file(&dir.path().join("sleeping")).await?;
    term.type_keys("retained\x03");
    term.until("Interrupted").await;
    term.type_keys(" text\r");
    let mut ws = connect(&server).await?;
    let resumed = recv(&mut ws).await;
    let last = resumed["input"]
        .as_array()
        .expect("resumed input should be an array")
        .last()
        .expect("resumed input should not be empty");
    assert_eq!(last["content"][0]["text"], "retained text");
    send(&mut ws, done("answer", say("complete"))).await;
    term.until("complete").await;
    term.type_keys("/copy\r");
    term.until("Enter copy").await;
    term.type_keys("\x1b");
    term.until("context").await;
    term.type_keys("/quit\r");
    #[cfg(unix)]
    term.until("\x1b[?2004l").await;
    timeout(Duration::from_secs(8), async {
        loop {
            if let Some(status) = term
                .child
                .try_wait()
                .expect("failed to poll TUI child status")
            {
                assert!(status.success(), "{status:?}");
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    Ok(())
}

async fn launch(dir: &Path, home: &Path) -> anyhow::Result<(TcpListener, Terminal)> {
    let (server, mut term) = start_terminal(dir, home, false).await?;
    term.until("Trust this folder").await;
    term.type_keys("n");
    term.until("Ask anything").await;
    Ok((server, term))
}

async fn start_terminal(
    dir: &Path,
    home: &Path,
    browse: bool,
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

#[tokio::test]
async fn checkpoint_gates_commands_and_undo_confirms_before_overwrite_and_put_back()
-> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let keep = dir.path().join("keep.txt");
    let added = dir.path().join("added.txt");
    fs::write(&keep, "original")?;
    let (server, mut term) = launch(dir.path(), home.path()).await?;
    // Hold the same private lock a second Freehand process would take.
    let root = dir.path().canonicalize()?;
    let root = root
        .to_str()
        .expect("canonical temp dir should be valid UTF-8")
        .trim_start_matches(r"\\?\");
    let key = format!("{:x}", Sha256::digest(root.as_bytes()));
    let store = home.path().join("snapshots").join(format!(
        "{}-{}",
        dir.path()
            .file_name()
            .expect("temp dir should have a file name")
            .to_str()
            .expect("temp dir file name should be valid UTF-8"),
        &key[..16]
    ));
    fs::create_dir_all(&store)?;
    let lock = fs::File::create(store.join("freehand.lock"))?;
    lock.lock()?;
    term.type_keys("edit files\r");
    let mut ws = connect(&server).await?;
    recv(&mut ws).await;
    run_tool(
        &mut ws,
        "edit",
        "printf changed >keep.txt; printf new >added.txt",
    )
    .await;
    sleep(Duration::from_millis(300)).await;
    assert!(!added.exists());
    drop(lock);
    recv(&mut ws).await;
    send(&mut ws, done("changed", say("Finished edits"))).await;
    term.until("Worked for").await;
    term.type_keys("/undo\r");
    term.until("Undo these changes?").await;
    term.type_keys("\r");
    term.until("Kept.").await;
    assert_eq!(fs::read_to_string(&keep)?, "changed");
    assert!(added.exists());
    fs::write(&keep, "mine")?;
    term.type_keys("/undo\r");
    term.until("Undo these changes?").await;
    term.type_keys("\x1b[B\r");
    term.until("Overwrite").await;
    term.type_keys("\r");
    term.until("Kept later edits.").await;
    assert_eq!(fs::read_to_string(&keep)?, "mine");
    assert!(added.exists());
    term.type_keys("/undo\r");
    term.until("Undo these changes?").await;
    term.type_keys("\x1b[B\r");
    term.until("Overwrite").await;
    term.type_keys("\x1b[B\r");
    term.until("Undone:").await;
    assert_eq!(fs::read_to_string(&keep)?, "original");
    assert!(!added.exists());
    term.type_keys("/undo\r");
    term.until("Put back your").await;
    term.type_keys("\x1b[B\r");
    timeout(Duration::from_secs(8), async {
        while fs::read_to_string(&keep).as_deref().ok() != Some("mine") {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(fs::read_to_string(&keep)?, "mine");
    assert!(!added.exists());
    term.type_keys("what now?\r");
    let request = recv(&mut ws).await;
    for text in [
        "the user undid the file changes",
        "put back their own changes to these files: keep.txt",
    ] {
        assert!(
            request["input"]
                .as_array()
                .expect("request input should be an array")
                .iter()
                .any(|i| {
                    i["role"] == "developer"
                        && i["content"][0]["text"]
                            .as_str()
                            .is_some_and(|s| s.contains(text))
                })
        );
    }
    send(&mut ws, done("end", say("Noted"))).await;
    term.until("Noted").await;
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn resume_browser_manages_other_folders_without_inheriting_trust() -> anyhow::Result<()> {
    // Use single words: Ratatui can emit cursor moves instead of spaces on a partial redraw.
    let here = tempfile::tempdir()?;
    let there = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let home = home.path();
    let mut ids = Vec::new();
    for (dir, title) in [
        (here.path(), "Initial session"),
        (there.path(), "Second workspace"),
    ] {
        // A parent of the OS temporary directory may itself be a checkout.
        fs::create_dir(dir.join(".git"))?;
        let mut s = Session::open(home, dir, Mode::Local, "model".into(), "low".into(), None)?;
        s.journal("user", title).await?;
        s.save().await?;
        ids.push(s.meta.id.clone());
    }
    let (_server, mut term) = start_terminal(here.path(), home, true).await?;
    term.until("Initial").await;
    term.type_keys("\r");
    term.until("Trust this folder").await;
    term.type_keys("y");
    term.until("Resumed").await;
    term.type_keys("/rename Orchid\r");
    term.until("Renamed:").await;
    assert_eq!(freehand::session::resolve(home, &ids[0])?.title, "Orchid");
    term.type_keys("/resume\r");
    term.until("back").await;
    term.type_keys("\x01"); // Ctrl+A
    term.until("Second").await;
    term.type_keys("\x12"); // Ctrl+R
    term.until("save").await;
    term.type_keys("Fresh title\r");
    term.until("Ctrl+D").await;
    assert_eq!(
        freehand::session::resolve(home, &ids[1])?.title,
        "Fresh title"
    );
    term.type_keys("\x04");
    term.until("session?").await;
    term.type_keys("\r"); // default No
    term.type_keys("fresh\r");
    term.until("Trust this folder").await;
    term.type_keys("n");
    term.until("folder:").await;
    assert_eq!(freehand::workspace::trust(home, there.path())?, Some(false));
    assert_eq!(freehand::workspace::trust(home, here.path())?, Some(true));
    term.type_keys("/export history.md\r");
    term.until("Saved").await;
    assert!(fs::read_to_string(there.path().join("history.md"))?.contains("Second workspace"));
    term.type_keys("/resume\r");
    term.until("back").await;
    term.type_keys("\x01");
    term.until("Orchid").await;
    term.type_keys("\x04");
    term.until("session?").await;
    term.type_keys("\t\r");
    term.until("Moved").await;
    assert!(
        home.join("trash")
            .join(&ids[0])
            .join("session.json")
            .is_file()
    );
    Ok(())
}
