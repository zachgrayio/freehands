//! Edit working thresholds without changing the model's actual context window.
use super::{Input, Ui, theme::Palette};
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};
use freehands::session::ContextLimits;
use ratatui::{
    prelude::*,
    widgets::{Block, BorderType, Clear},
};

#[derive(Default)]
pub(super) struct Context {
    pub area: Rect,
    pub label: Rect,
    pub used: u64,
    pub limits: ContextLimits,
    pub dialog: Option<Dialog>,
}

impl Context {
    pub fn open(&mut self, api: bool) {
        self.dialog = Some(Dialog {
            values: [self.limits.working, self.limits.auto]
                .map(|v| v.map(|n| n.to_string()).unwrap_or_default()),
            focus: usize::from(api),
            api,
            ..Default::default()
        });
    }
}

#[derive(Default)]
pub(super) struct Dialog {
    values: [String; 2],
    focus: usize,
    api: bool,
    hits: [Rect; 4],
    pressed: Option<usize>,
    pub error: String,
}

fn tokens(n: u64) -> String {
    let mut s = n.to_string();
    for i in (1..s.len()).rev().skip(2).step_by(3) {
        s.insert(i, ',');
    }
    s
}

impl Dialog {
    fn save(&mut self, idle: bool) -> Input {
        if !idle {
            self.error = "Save after the current turn finishes".into();
            return Input::None;
        }
        if self.hits[2].is_empty() {
            return Input::None;
        }
        let [a, b] = self.values.each_ref().map(|s| {
            if s.is_empty() {
                Ok(None)
            } else {
                s.parse::<u64>().map(Some)
            }
        });
        if let (Ok(working), Ok(auto)) = (a, b) {
            Input::SaveContext(working, auto)
        } else {
            self.error = "Use whole token counts".into();
            Input::None
        }
    }
    pub fn input(&mut self, event: Event, idle: bool) -> Input {
        match event {
            Event::Resize(..) => {
                self.hits = Default::default();
                self.pressed = None;
            }
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                self.error.clear();
                match k.code {
                    KeyCode::Esc => return Input::CloseContext,
                    KeyCode::Char('c')
                        if k.modifiers
                            .contains(crossterm::event::KeyModifiers::CONTROL) =>
                    {
                        return Input::CloseContext;
                    }
                    KeyCode::Enter if k.kind == KeyEventKind::Press => return self.save(idle),
                    KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down if !self.api => {
                        self.focus = 1 - self.focus
                    }
                    KeyCode::Char(c)
                        if c.is_ascii_digit() && self.values[self.focus].len() < 16 =>
                    {
                        self.values[self.focus].push(c)
                    }
                    KeyCode::Backspace => {
                        self.values[self.focus].pop();
                    }
                    KeyCode::Delete => self.values[self.focus].clear(),
                    _ => (),
                }
            }
            Event::Mouse(m) => {
                let hit = self
                    .hits
                    .iter()
                    .position(|r| r.contains(Position::new(m.column, m.row)));
                match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => self.pressed = hit,
                    MouseEventKind::Up(MouseButton::Left) if self.pressed.take() == hit => {
                        match hit {
                            Some(n @ 0..=1) => self.focus = n,
                            Some(2) => return self.save(idle),
                            Some(3) => return Input::CloseContext,
                            _ => (),
                        }
                    }
                    _ => (),
                }
            }
            _ => (),
        }
        Input::None
    }
}

impl Ui {
    pub(super) fn draw_context(&mut self, f: &mut Frame, p: Palette) {
        let Some(d) = &mut self.context.dialog else {
            return;
        };
        let screen = f.area();
        let w = screen.width.min(62);
        let h = 14;
        d.hits = Default::default();
        if w < 44 || screen.height < h {
            f.render_widget(Clear, screen);
            f.render_widget(
                "Resize for context settings · Esc closes".fg(p.warn),
                screen,
            );
            return;
        }
        let area = Rect::new(
            screen.x + (screen.width - w) / 2,
            screen.y + (screen.height - h) / 2,
            w,
            h,
        );
        f.render_widget(Clear, area);
        f.render_widget(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .title(" Context limits ".bold())
                .border_style(p.accent)
                .bg(p.panel)
                .fg(p.text),
            area,
        );
        let row = |n| Rect::new(area.x + 2, area.y + n, w - 4, 1);
        let limits = self.context.limits;
        f.render_widget(self.model.name.as_str().fg(p.accent).bold(), row(1));
        f.render_widget(
            format!(
                "{} / {} tokens",
                tokens(self.context.used),
                tokens(self.window)
            )
            .fg(p.text),
            row(2),
        );
        let price = limits
            .price_break
            .map(|v| format!("Higher rates above {} input tokens", tokens(v)))
            .unwrap_or_else(|| "No known pricing breakpoint".into());
        f.render_widget(price.fg(p.warn), row(3));
        if let Some(cap) = limits.max_input {
            f.render_widget(
                format!("Maximum input     {}", tokens(cap)).fg(p.muted),
                row(4),
            );
        }
        for (i, label) in ["Working budget", "Auto compact"].into_iter().enumerate() {
            let r = row(6 + i as u16);
            if i == 0 && d.api {
                f.render_widget("Working budget    API-managed".fg(p.muted), r);
                continue;
            }
            d.hits[i] = r;
            let default = if i == 0 {
                limits
                    .default_budget
                    .filter(|&n| n < d.values[1].parse().unwrap_or(limits.limit))
                    .map(tokens)
                    .unwrap_or_else(|| "full window".into())
            } else {
                tokens(limits.limit)
            };
            let value = if d.values[i].is_empty() {
                format!("default · {default}")
            } else {
                d.values[i].clone()
            };
            let line = format!(" {label:<16} {value}");
            f.render_widget(
                if i == d.focus {
                    line.bg(p.accent).fg(p.base)
                } else {
                    line.fg(p.text)
                },
                r,
            );
        }
        f.render_widget("Tab switch · Del reset · type tokens".fg(p.muted), row(9));
        let hint = if d.api {
            "API handles compaction"
        } else {
            "Advisory only · 0 uses full window"
        };
        f.render_widget(hint.fg(p.muted), row(10));
        f.render_widget(d.error.as_str().fg(p.error), row(11));
        let line = row(12);
        d.hits[2] = Rect { width: 16, ..line };
        d.hits[3] = Rect {
            x: line.x + 18,
            width: 14,
            ..line
        };
        f.render_widget(" Enter · Save ".bg(p.accent).fg(p.base).bold(), d.hits[2]);
        f.render_widget(" Esc · Cancel ".fg(p.text), d.hits[3]);
    }
}
