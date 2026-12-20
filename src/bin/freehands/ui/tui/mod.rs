//! Own the real console only for the lifetime of a terminal session.
mod inspector;
use super::{chat, events::EventStream, host::Terminal};
use anyhow::Result;
use crossterm::event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste};
use freehands::{agent::Agent, auth::Settings};
pub(super) use inspector::{Exit, inspect};
use std::path::PathBuf;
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
            crossterm::style::Print("\x1b[23;0t")
        );
        #[cfg(not(windows))]
        let _ = crossterm::execute!(
            std::io::stdout(),
            crossterm::event::PopKeyboardEnhancementFlags
        );
        ratatui::restore();
    }
}

pub(super) async fn start(
    settings: Settings,
    cwd: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
) -> Result<()> {
    let term = Terminal::Console(ratatui::init());
    let guard = TerminalGuard;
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
    // Windows reports modifiers natively; its legacy console rejects
    // keyboard enhancement commands. ANSI terminals can opt in here.
    #[cfg(not(windows))]
    crossterm::execute!(
        std::io::stdout(),
        crossterm::event::PushKeyboardEnhancementFlags(
            crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        )
    )?;
    let agent = chat::drive(
        settings,
        cwd,
        options,
        model,
        effort,
        term,
        EventStream::new(crossterm::event::EventStream::new()),
    )
    .await?;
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
