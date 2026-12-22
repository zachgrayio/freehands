use super::{Editor, Focus, Hit, Kind, Menu, clean, text};
use crate::ui::shared::{
    composer::{composer_border, style_composer},
    theme::Palette,
};
use ratatui::{
    prelude::*,
    widgets::{Clear, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

impl Menu {
    pub fn draw(&mut self, buf: &mut Buffer, p: Palette) {
        let Some(page) = &mut self.page else { return };
        let area = buf.area;
        buf.set_style(area, Style::new().fg(p.text).bg(p.base));
        page.hits.clear();
        let path = clean(&page.home.join("config.json").display().to_string());
        let path = Paragraph::new(path).wrap(Wrap { trim: false }).fg(p.code);
        let height = path.line_count(area.width).min(4) as u16;
        let [title, location, actions, body, help, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(height),
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .areas(area);
        let state = if self.job.is_some() {
            if page.original.is_some() {
                "Saving…"
            } else {
                "Loading…"
            }
        } else if page.dirty() {
            "● Unsaved"
        } else {
            ""
        };
        Line::from(vec![
            " Global settings  ".bold().fg(p.accent),
            state.fg(p.warn),
        ])
        .render(title, buf);
        path.render(location, buf);
        let edit = if page.focus == Focus::Json {
            " Fields ⇥ "
        } else {
            " Edit JSON ⇥ "
        };
        let mut x = actions.x;
        for (label, hit) in [
            (" Save ^S ", Hit::Save),
            (" Discard ^D ", Hit::Discard),
            (edit, Hit::Edit),
            (" Reset Del ", Hit::Reset),
        ] {
            let width = (label.width() as u16).min(actions.right().saturating_sub(x));
            if width == 0 {
                break;
            }
            let button = Rect::new(x, actions.y, width, actions.height);
            page.hits.push((button, hit));
            let style = if matches!(hit, Hit::Save) {
                Style::new().fg(p.base).bg(p.accent).bold()
            } else {
                Style::new().fg(p.text).bg(p.panel)
            };
            Span::styled(label, style).render(button, buf);
            x += width + 1;
        }
        if page.original.is_none() {
            Paragraph::new(page.message.as_str())
                .fg(p.error)
                .wrap(Wrap { trim: false })
                .render(body, buf);
            Line::from("Esc close").render(status, buf);
            return;
        }
        let raw = page.focus == Focus::Json;
        let [left, right] = if body.width >= 88 {
            Layout::horizontal([Constraint::Percentage(50), Constraint::Fill(1)]).areas(body)
        } else if raw {
            [Rect::default(), body]
        } else {
            [body, Rect::default()]
        };
        let panel = |r: Rect, active: bool, title: &str, b: &mut Buffer| {
            let block = composer_border(p)
                .border_style(if active { p.accent } else { p.edge })
                .title(title);
            let inner = block.inner(r);
            block.render(r, b);
            inner
        };
        page.form = panel(
            left,
            !raw,
            &format!(" Fields · {} / {} ", page.selected + 1, page.fields.len()),
            buf,
        );
        page.json = panel(
            right,
            raw,
            if raw {
                " JSON · editing "
            } else {
                " JSON · preview "
            },
            buf,
        );
        if !page.form.is_empty() {
            page.draw_fields(buf, p);
        }
        if !page.json.is_empty() {
            page.draw_json(buf, p);
        }
        let field = &page.fields[page.selected];
        let hint = match page.focus {
            Focus::Entry => {
                let [label, input] =
                    Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(help);
                let what = match field.kind {
                    Kind::Map => "New key",
                    Kind::Integer => "Integer",
                    Kind::Number => "Number",
                    Kind::Json => "JSON",
                    _ => "Text",
                };
                Line::from(format!("{what} · {}", clean(&field.path.join(" › "))))
                    .fg(p.accent)
                    .render(label, buf);
                let [area, apply, cancel] = Layout::horizontal([
                    Constraint::Min(1),
                    Constraint::Length(9),
                    Constraint::Length(8),
                ])
                .areas(input);
                buf.set_style(area, Style::new().bg(p.panel));
                style_composer(&mut page.entry, p, false);
                (&page.entry).render(area, buf);
                " [Apply]".fg(p.good).render(apply, buf);
                "[Cancel]".fg(p.muted).render(cancel, buf);
                page.hits
                    .extend([(apply, Hit::Apply), (cancel, Hit::Cancel)]);
                "Enter apply · Esc cancel"
            }
            Focus::Providers(_) => {
                let [desc, buttons] =
                    Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(help);
                Line::raw("Auto providers · Only enable workers you trust. Delete restores bundled defaults.")
                    .fg(p.muted).render(desc, buf);
                let [apply, cancel, count] = Layout::horizontal([
                    Constraint::Length(9),
                    Constraint::Length(9),
                    Constraint::Fill(1),
                ])
                .areas(buttons);
                " [Apply]".fg(p.good).render(apply, buf);
                " [Cancel]".fg(p.muted).render(cancel, buf);
                Line::raw(format!("  {} enabled", page.providers.len()))
                    .fg(p.accent)
                    .render(count, buf);
                page.hits
                    .extend([(apply, Hit::Apply), (cancel, Hit::Cancel)]);
                "↑↓ move · Space toggle · Enter apply · Esc cancel · Ctrl+S save"
            }
            Focus::Confirm => {
                "Discard unsaved changes?"
                    .bold()
                    .fg(p.warn)
                    .render(help, buf);
                "Enter discard · Esc keep editing"
            }
            Focus::Json => {
                "Edit JSON · Tab to return to fields · Ctrl+A select all · Ctrl+U undo"
                    .fg(p.muted)
                    .render(help, buf);
                "Ctrl+S save · Ctrl+D discard"
            }
            _ => {
                let desc = field.spec["description"].as_str().unwrap_or_default();
                let label = format!("{}  {}", clean(&field.path.join(" › ")), desc);
                Paragraph::new(label)
                    .fg(p.muted)
                    .wrap(Wrap { trim: false })
                    .render(help, buf);
                if matches!(page.focus, Focus::Choice(_)) {
                    "↑↓ choose · Enter apply · Esc cancel"
                } else {
                    "↑↓ move · Enter edit · Tab JSON · Esc close · Restart to apply all defaults"
                }
            }
        };
        let (s, color) = if page.focus == Focus::Confirm {
            (hint, p.warn)
        } else if !page.message.is_empty() {
            (page.message.as_str(), p.warn)
        } else if let Some(e) = &page.invalid {
            (e.as_str(), p.error)
        } else {
            (hint, p.muted)
        };
        Line::from(s).fg(color).render(status, buf);
    }
}

impl Editor {
    fn draw_fields(&mut self, buf: &mut Buffer, p: Palette) {
        let area = self.form;
        let height = usize::from(area.height);
        self.top = self
            .top
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(height));
        for (i, f) in self.fields.iter().enumerate().skip(self.top).take(height) {
            let y = area.y + (i - self.top) as u16;
            let row = Rect::new(area.x, y, area.width, 1);
            self.hits.push((row, Hit::Row(i)));
            let current = f.value(&self.data);
            let label = match f.kind {
                Kind::Map => "+ Add".to_owned(),
                Kind::Providers => {
                    if current.is_none_or(serde_json::Value::is_null) {
                        "Bundled ▾".into()
                    } else {
                        format!("{} enabled ▾", self.configured_providers().len())
                    }
                }
                Kind::Group => "".to_owned(),
                _ => {
                    let mut value = match current {
                        Some(v) => clean(&text(v)).replace(['\n', '\t'], " "),
                        None if !f.spec["default"].is_null() => {
                            format!("{} (default)", text(&f.spec["default"]))
                        }
                        None if f.required => "required".into(),
                        None => "default".into(),
                    };
                    if matches!(f.kind, Kind::Choice(_)) {
                        value.push_str(" ▾");
                    }
                    value
                }
            };
            let chosen = i == self.selected;
            let style = if chosen {
                Style::new().fg(p.base).bg(p.accent)
            } else {
                Style::new().fg(p.text)
            };
            buf.set_style(row, style);
            let indent = "  ".repeat(f.path.len() - 1);
            let name = format!(" {indent}{}", clean(f.name()));
            let value_width = (label.width() as u16).min(area.width / 2);
            let [key, value] =
                Layout::horizontal([Constraint::Fill(1), Constraint::Length(value_width)])
                    .areas(row);
            let group = matches!(f.kind, Kind::Group | Kind::Map);
            Span::styled(name, if group { style.bold() } else { style }).render(key, buf);
            let color = if chosen {
                p.base
            } else if current.is_some() || group {
                p.code
            } else {
                p.muted
            };
            Line::from(label)
                .right_aligned()
                .fg(color)
                .render(value, buf);
        }
        if let Focus::Providers(index) = self.focus {
            let n = self.plugins.len().min(height);
            let start = area.y + (self.selected - self.top + 1).min(height - n) as u16;
            let width = area.width;
            let top = (index + 1).saturating_sub(n);
            for (i, mode) in self.plugins.iter().enumerate().skip(top).take(n) {
                let row = Rect::new(area.right() - width, start + (i - top) as u16, width, 1);
                self.hits.push((row, Hit::Option(i)));
                Clear.render(row, buf);
                let order = self.providers.iter().position(|m| m == mode);
                let enabled = order.is_some();
                let style = if i == index {
                    Style::new().bg(p.accent).fg(p.base).bold()
                } else {
                    Style::new()
                        .bg(p.panel)
                        .fg(if enabled { p.good } else { p.text })
                };
                buf.set_style(row, style);
                let check = if enabled { "[x]" } else { "[ ]" };
                let origin = if super::ToolMode::bundled().any(|m| m == *mode) {
                    ""
                } else {
                    " · custom"
                };
                let label = format!("   {check} {}{origin}", mode.name());
                let room = label.width() + 10 < usize::from(width);
                Line::raw(label).render(row, buf);
                if room && let Some(n) = order {
                    Line::raw(format!("Tab {}  ", n + 1))
                        .right_aligned()
                        .render(row, buf);
                }
            }
        }
        if let Focus::Choice(index) = self.focus
            && let Kind::Choice(items) = &self.fields[self.selected].kind
        {
            let n = items.len().min(height);
            let start = area.y + (self.selected - self.top + 1).min(height - n) as u16;
            let width = area.width.min(24);
            for (offset, (i, item)) in items
                .iter()
                .enumerate()
                .skip((index + 1).saturating_sub(n))
                .take(n)
                .enumerate()
            {
                let row = Rect::new(area.right() - width, start + offset as u16, width, 1);
                self.hits.push((row, Hit::Option(i)));
                Clear.render(row, buf);
                let style = if i == index {
                    Style::new().bg(p.accent).fg(p.base)
                } else {
                    Style::new().bg(p.panel).fg(p.text)
                };
                buf.set_style(row, style);
                Line::from(format!(
                    " {} {}",
                    if i == index { "›" } else { " " },
                    text(item)
                ))
                .render(row, buf);
            }
        }
    }
    fn draw_json(&mut self, buf: &mut Buffer, p: Palette) {
        self.hits.push((self.json, Hit::Json));
        style_composer(&mut self.raw, p, self.focus != Focus::Json);
        (&self.raw).render(self.json, buf);
        // Keep TextArea's cursor, selection and scrolling. Tint only visible text.
        let (top, left) = self.raw.scroll_offset();
        let mut byte = 0;
        for (i, line) in self
            .raw
            .lines()
            .iter()
            .enumerate()
            .take(usize::from(top) + usize::from(self.json.height))
        {
            if i >= usize::from(top) {
                let y = self.json.y + (i - usize::from(top)) as u16;
                let mut x = 0;
                for (off, ch) in line.char_indices() {
                    if x >= usize::from(left) + usize::from(self.json.width) {
                        break;
                    }
                    if x >= usize::from(left) {
                        let cell = &mut buf[(self.json.x + (x - usize::from(left)) as u16, y)];
                        if cell.bg != p.accent {
                            cell.set_fg(self.syntax.foreground(byte + off, p));
                        }
                    }
                    x += if ch == '\t' {
                        self.raw.tab_length() as usize
                    } else {
                        unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)
                    };
                }
            }
            byte += line.len() + 1;
        }
    }
}
