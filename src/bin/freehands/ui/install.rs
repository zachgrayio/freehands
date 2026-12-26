//! Shared approval, verification and publication for Settings and /code.
use super::{
    chat, clean,
    shared::{composer::composer_border, theme::Palette},
};
use anyhow::Result;
use crossterm::event::{
    Event, KeyCode as Key, KeyEventKind, KeyModifiers as Mod, MouseButton, MouseEventKind as Mouse,
};
use freehands::shell::{PendingProvider, ToolMode, VerifiedInstall};
use ratatui::{
    prelude::*,
    widgets::{Paragraph, Wrap},
};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;
use unicode_width::UnicodeWidthStr;

pub(super) struct Dialog {
    home: PathBuf,
    provider: PendingProvider,
    state: State,
    hits: Vec<(Rect, Hit)>,
}

enum State {
    Confirm(bool),
    Running(
        Instant,
        watch::Receiver<&'static str>,
        AbortOnDropHandle<Result<VerifiedInstall>>,
    ),
    Failed(String),
}

#[derive(Clone, Copy)]
enum Hit {
    Install,
    Cancel,
}

impl Dialog {
    pub fn new(home: &Path, provider: PendingProvider) -> Self {
        Self {
            home: home.to_owned(),
            provider,
            state: State::Confirm(false),
            hits: Vec::new(),
        }
    }

    pub fn running(&self) -> bool {
        matches!(self.state, State::Running(..))
    }

    pub async fn changed(&mut self) -> Option<ToolMode> {
        let State::Running(_, _, job) = &mut self.state else {
            return std::future::pending().await;
        };
        let result = tokio::select! {
            done = job => done.map_err(anyhow::Error::from).and_then(|r| r),
            () = tokio::time::sleep(chat::SPINNER_TICK) => return None,
        };
        // No await between accepting the job and publication. Dismissing the
        // dialog drops the unpublished result even if verification just finished.
        match result.and_then(VerifiedInstall::publish) {
            Ok(mode) => Some(mode),
            Err(e) => {
                self.state = State::Failed(clean(&format!("{e:#}")));
                self.hits.clear();
                None
            }
        }
    }

    // True closes the dialog without installing. Drop aborts any running job.
    pub fn dismissed(&mut self, event: Event) -> bool {
        let hit = match event {
            Event::Mouse(m) if m.kind == Mouse::Down(MouseButton::Left) => self
                .hits
                .iter()
                .find(|(r, _)| r.contains(Position::new(m.column, m.row)))
                .map(|(_, h)| *h),
            _ => None,
        };
        let press = match event {
            Event::Key(k)
                if k.kind == KeyEventKind::Press && (k.modifiers - Mod::SHIFT).is_empty() =>
            {
                Some(k.code)
            }
            Event::Key(k)
                if k.kind == KeyEventKind::Press
                    && k.code == Key::Char('d')
                    && k.modifiers.contains(Mod::CONTROL) =>
            {
                return true;
            }
            _ => None,
        };
        if matches!(hit, Some(Hit::Cancel)) || press == Some(Key::Esc) {
            return true;
        }
        if self.running() {
            return false;
        }
        if matches!(press, Some(Key::Char('n' | 'N'))) {
            return true;
        }
        let State::Confirm(yes) = &mut self.state else {
            return press == Some(Key::Enter);
        };
        // Never approve before rendering the question and the complete source path.
        if !self.hits.iter().any(|(_, h)| matches!(h, Hit::Install)) {
            return false;
        }
        match press {
            Some(Key::Tab | Key::BackTab) => *yes = !*yes,
            Some(Key::Right) => *yes = true,
            Some(Key::Left) => *yes = false,
            Some(Key::Enter) if !*yes => return true,
            Some(Key::Char('y' | 'Y') | Key::Enter) => self.start(),
            _ if matches!(hit, Some(Hit::Install)) => self.start(),
            _ => (),
        }
        false
    }

    fn start(&mut self) {
        let home = self.home.clone();
        let provider = self.provider.clone();
        self.hits.clear();
        let (tx, stage) = watch::channel("");
        let job = tokio::spawn(async move {
            provider
                .mode
                .verify_mise(&home, &provider.directory, |message| {
                    tx.send_replace(message);
                })
                .await
        });
        self.state = State::Running(Instant::now(), stage, AbortOnDropHandle::new(job));
    }

    pub fn draw(&mut self, buf: &mut Buffer, p: Palette) {
        buf.set_style(buf.area, Style::new().fg(p.text).bg(p.base));
        self.hits.clear();
        let provider = &self.provider;
        let state = &self.state;
        let name = clean(&provider.label);
        let area = buf.area;
        let width = area.width.min(68);
        let (title, detail, color) = match state {
            State::Confirm(_) => (
                format!("Install {name} via mise?"),
                format!(
                    "Downloads locked tools and runs the worker as your user.\n{}",
                    clean(&provider.directory.display().to_string())
                ),
                p.warn,
            ),
            State::Running(start, stage, _) => (
                format!(
                    "{} Installing {name}…",
                    crate::ui::chat::spinner(start.elapsed())
                ),
                stage.borrow().to_string(),
                p.accent,
            ),
            State::Failed(message) => (
                format!("Could not install {name}"),
                message.clone(),
                p.error,
            ),
        };
        let mut lines = vec![Line::from(title.bold().fg(color))];
        if !detail.is_empty() {
            lines.push(Line::default());
            lines.extend(detail.lines().map(|s| Line::raw(s).fg(p.text)));
        }
        let text = Paragraph::new(lines).wrap(Wrap { trim: false });
        let height = text.line_count(width.saturating_sub(4)).saturating_add(4);
        if width < 28
            || area.height < 5
            || (matches!(state, State::Confirm(_)) && height > usize::from(area.height))
        {
            let hint = if matches!(state, State::Running(..)) {
                "Installing… Esc cancel"
            } else {
                "Resize to view · Esc back"
            };
            Paragraph::new(hint).fg(p.warn).render(area, buf);
            return;
        }
        let height = height.min(usize::from(area.height)) as u16;
        let dialog = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        composer_border(p)
            .bg(p.panel)
            .border_style(color)
            .render(dialog, buf);
        let [body, _, buttons] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(dialog.inner(Margin::new(2, 1)));
        text.render(body, buf);
        let mut button = |label: &'static str, hit, selected, offset| {
            let width = label.width() as u16;
            let rect = Rect::new(buttons.right() - width - offset, buttons.y, width, 1);
            let style = if selected {
                label.fg(p.base).bg(p.accent).bold()
            } else {
                label.fg(p.text).bg(p.base)
            };
            style.render(rect, buf);
            self.hits.push((rect, hit));
        };
        match state {
            State::Confirm(yes) => {
                button(" No · N ", Hit::Cancel, !yes, 11);
                button(" Yes · Y ", Hit::Install, *yes, 0);
            }
            State::Running(..) => button(" Cancel · Esc ", Hit::Cancel, true, 0),
            State::Failed(_) => button(" Back · Esc ", Hit::Cancel, true, 0),
        }
    }
}
