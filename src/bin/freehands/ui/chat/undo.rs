//! Modal confirmation: only an explicit Yes may reach the idle restore path.
use super::EventStream;
use super::theme::Palette;
use super::{Terminal, Ui, feed::clean, next_event};
use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};
use freehands::{
    agent::Agent,
    session::undo::{Restore, Snapshots},
};
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Clear, Paragraph, Wrap},
};

pub(super) struct Dialog {
    title: &'static str,
    detail: String,
    paths: String,
    note: &'static str,
    yes: bool,
    buttons: [Rect; 2],
    pressed: Option<usize>,
}
impl Dialog {
    pub(super) fn workspace(summary: &str, folder: bool) -> Self {
        Self {
            title: if folder {
                " Delete folder? "
            } else {
                " Delete sessions? "
            },
            detail: clean(summary),
            paths: String::new(),
            note: "Tab selects Yes · Enter confirms · Esc cancels",
            yes: false,
            buttons: Default::default(),
            pressed: None,
        }
    }
    pub(super) fn trash(id: &str, name: &str) -> Self {
        Self {
            title: " Delete session? ",
            detail: id.into(),
            paths: name.chars().take(80).collect(),
            note: "Moves the session to Freehands’ trash folder.",
            yes: false,
            buttons: Default::default(),
            pressed: None,
        }
    }
    pub fn new(restore: &Restore, inline: bool) -> Self {
        Self {
            title: if inline {
                " Undo command change? "
            } else {
                " Undo turn change? "
            },
            detail: restore.action().into(),
            paths: clean(&restore.path),
            note: if restore.local_only() {
                "If edits overlap, nothing will be restored."
            } else {
                "This may include external edits."
            },
            yes: false,
            buttons: Default::default(),
            pressed: None,
        }
    }
    pub fn input(&mut self, event: Event) -> Option<bool> {
        match event {
            Event::Key(k) if k.kind == KeyEventKind::Press => match k.code {
                KeyCode::Esc | KeyCode::Char('n' | 'N' | 'c') => return Some(false),
                KeyCode::Left | KeyCode::Up => self.yes = false,
                KeyCode::Right | KeyCode::Down => self.yes = true,
                KeyCode::Tab | KeyCode::BackTab => self.yes = !self.yes,
                KeyCode::Enter => return Some(self.yes && !self.buttons[1].is_empty()),
                _ => (),
            },
            Event::Mouse(m) => {
                let hit = self
                    .buttons
                    .iter()
                    .position(|r| r.contains(Position::new(m.column, m.row)));
                match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => self.pressed = hit,
                    MouseEventKind::Up(MouseButton::Left) if self.pressed.take() == hit => {
                        return hit.map(|i| i == 1);
                    }
                    _ => (),
                }
            }
            Event::Resize(..) => self.pressed = None,
            _ => (),
        }
        None
    }
    pub fn draw(&mut self, f: &mut Frame, p: Palette) {
        let screen = f.area();
        let w = screen.width.min(62);

        let mut lines: Vec<_> = self
            .detail
            .lines()
            .map(|s| Line::from(s.fg(p.text)))
            .collect();
        if !self.paths.is_empty() {
            lines.push(Line::from(self.paths.as_str().fg(p.warn).bold()));
        }
        lines.push(Line::default());
        lines.push(Line::from(self.note.fg(p.muted)));
        let text = Paragraph::new(lines).wrap(Wrap { trim: false });
        let h = text.line_count(w.saturating_sub(4)).saturating_add(5);
        self.buttons = [Rect::default(); 2];
        if w < 26 || h > screen.height as usize {
            f.render_widget(Clear, screen);
            f.render_widget(
                Paragraph::new("Resize to confirm · Esc cancels")
                    .wrap(Wrap { trim: false })
                    .fg(p.warn),
                screen,
            );
            return;
        }
        let h = h as u16;
        let area = Rect::new((screen.width - w) / 2, (screen.height - h) / 2, w, h);
        f.render_widget(Clear, area);
        f.render_widget(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .title(self.title)
                .fg(p.warn)
                .bg(p.panel),
            area,
        );
        f.render_widget(text, area.inner(Margin::new(2, 1)));
        for (i, label) in ["  No  ", " Yes  "].into_iter().enumerate() {
            let button = Rect::new(area.x + w / 2 - 7 + 8 * i as u16, area.bottom() - 2, 6, 1);
            self.buttons[i] = button;
            let style = if i == usize::from(self.yes) {
                label.fg(p.base).bg(p.accent).bold()
            } else {
                label.fg(p.text)
            };
            f.render_widget(style, button);
        }
    }
}

