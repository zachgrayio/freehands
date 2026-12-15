use super::{feed::Scroll, theme::Theme};
use clap::ValueEnum;
use crossterm::event::{Event, KeyCode as Key, KeyEventKind, KeyModifiers as Mod, MouseEventKind};
use ratatui::prelude::*;
use ratatui_textarea::{TextArea, WrapMode};
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;

#[derive(Clone, Copy, ValueEnum)]
pub enum Slash {
    Help,
    Usage,
    Context,
    Diff,
    Thinking,
    Model,
    Effort,
    Mode,
    Theme,
    Trust,
    Skills,
    Mcp,
    Resume,
    Reset,
    Quit,
}
impl Slash {
    pub fn name(self) -> String {
        self.to_possible_value().unwrap().get_name().into()
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Help => "Show commands and keys",
            Self::Usage => "Tokens, cache and cost",
            Self::Context => "Find the transcript",
            Self::Diff => "Changes · last, all, git",
            Self::Thinking => "Toggle reasoning",
            Self::Model => "Choose a model",
            Self::Effort => "Set reasoning effort",
            Self::Mode => "Memory · self or api",
            Self::Theme => "Choose a color theme",
            Self::Trust => "Folder trust · on / off",
            Self::Skills => "Show skills and prompts",
            Self::Mcp => "List MCP servers",
            Self::Resume => "Open a saved session",
            Self::Reset => "Start a fresh session",
            Self::Quit => "Exit Freehand",
        }
    }
}
const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
pub enum Input {
    Quit,
    Cancel,
    Submit(String),
    Scroll(Scroll),
    Recall,
    None,
}
#[derive(Default)]
pub struct Prompt {
    pub area: TextArea<'static>,
    pub help: bool,
    pub quit_until: Option<Instant>,
    pub commands: BTreeMap<String, String>,
    pub files: Vec<String>,
    pub models: Vec<String>,
    pub sessions: Vec<String>,
    pub menu: Vec<String>,
    pub index: usize,
}
impl Prompt {
    pub fn quit_armed(&self) -> bool {
        self.quit_until
            .is_some_and(|deadline| Instant::now() < deadline)
    }
    // Idle screens have no refresh tick. Wake once to remove the hint.
    pub async fn expire_quit(&mut self) {
        if let Some(deadline) = self.quit_until {
            tokio::time::sleep_until(deadline).await;
            self.quit_until = None;
        } else {
            std::future::pending().await
        }
    }

