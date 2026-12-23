//! Read-only bindings across all enabled provider snapshots.
use super::{Hit, NotebookView, Palette, ToolMode};
use crate::ui::shared::{bindings, clean};
use crossterm::event::{Event, KeyCode as Key, KeyEventKind, KeyModifiers};
use freehands::shell::NotebookState;
use ratatui::prelude::*;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
};

// Keep one prepared block per open provider. A weak key guards against
// address reuse without retaining cells or their temporary table files.
#[derive(Default)]
struct Block {
    snapshot: Weak<NotebookState>,
    query: String,
    palette: Option<Palette>,
    rows: Vec<Line<'static>>,
}
impl Block {
    fn update(&mut self, state: &Arc<NotebookState>, query: &str, p: Palette) {
        if self.snapshot.as_ptr() == Arc::as_ptr(state)
            && self.query == query
            && self.palette == Some(p)
        {
            return;
        }
        self.snapshot = Arc::downgrade(state);
        self.query.clear();
        self.query.push_str(query);
        self.palette = Some(p);
        self.rows = bindings::rows(state, query, p);
        for line in &mut self.rows {
            line.spans.insert(0, Span::raw("  "));
        }
    }
}

#[derive(Default)]
pub(super) struct Environment {
    filter: String,
    folded: HashSet<ToolMode>,
    blocks: HashMap<ToolMode, Block>,
    pub(super) filtering: bool,
    pub(super) scroll: usize,
}
impl Environment {
    pub(super) fn refresh(&mut self, views: &[NotebookView]) {
        self.blocks
            .retain(|mode, _| views.iter().any(|v| v.mode() == *mode));
        self.folded
            .retain(|mode| views.iter().any(|v| v.mode() == *mode));
    }
    pub(super) fn toggle(&mut self, mode: ToolMode) {
        if !self.folded.remove(&mode) {
            self.folded.insert(mode);
            self.blocks.remove(&mode);
        }
    }
    pub(super) fn input(&mut self, event: &Event) -> bool {
        if !self.filtering {
            return false;
        }
        match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
                Key::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                Key::Enter => self.filtering = false,
                Key::Backspace => {
                    self.filter.pop();
                }
                Key::Char(c)
                    if !k.modifiers.intersects(
                        KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER,
                    ) =>
                {
                    self.filter.push(c)
                }
                _ => return false,
            },
            Event::Paste(text) => self
                .filter
                .push_str(&clean(text).replace(['\n', '\t'], " ")),
            _ => return false,
        }
        self.scroll = 0;
        true
    }
    pub(super) fn draw(
        &mut self,
        views: &[NotebookView],
        f: &mut Frame,
        filter: Rect,
        body: Rect,
        p: Palette,
        hits: &mut Vec<(Rect, Hit)>,
    ) {
        if let Some(rect) = filter.rows().next() {
            let text = if self.filtering {
                format!("{}█", self.filter)
            } else if self.filter.is_empty() {
                "Filter bindings…".to_owned()
            } else {
                self.filter.clone()
            };
            f.render_widget(
                text.bg(p.panel)
                    .fg(if self.filtering { p.text } else { p.muted }),
                rect,
            );
            hits.push((rect, Hit::Filter));
        }
        let query = self.filter.to_lowercase();
        let mut titles = Vec::with_capacity(views.len());
        let mut total = views.len();
        for view in views {
            let mode = view.mode();
            let state = view.shared_snapshot();
            let reads = view.inspections();
            let open = !self.folded.contains(&mode);
            if open {
                let block = self.blocks.entry(mode).or_default();
                block.update(&state, &query, p);
                total += block.rows.len();
            }
            let status = if state.running.is_some() || reads.running > 0 {
                " running".fg(p.accent)
            } else if state.reset {
                " reset".fg(p.warn)
            } else if state.live {
                format!(
                    " ● {} cell{}",
                    state.depth,
                    if state.depth == 1 { "" } else { "s" }
                )
                .fg(p.good)
            } else if !mode.is_notebook() {
                " stateless".fg(p.muted)
            } else if reads.total > 0 {
                " isolated only".fg(p.muted)
            } else {
                " ○".fg(p.muted)
            };
            let title = Line::from(vec![
                if open { "▾ " } else { "▸ " }.fg(p.muted),
                mode.label().to_owned().fg(p.text).bold(),
                status,
            ]);
            titles.push((mode, title));
        }
        self.scroll = self.scroll.min(total.saturating_sub(body.height.into()));
        let mut skip = self.scroll;
        let mut slots = body.rows();
        for (mode, title) in titles {
            if skip == 0 {
                let Some(rect) = slots.next() else { break };
                f.render_widget(title, rect);
                hits.push((rect, Hit::Runtime(mode)));
            } else {
                skip -= 1;
            }
            if let Some(block) = self.blocks.get(&mode) {
                for line in block.rows.iter().skip(skip) {
                    let Some(rect) = slots.next() else { return };
                    f.render_widget(line, rect);
                }
                skip = skip.saturating_sub(block.rows.len());
            }
        }
    }
}

#[test]
fn environment_reuses_rows_until_query_palette_or_snapshot_changes() {
    use crate::ui::shared::theme::Theme;
    let mut state = NotebookState::default();
    state
        .bindings
        .push(("Values".into(), "alpha".into(), "1".into()));
    let snapshot = Arc::new(state);
    let mut block = Block::default();
    let p = Theme::Slate.palette();
    block.update(&snapshot, "", p);
    let address = block.rows.as_ptr();
    block.update(&snapshot.clone(), "", p);
    assert_eq!(block.rows.as_ptr(), address);
    assert_eq!(block.rows[1].to_string(), "  alpha");
    let light = Theme::Light.palette();
    block.update(&snapshot, "", light);
    assert_eq!(block.rows[1].style.fg, Some(light.text));
    block.update(&snapshot, "beta", p);
    assert!(block.rows.is_empty());
    let mut new_state = NotebookState::default();
    new_state
        .bindings
        .push(("Values".into(), "beta".into(), "2".into()));
    block.update(&Arc::new(new_state), "beta", p);
    assert_eq!(block.rows[1].to_string(), "  beta");
    assert!(block.snapshot.upgrade().is_none());
}
