mod mentions;
mod photos;
use super::{feed::Scroll, theme::Theme};
use clap::ValueEnum;
use crossterm::event::{Event, KeyCode as Key, KeyEventKind, KeyModifiers as Mod, MouseEventKind};
pub(super) use mentions::{FileIndex, Files};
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
    Copy,
    Thinking,
    Model,
    Effort,
    Mode,
    Theme,
    Settings,
    Trust,
    Undo,
    Skills,
    Mcp,
    Peers,
    Outbox,
    Code,
    Notebook,
    Edits,
    Trace,
    Audit,
    #[value(alias = "subprocesses")]
    Processes,
    Worktree,
    Resume,
    Fork,
    Rename,
    Export,
    Reset,
    Quit,
}
impl Slash {
    pub fn name(self) -> String {
        self.to_possible_value()
            .map_or_else(String::new, |v| v.get_name().into())
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Help => "Show commands and keys",
            Self::Usage => "Tokens, cache and cost",
            Self::Context => "Inspect model context",
            Self::Copy => "Copy a chat message",
            Self::Undo => "Restore last turn’s files",
            Self::Diff => "Changes · all, path, git",
            Self::Thinking => "Toggle reasoning",
            Self::Model => "Choose a model",
            Self::Effort => "Set reasoning effort",
            Self::Mode => "Memory · self or api",
            Self::Settings => "Edit global settings",
            Self::Theme => "Choose a color theme",
            Self::Trust => "Folder trust · on / off",
            Self::Skills => "Show skills and prompts",
            Self::Worktree => "Manage Git worktrees",
            Self::Outbox => "Outbox and activity",
            Self::Notebook => "Toggle inline cells",
            Self::Code => "Open Code · NAME switches",
            Self::Edits => "Inspect patches by turn",
            Self::Audit => "Outside file activity",
            Self::Trace => "Inspect session events",
            Self::Processes => "Inspect subprocesses",
            Self::Peers => "Peers · list, say, share",
            Self::Mcp => "List MCP servers",
            Self::Fork => "Fork this session",
            Self::Resume => "Browse saved sessions",
            Self::Rename => "Name this session",
            Self::Export => "Save HTML or Markdown",
            Self::Reset => "Start a fresh session",
            Self::Quit => "Exit Freehands",
        }
    }
}
use crate::preferences::EFFORTS;
pub enum Input {
    SaveContext(Option<u64>, Option<u64>),
    CloseContext,
    Undo(Box<freehands::session::undo::Restore>),
    Quit,
    Cancel,
    Submit(String),
    RunCell,
    Steer(String),
    // Already expanded when queued; do not interpret it as a command again.
    Promote(String),
    Scroll(Scroll),
    Recall,
    None,
}
#[derive(Default)]
pub struct Prompt {
    pub(super) photos: Vec<photos::Photo>,
    pub area: TextArea<'static>,
    pub help: bool,
    pub stopping: Option<String>,
    pub quit_until: Option<Instant>,
    pub commands: BTreeMap<String, String>,
    pub files: std::sync::Arc<Files>,
    pub(super) mentioning: bool,
    pub(super) layout: Option<(u16, usize)>,
    pub current_model: String,
    pub(super) model_picker_open: bool,
    pub models: Vec<String>,
    pub code_modes: Vec<freehands::shell::ToolMode>,
    pub pending_modes: Vec<freehands::shell::PendingProvider>,
    pub notebooks: Vec<freehands::shell::ToolMode>,
    pub menu: Vec<String>,
    pub index: usize,
}
impl Prompt {
    pub fn rows(&mut self, width: u16) -> usize {
        if let Some((w, rows)) = self.layout
            && w == width
        {
            return rows;
        }
        use ratatui::widgets::{Paragraph, Wrap};
        let mut text = self.area.lines().join("\n");
        text.push(' ');
        let rows = Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .line_count(width);
        self.layout = Some((width, rows));
        rows
    }
    pub fn quit_armed(&self) -> bool {
        self.quit_until
            .is_some_and(|deadline| Instant::now() < deadline)
    }
    // Idle screens have no refresh tick. Wake once to remove the hint.
    pub async fn expire_quit(&mut self) {
        if let Some(deadline) = self.quit_until {
            tokio::time::sleep_until(deadline).await;
            self.quit_until = None;
            self.stopping = None;
        } else {
            std::future::pending().await
        }
    }