fn listing<'a>(paths: impl Iterator<Item = &'a str>, n: usize) -> String {
    let mut names = paths.take(20).collect::<Vec<_>>().join(", ");
    if n > 20 {
        names.push_str(&format!(" and {} more", n - 20));
    }
    names
}
fn count(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}
impl Ui {
    async fn confirm(
        &mut self,
        keys: &mut EventStream,
        term: &mut Terminal,
        title: &'static str,
        detail: String,
        paths: String,
    ) -> Result<bool> {
        let mut dialog = Dialog {
            title,
            detail: clean(&detail),
            paths: clean(&paths),
            note: "This may include external edits.",
            yes: false,
            buttons: Default::default(),
            pressed: None,
        };
        loop {
            term.draw(|f| {
                self.render(f, None);
                dialog.draw(f, self.theme.palette())
            })?;
            let Some(event) = next_event(keys).await else {
                return Ok(false);
            };
            if let Some(yes) = dialog.input(event?) {
                return Ok(yes);
            }
        }
    }
    pub(super) async fn undo_turn(
        &mut self,
        a: &mut Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<()> {
        let repo = Snapshots::new(&a.session)?;
        if let Some(recovery) = &self.recovery {
            let n = recovery.paths.len();
            let files = listing(recovery.paths.iter().map(String::as_str), n);
            if self
                .confirm(
                    keys,
                    term,
                    " Put back your changes? ",
                    format!("Restore {} replaced by undo", count(n)),
                    files.clone(),
                )
                .await?
            {
                if let Some(recovery) = &self.recovery {
                    a.restore(recovery.paths.clone(), async |_| {
                        recovery.put_back(&repo).await
                    })
                    .await?;
                }
                self.recovery = None;
                a.notes.push(format!(
                    "[harness] the user put back their own changes to these files: {files}."
                ));
                self.feed.line(format!("Put back {}.", count(n)));
                return Ok(());
            }
        }
        let plan = repo.preview(None).await?;
        let n = plan.steps.len();
        if n == 0 {
            repo.undo(&plan, false).await?;
            self.rejected(&a.session, plan.rejection()).await;
            self.feed
                .line("No file changes. /undo again to go further back.");
            return Ok(());
        }
        for step in plan.steps.iter().take(30) {
            let how = match step.status {
                'A' => "remove (added)",
                'D' => "restore (deleted)",
                _ if step.kept => "merge",
                _ => "restore",
            };
            self.feed.line(format!("  {how:<18}{}", step.path));
        }
        let files = listing(plan.steps.iter().map(|s| s.path.as_str()), n);
        if !self
            .confirm(
                keys,
                term,
                " Undo these changes? ",
                format!("Restore the files before “{}” · {}", plan.label, count(n)),
                files.clone(),
            )
            .await?
        {
            self.feed.line("Kept.");
            return Ok(());
        }
        let conflicts = plan.conflicts().count();
        if conflicts > 0
            && !self
                .confirm(
                    keys,
                    term,
                    " Overwrite later edits? ",
                    format!(
                        "{} changed in the same places. /undo can put them back.",
                        count(conflicts)
                    ),
                    listing(plan.conflicts(), conflicts),
                )
                .await?
        {
            self.feed.line("Nothing restored. Kept later edits.");
            return Ok(());
        }
        self.recovery = a
            .restore(
                plan.steps.iter().map(|s| s.path.clone()).collect(),
                async |_| repo.undo(&plan, conflicts > 0).await,
            )
            .await?;
        self.rejected(&a.session, plan.rejection()).await;
        a.notes.push(format!("[harness] the user undid the file changes made since their message “{}”; these files are back to their earlier state: {files}.",plan.label));
        self.feed.line(format!(
            "Undone: {} restored. The model will be told with your next message.",
            count(n)
        ));
        Ok(())
    }
}
