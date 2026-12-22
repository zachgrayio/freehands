//! Code tabs observe running workers. Switching tabs moves editor and view state;
//! it never acquires a runner lock or changes the provider list.
use super::{Book, Inspector, NotebookView};
use crate::ui::{host::Tab, shared::theme::Palette};
use crossterm::event::{Event, KeyCode as Key, KeyModifiers, MouseButton, MouseEventKind};
use freehands::shell::{InspectionState, NotebookState, ToolMode};
use ratatui::{prelude::*, widgets::Tabs};
use ratatui_textarea::TextArea;
use std::collections::HashMap;

#[derive(Clone, Default)]
pub(in crate::ui) struct Runtimes {
    pub selected: NotebookView,
    pub views: Vec<NotebookView>,
}
impl Runtimes {
    pub fn new(agent: &freehands::agent::Agent) -> Self {
        Self {
            selected: agent.notebook_view(),
            views: agent.auto_views(),
        }
    }
    #[cfg(feature = "gui")]
    pub fn includes(&self, view: &NotebookView) -> bool {
        self.selected.same_runtime(view) || self.views.iter().any(|v| v.same_runtime(view))
    }
}

/// One bounded preview per previously used provider, collected by the existing
/// journal replay pass. This never becomes an interpreter cell or binding.
#[derive(Default)]
pub(in crate::ui) struct Archive(HashMap<ToolMode, Saved>);
#[derive(Default)]
pub(super) struct Saved {
    pub count: usize,
    pub code: String,
    pub output: String,
}
impl Archive {
    pub fn record(&mut self, mode: ToolMode, code: &str, output: &str) {
        let last = self.0.entry(mode).or_default();
        last.count += 1;
        last.code.clear();
        last.code.extend(code.chars().take(512));
        last.output.clear();
        last.output.extend(output.chars().take(1024));
    }
}

#[derive(Default)]
pub(in crate::ui) struct Drafts {
    pub archive: Archive,
    pub reports: Option<tokio::sync::mpsc::Sender<String>>,
    pub selected: Option<ToolMode>,
    fields: HashMap<ToolMode, TextArea<'static>>,
}
impl Drafts {
    pub fn reset_views(&mut self) {
        self.selected = None;
        self.fields.clear();
        self.archive = Archive::default();
    }
    pub fn retain(&mut self, providers: &[ToolMode]) {
        self.selected = self.selected.filter(|m| providers.contains(m));
        self.fields.retain(|m, _| providers.contains(m));
    }
    pub fn clear(&mut self, mode: ToolMode) {
        self.fields.remove(&mode);
    }
}

#[derive(Default)]
pub(in crate::ui::inspector) struct Languages {
    pub(in crate::ui::inspector) views: Vec<NotebookView>,
    active: usize,
    hits: Vec<(Rect, usize)>,
    pub(super) drafts: Drafts,
    parked: HashMap<ToolMode, (Book, String)>,
}

