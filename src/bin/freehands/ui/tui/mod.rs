//! Own the real console only for the lifetime of a terminal session.
mod inspector;
use super::{chat, events::EventStream, host::Terminal};
use anyhow::Result;
use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste};
use freehands::{agent::Agent, auth::Settings};
pub(super) use inspector::{Exit, inspect};
use std::{fs::File, io, path::PathBuf};

pub(super) type ConsoleTerminal =
    ratatui::Terminal<ratatui::backend::CrosstermBackend<io::BufWriter<Console>>>;

#[cfg(unix)]
pub(super) type Console = File;
#[cfg(unix)]
fn console() -> io::Result<Console> {
    use std::os::fd::AsFd;
    Ok(io::stdout().as_fd().try_clone_to_owned()?.into())
}

#[cfg(windows)]
pub(super) struct Console(File);
#[cfg(windows)]
fn console() -> io::Result<Console> {
    use std::os::windows::io::AsHandle;
    Ok(Console(
        io::stdout().as_handle().try_clone_to_owned()?.into(),
    ))
}

// Like Rust's stdout, write Unicode independently of the console code page.
#[cfg(windows)]
impl io::Write for Console {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::WriteConsoleW;
        let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
        write_wide(text, |wide| {
            let mut written = 0;
            // SAFETY: the buffer contains exactly wide.len() UTF-16 units.
            if unsafe {
                WriteConsoleW(
                    self.0.as_raw_handle(),
                    wide.as_ptr(),
                    wide.len() as u32,
                    &mut written,
                    std::ptr::null(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(written as usize)
        })?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// A graphics sequence can be much larger than the console transfer buffer.
// Bound each call to 32 KiB of UTF-16 without splitting a scalar between chunks.
#[cfg(windows)]
fn write_wide(mut text: &str, mut send: impl FnMut(&[u16]) -> io::Result<usize>) -> io::Result<()> {
    let mut wide = Vec::with_capacity(text.len().min(16_384));
    while !text.is_empty() {
        let (chunk, rest) = text.split_at(text.floor_char_boundary(16_384));
        wide.clear();
        wide.extend(chunk.encode_utf16());
        let mut pending = wide.as_slice();
        while !pending.is_empty() {
            let n = send(pending)?;
            if n == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            pending = &pending[n..];
        }
        text = rest;
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn large_graphics_writes_resume_after_short_transfers() {
    let text = format!("{}\u{10eeee}{}", "x".repeat(16_383), "y".repeat(200_000));
    let mut output = Vec::new();
    write_wide(&text, |chunk| {
        assert!(chunk.len() <= 16_384);
        assert!(String::from_utf16(chunk).is_ok());
        let n = chunk.len().min(4096);
        output.extend_from_slice(&chunk[..n]);
        Ok(n)
    })
    .expect("write console");
    assert_eq!(String::from_utf16(&output).expect("UTF-16"), text);
    assert_eq!(
        write_wide("x", |_| Ok(0)).expect_err("stalled").kind(),
        io::ErrorKind::WriteZero
    );
}

// Keep reporting modes scoped to this frontend, including error returns and
// cancellation. Ratatui's restore only covers raw mode and the alternate screen.
struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = crossterm::execute!(
            std::io::stdout(),
            DisableMouseCapture,
            DisableBracketedPaste,
            // Clear a stale spinner even on terminals without a title stack.
            crossterm::terminal::SetTitle(""),
            crossterm::style::Print("\x1b[23;0t"),
            crossterm::style::Print(chat::clear_status())
        );
        #[cfg(not(windows))]
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::event::PopKeyboardEnhancementFlags
        );
        ratatui::restore();
    }
}

// Probe once, before stdout capture or the crossterm event reader starts.
// Never let the library change a multiplexer's passthrough settings.
fn image_picker() -> Option<ratatui_image::picker::Picker> {
    use ratatui_image::picker::{Picker, cap_parser::QueryStdioOptions};
    use std::{env, io::IsTerminal};
    let mode = env::var("FREEHANDS_IMAGES").unwrap_or_default();
    if mode == "off"
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
        || env::var_os("TMUX").is_some()
        || env::var_os("STY").is_some()
        || env::var("TERM").is_ok_and(|t| {
            t.starts_with("tmux")
                || t.starts_with("screen")
                || matches!(t.as_str(), "dumb" | "linux")
        })
        || env::var("TERM_PROGRAM").is_ok_and(|t| t == "tmux")
    {
        return None;
    }
    // Late query replies on a slow SSH link can arrive as prompt input.
    let remote = env::var_os("SSH_CONNECTION").is_some() || env::var_os("SSH_TTY").is_some();
    if mode == "blocks" || (remote && mode != "probe") {
        return Some(Picker::halfblocks());
    }
    let picker = Picker::from_query_stdio_with_options(QueryStdioOptions {
        timeout_ms: if remote { 2_000 } else { 200 },
        ..Default::default()
    })
    .ok()
    .filter(|p| {
        let cell = p.font_size();
        (1..=64).contains(&cell.width) && (1..=128).contains(&cell.height)
    });
    Some(picker.unwrap_or_else(Picker::halfblocks))
}

pub(super) async fn start(
    settings: Settings,
    cwd: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
) -> Result<()> {
    let output = console()?;
    crossterm::terminal::enable_raw_mode()?;
    let guard = TerminalGuard;
    crossterm::execute!(io::stdout(), crossterm::terminal::EnterAlternateScreen)?;
    let term = Terminal::Console(
        ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(io::BufWriter::new(
            output,
        )))?,
        super::host::ConsoleImages {
            picker: image_picker(),
            ..Default::default()
        },
    );
    #[cfg(windows)]
    let mouse = crossterm::event::EnableMouseCapture;
    // On ANSI terminals, request wheel/button/drag events with SGR coordinates.
    // EnableMouseCapture would also report every pointer movement (1003).
    #[cfg(not(windows))]
    let mouse = crossterm::style::Print("\x1b[?1002h\x1b[?1006h");
    // Save the icon and window titles where supported, without querying stdin.
    crossterm::execute!(
        std::io::stdout(),
        crossterm::style::Print("\x1b[22;0t"),
        EnableBracketedPaste,
        mouse
    )?;
    // Query before stdout capture and before starting the event reader. A
    // terminal can still send modified Enter without advertising support,
    // so this only selects a hint and never disables a shortcut.
    let modified_enter =
        cfg!(windows) || crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false);
    // Windows reports modifiers natively; its legacy console rejects
    // keyboard enhancement commands. ANSI terminals can opt in here.
    #[cfg(not(windows))]
    crossterm::execute!(
        std::io::stdout(),
        crossterm::event::PushKeyboardEnhancementFlags(
            crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        )
    )?;
    // Declare after TerminalGuard so errors restore stdout before teardown.
    let capture = super::capture::start()?;
    let mut keys = EventStream::new(crossterm::event::EventStream::new());
    keys.modified_enter = modified_enter;
    let agent = chat::drive(settings, cwd, options, model, effort, term, keys).await?;
    drop(capture);
    drop(guard);
    if let Some(hint) = agent.as_ref().and_then(resume_hint) {
        eprintln!("{hint}");
    }
    Ok(())
}

fn resume_hint(agent: &Agent) -> Option<String> {
    use freehands::session::resolve;
    let home = &agent.settings.home;
    let id = &agent.session.meta.id;
    // Use the same prefix lookup as --resume, falling back on ambiguity.
    let short = id.get(..8)?;
    let (saved, key) = match resolve(home, short) {
        Ok(m) if m.id == *id => (m, short),
        _ => (resolve(home, id).ok()?, id.as_str()),
    };
    if saved.calls == 0 && saved.title.is_empty() {
        return None;
    }
    let mut hint = format!("Session saved · freehands --resume {key}");
    if std::env::current_dir().is_ok_and(|cwd| cwd == saved.cwd) {
        hint.push_str(" (or freehands -c for the latest here)");
    }
    Some(hint)
}
