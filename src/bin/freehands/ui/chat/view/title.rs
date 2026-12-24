//! Console tab titles reuse tool descriptions, never prompts or raw commands.
use super::{Duration, Ui};
use crossterm::terminal::SetTitle;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) fn gnu_screen() -> bool {
    static SCREEN: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var_os("STY").is_some()
            || (std::env::var_os("TMUX").is_none()
                && std::env::var("TERM").is_ok_and(|term| term.starts_with("screen")))
    });
    *SCREEN
}

impl Ui {
    pub(super) fn update_title(
        &mut self,
        output: &mut impl std::io::Write,
        elapsed: Option<Duration>,
    ) {
        // GNU Screen can reduce Unicode OSC payloads to their low bytes,
        // including control bytes. Keep its title strictly printable ASCII.
        let title = self.tab_title(elapsed, gnu_screen());
        if title != self.last_title {
            // Ratatui flushes the backend immediately after this. A terminal that
            // cannot set its title should still be able to display the chat.
            let _ = crossterm::queue!(output, SetTitle(&title));
            self.last_title = title;
        }
    }

    fn tab_title(&self, elapsed: Option<Duration>, ascii: bool) -> String {
        let mut title = match elapsed {
            Some(elapsed) => format!(
                "{} {}",
                if ascii {
                    let tick = elapsed.as_millis() / super::super::SPINNER_TICK.as_millis();
                    ["-", "\\", "|", "/"][tick as usize % 4]
                } else {
                    super::super::spinner(elapsed)
                },
                short(self.feed.tab_activity(), 36)
            ),
            None => self
                .feed
                .last_tool_description
                .as_deref()
                .map(|s| short(s, 36))
                .unwrap_or_default(),
        };
        let folder = short(&self.folder, 36);
        if !folder.is_empty() {
            if !title.is_empty() {
                title.push_str(" | ");
            }
            title.push_str(&folder);
        }
        if title.is_empty() {
            title.push_str("Freehands");
        }
        if ascii {
            title = title
                .chars()
                .map(|c| if c.is_ascii() { c } else { '?' })
                .collect();
        }
        title
    }
}

// OSC payloads must not contain escape sequences, terminators or bidi overrides.
pub(super) fn short(text: &str, limit: usize) -> String {
    let mut text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.retain(|c| !c.is_control() && !matches!(c, '|' | '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}'));
    let text = text.trim();
    if text.width() <= limit {
        return text.into();
    }
    let mut width = 0;
    let head: String = text
        .graphemes(true)
        .take_while(|g| {
            width += g.width();
            width < limit
        })
        .collect();
    let head = head
        .rsplit_once(' ')
        .map(|(s, _)| s)
        .filter(|s| s.width() >= limit / 2)
        .unwrap_or(&head);
    format!("{}…", head.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use freehands::shell::ToolMode;

    #[test]
    fn animated_title_tracks_parallel_tools_and_returns_to_idle() {
        let mut ui = Ui::default();
        ui.show_workspace(std::path::Path::new("workspace/repo"));
        let busy = Some(Duration::ZERO);
        assert_eq!(ui.tab_title(None, false), "repo");
        ui.feed.phase = "private reasoning".into();
        assert_eq!(ui.tab_title(busy, false), "⠋ Thinking | repo");
        for (id, title) in [("a", "Run tests"), ("b", "Check files")] {
            ui.feed.start_tool(
                id.into(),
                title,
                "echo secret",
                "bash".parse::<ToolMode>().expect("provider ID"),
                None,
            );
        }
        assert_eq!(ui.tab_title(busy, false), "⠋ Check files | repo");
        ui.feed.finish_tool("b", "done", "");
        assert_eq!(
            ui.tab_title(Some(Duration::from_millis(80)), false),
            "⠙ Run tests | repo"
        );
        assert_eq!(ui.tab_title(busy, true), "- Run tests | repo");
        ui.feed.end_tools();
        ui.feed.tool("echo secret", "echo secret");
        assert_eq!(ui.tab_title(busy, false), "⠋ Running command | repo");
        assert_eq!(ui.tab_title(None, false), "repo");
    }

    #[test]
    fn quick_command_survives_follow_up_and_idle_without_an_intermediate_paint() {
        let mut ui = Ui::default();
        ui.show_workspace(std::path::Path::new("workspace/freehands"));
        ui.feed.tool("List directory", "ls");
        ui.feed
            .tool_result("List directory · exit 0 · 0.0s", "files");
        ui.feed.phase = "Thinking".into();
        assert_eq!(
            ui.tab_title(Some(Duration::ZERO), false),
            "⠋ List directory | freehands"
        );
        assert_eq!(ui.tab_title(None, false), "List directory | freehands");
        ui.feed.user("next request");
        assert_eq!(ui.tab_title(None, false), "freehands");
    }

    #[test]
    fn title_segments_are_short_and_cannot_emit_terminal_commands() {
        assert_eq!(
            short("Run\n tests\x07\x1b\u{009c}\u{202e}", 36),
            "Run tests"
        );
        assert_eq!(short("Read project documentation", 16), "Read project…");
        assert_eq!(short("猫猫猫猫", 5), "猫猫…");
    }
}