    pub fn set(&mut self, text: &str) {
        self.area = TextArea::default();
        self.area.set_wrap_mode(WrapMode::WordOrGlyph);
        self.area
            .set_placeholder_text("Ask anything · / commands · @ files");
        self.area.set_cursor_line_style(Style::default());
        self.area.insert_str(text);
        self.close()
    }
    pub fn close(&mut self) {
        self.menu.clear();
        self.index = 0;
        self.help = false;
    }
    fn mention(&self) -> Option<String> {
        let cur = self.area.cursor();
        let left: String = self.area.lines()[cur.0].chars().take(cur.1).collect();
        let word = left.rsplit(char::is_whitespace).next()?;
        Some(word.strip_prefix('@')?.into())
    }
    pub fn suggest(&mut self) {
        self.close();
        let text = self.area.lines().join("\n");
        if let Some(q) = self.mention() {
            let q = q.to_lowercase();
            let mut found: Vec<_> = self
                .files
                .iter()
                .filter_map(|path| {
                    let p = path.to_lowercase();
                    let name = p.rsplit('/').next()?;
                    let score = if name == q {
                        0
                    } else if name.starts_with(&q) {
                        1
                    } else if name.contains(&q) {
                        2
                    } else if p.contains(&q) {
                        3
                    } else {
                        return None;
                    };
                    Some((score, path))
                })
                .collect();
            found.sort();
            self.menu = found
                .into_iter()
                .take(20)
                .map(|(_, p)| format!("@{p}"))
                .collect();
        } else if let Some(cmd) = text.strip_prefix('/') {
            let mut items = match cmd.split_once(' ') {
                None => Slash::value_variants()
                    .iter()
                    .map(|s| s.name())
                    .chain(
                        self.commands
                            .keys()
                            .filter(|name| Slash::from_str(name, false).is_err())
                            .cloned(),
                    )
                    .map(|s| format!("/{s}"))
                    .collect::<Vec<_>>(),
                Some((name, _)) => {
                    let opts = match name {
                        "theme" => Theme::value_variants()
                            .iter()
                            .map(|t| t.name().to_string())
                            .collect(),
                        "mode" => vec!["self".into(), "api".into()],
                        "effort" => EFFORTS.map(String::from).to_vec(),
                        "model" => self.models.clone(),
                        "resume" => self.sessions.clone(),
                        "trust" => vec!["on".into(), "off".into()],
                        "diff" => vec!["all".into(), "git".into()],
                        _ => vec![],
                    };
                    opts.into_iter()
                        .map(|arg| format!("/{name} {arg}"))
                        .collect()
                }
            };
            items.retain(|s| s.starts_with(&text));
            // /mode is a prefix of /model. Enter must submit the exact match.
            items.sort_by_key(|item| item != &text);
            items.dedup();
            self.menu = items;
        }
    }
    pub fn describe(&self, item: &str) -> &'static str {
        let Some(name) = item.strip_prefix('/') else {
            return "";
        };
        if let Some(theme) = name.strip_prefix("theme ")
            && let Ok(theme) = Theme::from_str(theme, false)
        {
            return theme.description();
        }
        if let Ok(cmd) = Slash::from_str(name, false) {
            return cmd.description();
        }
        if self.commands.contains_key(name) {
            return "Skill or custom prompt";
        }
        match name {
            "mode self" => "Editable local transcript",
            "mode api" => "Server-managed history · API key",
            "diff all" => "All changes since the first prompt",
            "diff git" => "Working tree against HEAD",
            _ => "",
        }
    }
    pub fn input(&mut self, e: Event) -> Input {
        let k = match e {
            Event::Key(k) if k.kind != KeyEventKind::Release => k,
            Event::Mouse(mouse) => {
                return match mouse.kind {
                    MouseEventKind::ScrollUp => Input::Scroll(Scroll::Lines(-3)),
                    MouseEventKind::ScrollDown => Input::Scroll(Scroll::Lines(3)),
                    _ => Input::None,
                };
            }
            Event::Paste(text) => {
                self.area.insert_str(text);
                self.suggest();
                return Input::None;
            }
            _ => return Input::None,
        };
        let empty = self.area.lines().len() == 1 && self.area.lines()[0].is_empty();
        let menu = !self.menu.is_empty();
        match k.code {
            Key::Char('q') if k.modifiers.contains(Mod::CONTROL) => return Input::Quit,
            Key::Char('c' | 'C') if k.modifiers.contains(Mod::CONTROL) => {
                if k.kind != KeyEventKind::Press {
                    return Input::None;
                }
                if self.quit_armed() {
                    return Input::Quit;
                }
                self.close();
                self.quit_until = Some(Instant::now() + Duration::from_secs(3));
                return Input::Cancel;
            }
            Key::Char('?') if empty => self.help = !self.help,
            Key::Esc if menu || self.help => self.close(),
            Key::Esc => return Input::Cancel,
            Key::PageUp => return Input::Scroll(Scroll::PageUp),
            Key::PageDown => return Input::Scroll(Scroll::PageDown),
            Key::Home if k.modifiers.contains(Mod::CONTROL) => return Input::Scroll(Scroll::First),
            Key::End if k.modifiers.contains(Mod::CONTROL) => return Input::Scroll(Scroll::Latest),
            Key::Up if empty => return Input::Recall,
            Key::Down | Key::Up if menu => {
                let n = self.menu.len();
                self.index = (self.index + if k.code == Key::Up { n - 1 } else { 1 }) % n
            }
            Key::Enter if k.modifiers.intersects(Mod::ALT | Mod::SHIFT) => {
                self.area.insert_newline();
                self.close()
            }
            Key::Tab | Key::Enter if menu && self.menu[self.index].starts_with('@') => {
                if let Some(q) = self.mention() {
                    for _ in 0..=q.chars().count() {
                        self.area.delete_char();
                    }
                    self.area.insert_str(format!("{} ", self.menu[self.index]));
                }
                self.close();
            }
            Key::Tab if menu => {
                let next = format!("{} ", self.menu[self.index]);
                self.set(&next);
                self.suggest()
            }
            Key::Enter if !empty => {
                let s = if menu {
                    self.menu[self.index].clone()
                } else {
                    self.area.lines().join("\n")
                };
                self.set("");
                return Input::Submit(s.trim().into());
            }
            Key::Enter => (),
            _ => {
                self.area.input(k);
                self.suggest();
            }
        }
        Input::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(code: Key) -> Event {
        Event::Key(crossterm::event::KeyEvent::new(code, Mod::NONE))
    }
    #[test]
    fn interrupt_then_quit_survives_turn_cleanup() {
        let mut p = Prompt::default();
        p.set("/he");
        p.suggest();
        let ctrl = |kind| {
            Event::Key(crossterm::event::KeyEvent::new_with_kind(
                Key::Char('c'),
                Mod::CONTROL,
                kind,
            ))
        };
        assert!(matches!(p.input(ctrl(KeyEventKind::Press)), Input::Cancel));
        assert!(p.menu.is_empty() && p.quit_armed());
        assert_eq!(p.area.lines(), &["/he"]);
        p.set("restored draft");
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            assert!(matches!(p.input(ctrl(kind)), Input::None));
        }
        assert!(matches!(p.input(ctrl(KeyEventKind::Press)), Input::Quit));
    }
    #[tokio::test]
    async fn expired_interrupt_rearms_instead_of_quitting() {
        let mut p = Prompt::default();
        let ctrl = |c| Event::Key(crossterm::event::KeyEvent::new(Key::Char(c), Mod::CONTROL));
        p.quit_until = Some(Instant::now());
        assert!(matches!(p.input(ctrl('c')), Input::Cancel));
        p.quit_until = Some(Instant::now());
        p.expire_quit().await;
        assert!(p.quit_until.is_none());
        assert!(matches!(p.input(ctrl('q')), Input::Quit));
    }
    #[test]
    fn inline_mention_preserves_suffix_and_unicode() {
        let mut p = Prompt {
            files: vec!["src/main.rs".into()],
            ..Default::default()
        };
        p.set("λ @ma end");
        for _ in 0..4 {
            p.input(key(Key::Left));
        }
        assert_eq!(p.menu, ["@src/main.rs"]);
        p.input(key(Key::Tab));
        assert_eq!(p.area.lines(), ["λ @src/main.rs  end"]);
    }
    #[test]
    fn exact_name_wins_over_longer_prefix() {
        let mut p = Prompt::default();
        p.set("/mode");
        p.suggest();
        assert!(matches!(p.input(key(Key::Enter)),Input::Submit(s) if s=="/mode"));
    }
    #[test]
    fn escape_closes_menu_before_interrupting() {
        let mut p = Prompt::default();
        p.set("/mod");
        p.suggest();
        assert!(!p.menu.is_empty());
        assert!(matches!(p.input(key(Key::Esc)), Input::None));
        assert!(matches!(p.input(key(Key::Esc)), Input::Cancel));
    }
}
