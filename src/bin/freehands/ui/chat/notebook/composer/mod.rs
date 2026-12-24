//! Direct entry is separate from the prompt: code never falls through to the model.
mod assistance;
mod picker;
use crate::ui::chat::Input;
use crate::ui::shared::editor::{self, Draft, Status};
pub(in crate::ui::chat) use assistance::ghost;
use crossterm::event::{
    Event, KeyCode as Key, KeyEventKind, KeyModifiers, MouseButton::Left, MouseEventKind as Mouse,
};
use freehands::shell::{NotebookView, ToolMode};
use ratatui::{
    layout::{Position, Rect},
    widgets::{Paragraph, Wrap},
};
use ratatui_textarea::{TextArea, WrapMode};
use std::collections::HashMap;

// A single snapshot for the active field, shared by layout, diagnostics and
// submission. A resize invalidates wrapping, not the parser result.
struct Source {
    code: String,
    layout: Option<(u16, usize)>,
    checked: bool,
}
impl Source {
    fn rows(&mut self, width: u16) -> usize {
        if let Some((w, rows)) = self.layout
            && w == width
        {
            return rows;
        }
        // Reserve a cell for the cursor at end of line, just like Ask.
        self.code.push(' ');
        let rows = Paragraph::new(self.code.as_str())
            .wrap(Wrap { trim: false })
            .line_count(width);
        self.code.pop();
        self.layout = Some((width, rows));
        rows
    }
}