impl Languages {
    pub(in crate::ui::inspector) async fn ready(&mut self, active: &mut Book, notice: &mut String) {
        std::future::poll_fn(|cx| {
            if active.poll_ready(cx, notice)
                || self
                    .parked
                    .values_mut()
                    .any(|(book, note)| book.poll_ready(cx, note))
            {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
    }

    pub(super) fn saved(&self, mode: ToolMode) -> Option<&Saved> {
        self.drafts.archive.0.get(&mode)
    }
}

impl Inspector {
    pub fn runtime(&self) -> &NotebookView {
        &self.book.runtime
    }

    pub fn open_code(&mut self, runtimes: &Runtimes, drafts: &mut Drafts, pending: bool) {
        let active = runtimes
            .views
            .iter()
            .position(|v| Some(v.mode()) == drafts.selected)
            .or_else(|| {
                // On first open prefer a populated notebook to an unused default.
                runtimes
                    .views
                    .iter()
                    .position(|v| !v.shared_snapshot().cells.is_empty())
                    .or_else(|| {
                        runtimes.views.iter().position(|v| {
                            v.inspections().since.is_some() || v.inspections().total > 0
                        })
                    })
                    .or_else(|| {
                        runtimes
                            .views
                            .iter()
                            .position(|v| drafts.archive.0.contains_key(&v.mode()))
                    })
            })
            .or_else(|| {
                runtimes
                    .views
                    .iter()
                    .position(|v| v.same_runtime(&runtimes.selected))
            })
            .unwrap_or_default();
        let view = runtimes.views.get(active).unwrap_or(&runtimes.selected);
        self.open(
            Tab::Notebook,
            !runtimes.views.is_empty() || view.mode().is_notebook(),
        );
        self.attach(view.clone());
        self.tabs.views = runtimes.views.clone();
        self.tabs.active = active;
        self.tabs.drafts = std::mem::take(drafts);
        let field = self
            .tabs
            .drafts
            .fields
            .remove(&view.mode())
            .unwrap_or_default();
        self.enter_notebook(field, pending);
    }

    // Retain live tab state on reorder/addition. If the displayed slot was
    // removed, transfer surviving drafts before selecting a replacement.
    pub fn refresh_code(&mut self, runtimes: &Runtimes) {
        let modes: Vec<_> = runtimes.views.iter().map(NotebookView::mode).collect();
        if let Some(active) = runtimes
            .views
            .iter()
            .position(|v| v.same_runtime(self.runtime()))
        {
            self.tabs.drafts.retain(&modes);
            self.tabs.parked.retain(|_, (book, _)| {
                runtimes.views.iter().any(|v| v.same_runtime(&book.runtime))
            });
            self.tabs.active = active;
            self.tabs.views.clone_from(&runtimes.views);
            self.tabs.hits.clear();
        } else {
            let mut drafts = self.leave_notebook();
            drafts.retain(&modes);
            let read_only = self.view_only;
            self.open_code(runtimes, &mut drafts, self.pending);
            self.view_only = read_only;
        }
    }

    pub fn leave_notebook(&mut self) -> Drafts {
        let mode = self.runtime().mode();
        let mut drafts = std::mem::take(&mut self.tabs.drafts);
        drafts.selected = Some(mode);
        drafts.fields.insert(mode, std::mem::take(&mut self.field));
        drafts
    }

    pub fn complete_code(
        &mut self,
        target: &NotebookView,
        result: anyhow::Result<String>,
        eval: bool,
    ) {
        if self.runtime().same_runtime(target) {
            self.complete(result, eval);
        } else if self.tabs.views.iter().any(|v| v.same_runtime(target)) {
            self.pending = false;
            if eval && result.is_ok() {
                self.tabs.drafts.clear(target.mode());
            }
            if let Some((book, notice)) = self.tabs.parked.get_mut(&target.mode()) {
                book.offset = 0;
                *notice = result.unwrap_or_else(|e| super::clean(&format!("{e:#}")));
            }
        }
    }

    pub(in crate::ui) fn language_input(&mut self, event: &Event) -> bool {
        let n = self.tabs.views.len();
        if n < 2
            || matches!(event, Event::Key(k) if k.kind == crossterm::event::KeyEventKind::Release)
        {
            return false;
        }
        let index = match event {
            Event::Key(k) if k.modifiers == KeyModifiers::ALT => match k.code {
                Key::Char(c @ '1'..='9') => c as usize - '1' as usize,
                _ => return false,
            },
            Event::Key(k) if k.modifiers == KeyModifiers::CONTROL => match k.code {
                Key::PageUp => (self.tabs.active + n - 1) % n,
                Key::PageDown => (self.tabs.active + 1) % n,
                _ => return false,
            },
            Event::Mouse(m) if m.row == 0 && !self.tabs.hits.is_empty() => match m.kind {
                MouseEventKind::ScrollUp => (self.tabs.active + n - 1) % n,
                MouseEventKind::ScrollDown => (self.tabs.active + 1) % n,
                MouseEventKind::Down(MouseButton::Left) => {
                    let pos = Position::new(m.column, m.row);
                    let Some(&(_, index)) =
                        self.tabs.hits.iter().find(|(rect, _)| rect.contains(pos))
                    else {
                        return true;
                    };
                    index
                }
                _ => return false,
            },
            _ => return false,
        };
        if index >= n || index == self.tabs.active {
            return true;
        }
        let runtime = self.tabs.views[index].clone();
        let previous = self.book.runtime.mode();
        let mode = runtime.mode();
        self.book.confirm_pop = false;
        let history = self.book.history;
        self.tabs
            .drafts
            .fields
            .insert(previous, std::mem::take(&mut self.field));
        self.tabs.parked.insert(
            previous,
            (
                std::mem::take(&mut self.book),
                std::mem::take(&mut self.notice),
            ),
        );
        (self.book, self.notice) = self.tabs.parked.remove(&mode).unwrap_or_else(|| {
            (
                Book {
                    runtime,
                    ..Default::default()
                },
                String::new(),
            )
        });
        self.book.history = history;
        self.tail = history;
        self.raw = false;
        self.selected = 0;
        self.top = 0;
        self.tabs.active = index;
        let field = self.tabs.drafts.fields.remove(&mode).unwrap_or_default();
        self.enter_notebook(field, self.pending);
        self.interaction.cancel();
        self.dragging = false;
        self.loading = Default::default();
        self.page = Default::default();
        self.action = Rect::default();
        self.scroll = 0;
        true
    }

    pub(in crate::ui::inspector) fn draw_languages(
        &mut self,
        buf: &mut Buffer,
        p: Palette,
    ) -> Rect {
        let area = buf.area;
        let tabs = &mut self.tabs;
        tabs.hits.clear();
        if tabs.views.len() < 2 || area.height < 2 || area.width == 0 {
            return area;
        }
        let bar = Rect::new(0, 0, area.width, 1);
        let titles: Vec<_> = tabs
            .views
            .iter()
            .map(|view| {
                let mode = view.mode();
                let state = view.shared_snapshot();
                let mark = indicator(&state, &view.inspections(), tabs.saved(mode), mode, p);
                Line::from(vec![Span::raw(mode.label().to_owned()), mark])
            })
            .collect();
        // Keep the selected tab in view at small widths. Hit boxes use the
        // same display widths, padding and empty divider as the Tabs widget.
        let width = |i: usize| titles[i].width() + 2;
        let mut start = 0;
        let mut used: usize = (0..=tabs.active).map(width).sum();
        while start < tabs.active && used > usize::from(bar.width) {
            used -= width(start);
            start += 1;
        }
        let mut x = 0;
        for i in start..titles.len() {
            let w = width(i).min(usize::from(bar.width - x)) as u16;
            if w == 0 || (i > tabs.active && usize::from(w) < width(i)) {
                break;
            }
            tabs.hits.push((Rect::new(x, 0, w, 1), i));
            x += w;
        }
        Tabs::new(titles.into_iter().skip(start).take(tabs.hits.len()))
            .select(tabs.active - start)
            .divider("")
            .padding(" ", " ")
            .style(Style::new().bg(p.panel).fg(p.muted))
            .highlight_style(Style::new().bg(p.accent).fg(p.base).bold())
            .render(bar, buf);
        if bar.width - x >= 12 {
            let cycle = if bar.width - x >= 30 {
                " · Ctrl+PgUp/Dn"
            } else {
                ""
            };
            Line::raw(format!("Alt+1–{}{cycle} ", tabs.views.len().min(9)))
                .right_aligned()
                .fg(p.muted)
                .render(Rect::new(x, 0, bar.width - x, 1), buf);
        }
        Rect::new(0, 1, area.width, area.height - 1)
    }
}

fn indicator(
    state: &NotebookState,
    reads: &InspectionState,
    saved: Option<&Saved>,
    mode: ToolMode,
    p: Palette,
) -> Span<'static> {
    if let Some(since) = state
        .running
        .as_ref()
        .map(|(_, since)| *since)
        .or(reads.since)
    {
        [" ◐", " ◓", " ◑", " ◒"][(since.elapsed().as_millis() / 200 % 4) as usize].fg(p.accent)
    } else if state.reset || state.cells.last().is_some_and(|c| c.failed) {
        " !".fg(p.error).bold()
    } else if state.live {
        format!(" ● {}", state.depth).fg(p.good)
    } else if reads.total != 0 || !state.cells.is_empty() {
        let count = reads.total + state.cells.len();
        format!(" ◇ {count}").fg(p.accent)
    } else if let Some(last) = saved {
        format!(" ↺ {}", last.count).fg(p.muted)
    } else if !mode.is_notebook() {
        " ›".fg(p.muted)
    } else {
        " ○".fg(p.muted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        inspector::{Command, Intent},
        shared::theme::Theme,
    };
    use crossterm::event::{KeyEvent, MouseEvent};

    fn key(code: Key, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }
    fn languages() -> Runtimes {
        let views = ["ocaml", "sql", "bash"].map(|m| NotebookView::empty(m.parse().expect("mode")));
        Runtimes {
            selected: views[0].clone(),
            views: views.into(),
        }
    }

    #[test]
    fn reload_keeps_the_active_worksheet_and_surviving_drafts() {
        let mut ui = Inspector::default();
        let mut tabs = languages();
        ui.open_code(&tabs, &mut Drafts::default(), false);
        ui.input(Event::Paste("ocaml draft".into()));
        ui.input(key(Key::PageDown, KeyModifiers::CONTROL));
        ui.input(Event::Paste("sql draft".into()));
        ui.book.offset = 9;
        tabs.views.swap(0, 1);
        ui.refresh_code(&tabs);
        assert_eq!(ui.book.offset, 9);
        assert_eq!(ui.tabs.active, 0);
        assert_eq!(ui.field.lines(), &["sql draft"]);
        tabs.views.remove(0);
        ui.refresh_code(&tabs);
        assert_eq!(ui.field.lines(), &["ocaml draft"]);
        assert!(ui.tabs.drafts.fields.is_empty());
    }

    #[test]
    fn switch_and_reopen_without_losing_drafts_or_starting_workers() {
        let runtimes = languages();
        let mut ui = Inspector::default();
        ui.open_code(&runtimes, &mut Drafts::default(), false);
        let p = Theme::default().palette();
        let buf = ui.draw((100, 25), p);
        let bar: String = (0..100).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(
            bar.contains("OCaml") && bar.contains("SQL") && bar.contains("Bash"),
            "{bar}"
        );
        ui.input(Event::Paste("let a = 1;;".into()));
        ui.book.folded.insert(3);
        ui.book.offset = 17;
        ui.input(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            row: 0,
            column: bar[..bar.find("SQL").expect("SQL tab")].chars().count() as u16,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!(ui.runtime().mode().name(), "sql");
        assert!(ui.book.folded.is_empty());
        ui.input(Event::Paste("SEL".into()));
        ui.input(key(Key::Tab, KeyModifiers::NONE));
        assert_eq!(ui.field.lines(), &["SELECT"]);
        ui.input(key(Key::PageUp, KeyModifiers::CONTROL));
        assert_eq!(ui.field.lines(), &["let a = 1;;"]);
        assert!(ui.book.folded.contains(&3));
        assert_eq!(ui.book.offset, 17);
        ui.input(key(Key::PageUp, KeyModifiers::CONTROL));
        assert_eq!(ui.runtime().mode().name(), "bash");
        for size in [(1, 1), (10, 6), (45, 16), (100, 25)] {
            ui.draw(size, p);
        }
        assert!(ui.book.env.is_empty() && ui.book.pop.is_empty());
        ui.draw((12, 20), p);
        assert_eq!(ui.tabs.hits[0].1, 2);
        for kind in [MouseEventKind::ScrollDown, MouseEventKind::ScrollUp] {
            ui.input(Event::Mouse(MouseEvent {
                kind,
                column: 0,
                row: 0,
                modifiers: KeyModifiers::NONE,
            }));
            ui.draw((12, 20), p);
        }
        assert_eq!(ui.runtime().mode().name(), "bash");
        ui.input(Event::Paste("echo hi".into()));
        assert!(
            matches!(ui.input(key(Key::Enter, KeyModifiers::CONTROL)), Some(Intent::Send(Command::Eval(code))) if code == "echo hi")
        );
        let mut drafts = ui.leave_notebook();
        ui.open_code(&runtimes, &mut drafts, false);
        assert_eq!(ui.field.lines(), &["echo hi"]);
        ui.input(key(Key::Char('2'), KeyModifiers::ALT));
        assert_eq!(ui.field.lines(), &["SELECT"]);
        assert!(runtimes.views.iter().all(|v| !v.shared_snapshot().live));
    }

    #[test]
    fn completion_only_clears_the_originating_editor_and_live_tabs_are_read_only() {
        let runtimes = languages();
        let mut ui = Inspector::default();
        ui.open_code(&runtimes, &mut Drafts::default(), false);
        ui.input(Event::Paste("1;;".into()));
        ui.input(key(Key::Char('2'), KeyModifiers::ALT));
        ui.input(Event::Paste("SELECT 1".into()));
        ui.pending = true;
        ui.input(key(Key::PageUp, KeyModifiers::CONTROL));
        ui.complete_code(&runtimes.views[1], Ok(String::new()), true);
        assert_eq!(ui.field.lines(), &["1;;"]);
        ui.view_only = true;
        ui.input(key(Key::PageDown, KeyModifiers::CONTROL));
        ui.input(Event::Paste("forbidden".into()));
        assert!(ui.input(key(Key::Enter, KeyModifiers::CONTROL)).is_none());
        assert_eq!(ui.field.lines(), &[""]);
        assert!(ui.runtime().same_runtime(&runtimes.views[1]));
    }

    #[tokio::test]
    async fn parked_grid_finishes_on_its_own_tab_and_reports_after_close() {
        use std::time::Duration;
        use tokio::time::timeout;
        let deadline = Duration::from_secs(5);
        let (tx, mut reports) = tokio::sync::mpsc::channel(1);
        let mut drafts = Drafts {
            reports: Some(tx),
            ..Default::default()
        };
        let mut ui = Inspector::default();
        ui.open_code(&languages(), &mut drafts, false);
        ui.input(key(Key::PageDown, KeyModifiers::CONTROL));
        let sql = ui.runtime().mode();
        assert_eq!(sql.name(), "sql");
        ui.start_grid_job(|| anyhow::bail!("sort failed"));
        ui.input(key(Key::PageUp, KeyModifiers::CONTROL));
        timeout(deadline, ui.loaded())
            .await
            .expect("parked completion");
        assert!(ui.notice.is_empty());
        assert_eq!(
            reports.try_recv().expect("failure report"),
            format!("{} · Table: sort failed", sql.label())
        );
        ui.input(key(Key::PageDown, KeyModifiers::CONTROL));
        assert_eq!(ui.notice, "Table: sort failed");
        assert!(ui.book.job.is_none());

        // Hold the export until the inspector (including its parked SQL tab) is gone.
        let (release, wait) = tokio::sync::oneshot::channel();
        ui.start_grid_job(move || {
            wait.blocking_recv()?;
            Ok(super::super::GridUpdate {
                index: 0,
                cell: Default::default(),
                page: Default::default(),
                rows: vec![],
                notice: "Saved result.csv".into(),
            })
        });
        ui.input(key(Key::PageUp, KeyModifiers::CONTROL));
        assert!(matches!(
            ui.input(key(Key::Esc, KeyModifiers::NONE)),
            Some(Intent::Chat)
        ));
        let mut drafts = ui.leave_notebook();
        drop(ui);
        drafts.reset_views();
        release.send(()).expect("export still running");
        let note = timeout(deadline, reports.recv())
            .await
            .expect("export completion");
        assert_eq!(note, Some(format!("{} · Saved result.csv", sql.label())));
        assert!(reports.try_recv().is_err());
    }

    #[tokio::test]
    async fn history_follows_language_and_discards_the_previous_loader() {
        let mut ui = Inspector::default();
        ui.open_code(&languages(), &mut Drafts::default(), false);
        ui.input(key(Key::F(6), KeyModifiers::NONE));
        ui.loading.spawn(async { Ok(Default::default()) });
        let bar = ui.draw((100, 25), Theme::default().palette());
        let row: String = (0..100).map(|x| bar[(x, 0)].symbol()).collect();
        let action = ui.input(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            row: 0,
            column: row[..row.find("SQL").expect("SQL tab")].chars().count() as u16,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(matches!(action, Some(Intent::Refresh)));
        assert!(ui.book.history && ui.loading.is_empty() && ui.tail);
        assert_eq!(ui.runtime().mode().name(), "sql");
        ui.input(key(Key::Esc, KeyModifiers::NONE));
        assert!(!ui.book.history);
        ui.input(key(Key::PageUp, KeyModifiers::CONTROL));
        assert!(!ui.book.history);
    }

    #[test]
    fn resumed_code_shows_the_saved_result_without_marking_it_live() {
        let runtimes = languages();
        let mut drafts = Drafts::default();
        drafts
            .archive
            .record(runtimes.views[1].mode(), "SELECT 1234", "1234");
        let mut ui = Inspector::default();
        ui.open_code(&runtimes, &mut drafts, false);
        let buffer = ui.draw((100, 30), Theme::default().palette());
        let text: String = buffer.content.iter().map(|c| c.symbol()).collect();
        assert!(text.contains("Saved preview") && text.contains("SELECT 1234"));
        assert!(ui.runtime().same_runtime(&runtimes.views[1]));
        let state = ui.runtime().shared_snapshot();
        assert!(!state.live && state.cells.is_empty() && state.bindings.is_empty());
    }

    #[test]
    fn no_strip_for_one_provider_and_stateless_auto_still_has_a_composer() {
        let selected = NotebookView::empty("bash".parse().expect("mode"));
        let mut ui = Inspector::default();
        for auto in [false, true] {
            let views = if auto { vec![selected.clone()] } else { vec![] };
            ui.open_code(
                &Runtimes {
                    selected: selected.clone(),
                    views,
                },
                &mut Drafts::default(),
                false,
            );
            ui.draw((80, 24), Theme::default().palette());
            assert_eq!(ui.live_notebook, auto);
            assert!(ui.tabs.hits.is_empty());
        }
    }
}
