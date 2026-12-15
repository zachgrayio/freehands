use clap::ValueEnum;
use crossterm::event::{Event, KeyCode as Key, KeyEventKind, KeyModifiers as Mod};
use ratatui::prelude::*;
use ratatui_textarea::{TextArea, WrapMode};
use std::collections::BTreeMap;

#[derive(Clone, Copy, ValueEnum)]
pub enum Slash {
    Help,
    Mode,
    Model,
    Effort,
    Resume,
    Trust,
    Reset,
    Usage,
    Thinking,
    Context,
    Diff,
    Skills,
    Mcp,
    Quit,
}
impl Slash {
    pub fn names() -> Vec<String> {
        Self::value_variants()
            .iter()
            .map(|v| v.to_possible_value().unwrap().get_name().into())
            .collect()
    }
}
const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
pub enum Input {
    Quit,
    Cancel,
    Submit(String),
    Scroll(bool),
    Recall,
    None,
}
#[derive(Default)]
pub struct Prompt {
    pub area: TextArea<'static>,
    pub help: bool,
    pub commands: BTreeMap<String, String>,
    pub files: Vec<String>,
    pub models: Vec<String>,
    pub sessions: Vec<String>,
    pub menu: Vec<String>,
    pub index: usize,
}
impl Prompt {
    pub fn set(&mut self, text: &str) {
        self.area = TextArea::default();
        self.area.set_wrap_mode(WrapMode::Glyph);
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
                None => Slash::names()
                    .into_iter()
                    .chain(self.commands.keys().cloned())
                    .map(|s| format!("/{s}"))
                    .collect::<Vec<_>>(),
                Some((name, _)) => {
                    let opts = match name {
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
            items.dedup();
            self.menu = items;
        }
    }
    pub fn input(&mut self, e: Event) -> Input {
        let k = match e {
            Event::Key(k) if k.kind != KeyEventKind::Release => k,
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
            Key::Char('q' | 'c') if k.modifiers.contains(Mod::CONTROL) => return Input::Quit,
            Key::Char('?') if empty => self.help = !self.help,
            Key::Esc if menu || self.help => self.close(),
            Key::Esc => return Input::Cancel,
            Key::PageUp | Key::PageDown => return Input::Scroll(k.code == Key::PageUp),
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
    fn escape_closes_menu_before_interrupting() {
        let mut p = Prompt::default();
        p.set("/mod");
        p.suggest();
        assert!(!p.menu.is_empty());
        assert!(matches!(p.input(key(Key::Esc)), Input::None));
        assert!(matches!(p.input(key(Key::Esc)), Input::Cancel));
    }
}