    pub fn set(&mut self, text: &str) {
        self.layout = None;
        self.photos.clear();
        self.area = TextArea::default();
        self.area.set_wrap_mode(WrapMode::WordOrGlyph);
        self.area
            .set_placeholder_text("Ask anything · / commands · @ files");
        self.area.set_cursor_line_style(Style::default());
        self.area.insert_str(text);
        self.close()
    }
    pub(super) fn replace_files(&mut self, files: std::sync::Arc<Files>) {
        if std::sync::Arc::ptr_eq(&self.files, &files) {
            return;
        }
        self.files = files;
        if self.mentioning {
            let selected = self.menu.get(self.index).cloned();
            self.suggest();
            if let Some(selected) = selected
                && let Some(i) = self.menu.iter().position(|path| *path == selected)
            {
                self.index = i;
            }
        }
    }
    pub fn close(&mut self) {
        self.mentioning = false;
        self.menu.clear();
        self.model_picker_open = false;
        self.index = 0;
        self.help = false;
    }
    fn mention(&self) -> Option<&str> {
        let cur = self.area.cursor();
        let (row, col) = (cur.0, cur.1);
        let line = &self.area.lines()[row];
        let end = line.char_indices().nth(col).map_or(line.len(), |(i, _)| i);
        line[..end]
            .rsplit(char::is_whitespace)
            .next()?
            .strip_prefix('@')
    }
    pub(super) fn ghost(&self) -> Option<&str> {
        let choice = self.menu.get(self.index)?;
        if let Some(mention) = choice.strip_prefix('@') {
            mention.strip_prefix(self.mention()?)
        } else {
            choice.strip_prefix(self.area.lines().first()?.as_str())
        }
    }
    pub fn suggest(&mut self) {
        self.close();
        if let Some(q) = self.mention() {
            self.menu = self.files.top(q);
            self.mentioning = true;
        } else if let [text] = self.area.lines()
            && let Some(cmd) = text.strip_prefix('/')
        {
            let mut items = match cmd.split_once(' ') {
                None => Slash::value_variants()
                    .iter()
                    .map(|s| format!("/{}", s.name()))
                    .chain(
                        self.commands
                            .keys()
                            .filter(|name| Slash::from_str(name, false).is_err())
                            .map(|s| format!("/{s}")),
                    )
                    .collect::<Vec<_>>(),
                Some((name, _)) => {
                    let mut choices = Vec::new();
                    let mut add = |arg: &str| choices.push(format!("/{name} {arg}"));
                    match name {
                        "theme" => Theme::value_variants().iter().for_each(|t| add(t.name())),
                        "code" => {
                            // /code, Settings or another tab can publish a provider
                            // after this catalog snapshot. Keep installed IDs sorted.
                            let installed = &mut self.code_modes;
                            for p in self.pending_modes.extract_if(.., |p| p.mode.registered()) {
                                let i = installed.partition_point(|m| m.name() < p.mode.name());
                                installed.insert(i, p.mode);
                            }
                            for mode in installed {
                                add(mode.name());
                            }
                            add("auto");
                            for provider in &self.pending_modes {
                                add(provider.mode.name());
                            }
                            for m in &self.notebooks {
                                add(&format!("view {}", m.name()));
                            }
                        }
                        "mode" => ["self", "api"].into_iter().for_each(add),
                        "effort" => EFFORTS.into_iter().for_each(add),
                        "model" => {
                            self.model_picker_open = true;
                            // Discovery is optional and may still be in flight after a fork.
                            if !self.current_model.is_empty() {
                                add(&self.current_model);
                            }
                            for model in &self.models {
                                if *model != self.current_model {
                                    add(model);
                                }
                            }
                        }
                        "trust" => ["on", "off"].into_iter().for_each(add),
                        "diff" => ["all", "git"].into_iter().for_each(add),
                        _ => (),
                    }
                    choices
                }
            };
            items.retain(|s| s.starts_with(text));
            // /mode is a prefix of /model. Enter must submit the exact match.
            items.sort_by_key(|item| item != text);
            items.dedup();
            self.menu = items;
        }
    }
    pub fn pending_provider(&self, name: &str) -> Option<&freehands::shell::PendingProvider> {
        self.pending_modes
            .iter()
            .find(|p| p.mode.name() == name && !p.mode.registered())
    }
    pub fn describe(&self, item: &str) -> &'static str {
        let Some(name) = item.strip_prefix('/') else {
            return "";
        };
        if name.strip_prefix("model ") == Some(&self.current_model) {
            return "  Current model";
        }
        if name.starts_with("code view ") {
            return "View notebook · keep all auto tools and bindings";
        }
        if let Some(id) = name.strip_prefix("code ") {
            if self.pending_provider(id).is_some() {
                return "Install via mise and switch · resets live bindings";
            }
            return "Switch session · resets live bindings";
        }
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
                self.layout = None;
                self.area.insert_str(text);
                self.suggest();
                return Input::None;
            }
            _ => return Input::None,
        };
        self.layout = None;
        let empty = self.area.lines().len() == 1 && self.area.lines()[0].is_empty();
        let menu = !self.menu.is_empty();
        match k.code {
            Key::Char('q') if k.modifiers.contains(Mod::CONTROL) => return Input::Quit,
            Key::Char('c' | 'C') if k.modifiers.contains(Mod::CONTROL) => {
                if k.kind != KeyEventKind::Press {
                    return Input::None;
                }
                if self.quit_armed() && self.stopping.is_none() {
                    return Input::Quit;
                }
                self.close();
                self.stopping = None;
                self.quit_until = Some(Instant::now() + Duration::from_secs(3));
                return Input::Cancel;
            }
            Key::Char('?') if empty => self.help = !self.help,
            Key::Esc if self.area.is_selecting() => self.area.cancel_selection(),
            Key::Esc if menu || self.mentioning || self.model_picker_open || self.help => {
                self.close()
            }
            Key::Esc => return Input::Cancel,
            Key::PageUp => return Input::Scroll(Scroll::PageUp),
            Key::PageDown => return Input::Scroll(Scroll::PageDown),
            Key::Home if k.modifiers.contains(Mod::CONTROL) => return Input::Scroll(Scroll::First),
            Key::End if k.modifiers.contains(Mod::CONTROL) => return Input::Scroll(Scroll::Latest),
            Key::Up if empty && k.modifiers == Mod::ALT => return Input::Recall,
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
                    self.menu.swap_remove(self.index)
                } else {
                    self.area.lines().join("\n")
                };
                // The receiver clears an image draft only after accepting it.
                if self.photos.is_empty() {
                    self.set("");
                }
                return Input::Submit(if s.len() == s.trim().len() {
                    s
                } else {
                    s.trim().into()
                });
            }
            Key::Enter => (),
            _ => {
                if !k.modifiers.is_empty() || !self.photo_key(k.code) {
                    self.area.input(k);
                }
                self.suggest();
            }
        }
        Input::None
    }
}

#[cfg(test)]
mod tests;