#[derive(Default)]
pub(in crate::ui::chat) struct Composer {
    modes: Vec<NotebookView>,
    selected: Option<ToolMode>,
    drafts: HashMap<ToolMode, TextArea<'static>>,
    button: Rect,
    run: Rect,
    picker: picker::Picker,
    source: Option<Source>,
    analysis: Draft,
    submit_when_valid: bool,
}
impl Composer {
    pub(in crate::ui::chat) fn refresh(&mut self, views: &[NotebookView], auto: bool) {
        self.picker = Default::default();
        self.reset_check();
        self.modes = views
            .iter()
            .filter(|v| auto || v.mode().is_notebook())
            .cloned()
            .collect();
        self.drafts
            .retain(|mode, _| self.modes.iter().any(|v| v.mode() == *mode));
        if self.view().is_none() {
            self.ask();
        }
    }
    pub(super) fn ask(&mut self) {
        self.picker = Default::default();
        self.reset_check();
        self.selected = None;
    }
    pub(in crate::ui::chat) fn active(&self) -> bool {
        self.selected.is_some()
    }
    fn view(&self) -> Option<&NotebookView> {
        self.modes.iter().find(|v| Some(v.mode()) == self.selected)
    }
    pub(in crate::ui::chat) fn field(&mut self) -> Option<&mut TextArea<'static>> {
        let mode = self.selected?;
        Some(self.drafts.entry(mode).or_insert_with(|| {
            let mut field = TextArea::default();
            field.set_wrap_mode(WrapMode::WordOrGlyph);
            field.set_placeholder_text("Write a cell…");
            field
        }))
    }
    pub(in crate::ui::chat) fn label(&self) -> String {
        match self.selected {
            Some(mode) => format!("{} ▾", mode.label()),
            None if self.modes.is_empty() => "Ask".into(),
            None => "Ask ▾".into(),
        }
    }
    pub(super) fn submission(&self) -> Option<(NotebookView, String)> {
        let view = self.view()?;
        let code = &self.source.as_ref()?.code;
        (!code.trim().is_empty()).then(|| (view.clone(), code.clone()))
    }
    pub(super) fn clear_draft(&mut self, mode: ToolMode) {
        self.drafts.remove(&mode);
        self.reset_check();
    }
    fn reset_check(&mut self) {
        self.source = None;
        self.analysis = Draft::default();
        self.cancel_submit();
    }
    pub(in crate::ui::chat) fn cancel_submit(&mut self) {
        self.submit_when_valid = false;
    }
    // Enter can immediately follow a paste without an intervening frame.
    fn prepare(&mut self, check: bool) -> Option<&mut Source> {
        let mode = self.selected?;
        if self.source.is_none() {
            let code = self.field()?.lines().join("\n");
            self.source = Some(Source {
                code,
                layout: None,
                checked: false,
            });
        }
        let source = self.source.as_mut()?;
        if check && !source.checked {
            self.analysis.update(&source.code, mode);
            source.checked = true;
        }
        Some(source)
    }
    pub(in crate::ui::chat) fn rows(&mut self, width: u16, busy: bool) -> Option<usize> {
        Some(self.prepare(!busy)?.rows(width))
    }
    fn submit(&mut self, force: bool) -> Input {
        self.cancel_submit();
        if self
            .prepare(!force)
            .is_none_or(|s| s.code.trim().is_empty())
        {
            return Input::None;
        }
        if force {
            if self.analysis.status == Status::Checking {
                self.analysis = Draft::default();
                if let Some(source) = &mut self.source {
                    source.checked = false;
                }
            }
            return Input::RunCell;
        }
        match self.analysis.status {
            Status::Checking => {
                self.submit_when_valid = true;
                Input::None
            }
            Status::Invalid | Status::Unavailable => Input::None,
            Status::Valid | Status::Unchecked => Input::RunCell,
        }
    }
    pub(in crate::ui::chat) async fn checked(&mut self) -> Input {
        std::future::poll_fn(|cx| {
            if self.analysis.poll_ready(cx) {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
        if std::mem::take(&mut self.submit_when_valid) && self.analysis.status == Status::Valid {
            Input::RunCell
        } else {
            Input::None
        }
    }
    pub(in crate::ui::chat) fn input(&mut self, event: &Event, idle: bool) -> Option<Input> {
        match event {
            Event::Mouse(m)
                if idle
                    && self.active()
                    && m.kind == Mouse::Down(Left)
                    && self.run.contains(Position::new(m.column, m.row)) =>
            {
                return Some(self.submit(false));
            }
            Event::Mouse(m)
                if m.kind == Mouse::Down(Left)
                    && self.button.contains(Position::new(m.column, m.row)) =>
            {
                if idle {
                    self.open_picker();
                }
            }
            Event::Key(k)
                if k.kind == KeyEventKind::Press
                    && k.code == Key::Down
                    && k.modifiers == KeyModifiers::ALT =>
            {
                if idle {
                    self.open_picker();
                }
            }
            Event::Key(k) if k.kind != KeyEventKind::Release && self.active() => {
                let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                match k.code {
                    Key::Esc => self.ask(),
                    Key::Enter
                        if k.modifiers
                            .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                    {
                        self.field()?.insert_newline();
                        self.reset_check();
                    }
                    Key::Enter => {
                        if idle && k.kind == KeyEventKind::Press {
                            return Some(self.submit(ctrl));
                        }
                    }
                    Key::Tab => {
                        let view = self.view()?.clone();
                        if !editor::accept(self.field()?, &view.shared_snapshot(), view.mode()) {
                            self.field()?.insert_str("    ");
                        }
                        self.reset_check();
                    }
                    Key::Char('c' | 'C' | 'q') if ctrl => return None,
                    Key::PageUp | Key::PageDown | Key::F(_) => return None,
                    _ => {
                        if self.field()?.input(*k) {
                            self.reset_check();
                        }
                    }
                }
            }
            Event::Paste(text) if self.active() => {
                self.field()?.insert_str(text.as_str());
                self.reset_check();
            }
            _ => return None,
        }
        Some(Input::None)
    }
}

#[tokio::test]
async fn busy_frames_only_measure_and_never_restart_analysis() {
    let mode = "javascript".parse().expect("provider");
    let mut composer = Composer::default();
    composer.refresh(&[NotebookView::empty(mode)], true);
    composer.selected = Some(mode);
    composer.input(&Event::Paste("12345678".into()), true);
    assert_eq!(composer.rows(24, false), Some(1));
    assert_eq!(composer.analysis.status, Status::Checking);
    assert!(matches!(composer.submit(true), Input::RunCell));
    assert_eq!(composer.submission().expect("source").1, "12345678");
    for _ in 0..3 {
        assert_eq!(composer.rows(4, true), Some(2));
        assert_eq!(composer.analysis.status, Status::Unchecked);
    }
    // If the run fails, the retained source can be checked again on idle.
    assert_eq!(composer.rows(24, false), Some(1));
    assert_eq!(composer.analysis.status, Status::Checking);
    composer.clear_draft(mode);
    assert!(composer.source.is_none());
    assert_eq!(composer.analysis.status, Status::Unchecked);
    assert!(composer.submission().is_none());
}
