//! Program status reports (OSC 7501) let a terminal or multiplexer show which
//! sessions are working, finished or waiting. Terminals ignore unknown OSCs.
//! Like tab titles, reports reuse tool descriptions, never prompts or commands.
//! <https://www.superlogical.com/rex/docs/build/program-status>
use super::{Ui, title::short};
use base64::{Engine, engine::general_purpose::STANDARD};
use crossterm::style::Print;
use std::io::Write;

/// How the last turn ended, until the next one starts.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::ui::chat) enum Outcome {
    /// Nothing to look at: a new session, or the user interrupted the turn.
    #[default]
    Idle,
    Done,
    Error,
}

fn report(state: &str, message: &str) -> String {
    let mut report = format!("\x1b]7501;state={state}:app=freehands");
    let message = short(message, 80);
    if !message.is_empty() {
        report.push_str(":msg=");
        STANDARD.encode_string(message, &mut report);
    }
    report.push_str("\x1b\\");
    report
}

// GNU Screen and the Linux console can print OSC payloads they don't recognize.
fn supported() -> bool {
    static SUPPORTED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        !super::title::gnu_screen()
            && !std::env::var("TERM").is_ok_and(|term| matches!(term.as_str(), "linux" | "dumb"))
    });
    *SUPPORTED
}

/// Remove this program's status when the terminal session ends.
pub(in crate::ui) fn clear() -> &'static str {
    if supported() {
        "\x1b]7501;state=clear\x1b\\"
    } else {
        ""
    }
}

/// Report that the folder trust question is waiting for an answer.
pub(in crate::ui::chat) fn trust(output: &mut impl Write) {
    if supported() {
        let _ = crossterm::queue!(
            output,
            Print(report("blocked:kind=permission", "Trust this folder?"))
        );
    }
}

impl Ui {
    pub(super) fn update_status(&mut self, output: &mut impl Write, busy: bool) {
        let status = self.program_status(busy);
        if status != self.last_status && supported() {
            // As with the title, a failed report must not stop the chat.
            let _ = crossterm::queue!(output, Print(&status));
            self.last_status = status;
        }
    }

    fn program_status(&mut self, busy: bool) -> String {
        if busy {
            // The user has moved on from the previous result.
            self.outcome = Outcome::Idle;
            return report("working", self.feed.tab_activity());
        }
        match self.outcome {
            Outcome::Idle => report("idle", ""),
            Outcome::Done => report("done", "Turn finished"),
            Outcome::Error => report("error", "Turn failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freehands::shell::ToolMode;

    fn message(report: &str) -> String {
        let encoded = report
            .split_once(":msg=")
            .and_then(|(_, rest)| rest.strip_suffix("\x1b\\"))
            .expect("message");
        String::from_utf8(STANDARD.decode(encoded).expect("base64")).expect("UTF-8")
    }

    #[test]
    fn status_follows_a_turn_and_never_contains_the_command() {
        let mut ui = Ui::default();
        assert_eq!(
            ui.program_status(false),
            "\x1b]7501;state=idle:app=freehands\x1b\\"
        );
        ui.feed.start_tool(
            "a".into(),
            "Run tests",
            "echo secret",
            "bash".parse::<ToolMode>().expect("provider ID"),
            None,
        );
        let working = ui.program_status(true);
        assert!(working.starts_with("\x1b]7501;state=working:app=freehands:msg="));
        assert_eq!(message(&working), "Run tests");
        ui.feed.end_tools();
        ui.outcome = Outcome::Done;
        assert!(ui.program_status(false).contains("state=done:"));
        // A later interrupted turn or slow command must not report done again.
        ui.program_status(true);
        assert!(ui.program_status(false).contains("state=idle:"));
        ui.outcome = Outcome::Error;
        assert!(ui.program_status(false).contains("state=error:"));
    }

    #[test]
    fn messages_drop_control_characters_and_stay_short() {
        assert_eq!(
            message(&report("working", "Run\n tests\x07\x1b\u{009c}\u{202e}")),
            "Run tests"
        );
        assert!(message(&report("working", &"word ".repeat(100))).len() < 90);
        assert!(!report("working", "\x1b\x07").contains("msg="));
    }
}
