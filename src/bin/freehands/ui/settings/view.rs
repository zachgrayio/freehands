use super::{Editor, Focus, Hit, Install, Kind, Menu, clean, text};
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
        if matches!(page.focus, Focus::Install(..)) {
            page.draw_install(buf, p);
            return;
        }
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
        let state = if self.committing {
            "Applying…"
        } else if self.job.is_some() {
            if page.original.is_some() {
                "Checking providers…"
            } else {
                "Loading…"
            }
        } else if page.invalid.is_some() {
            "Check settings"
        } else if page.dirty()
            || matches!(page.focus, Focus::Providers(_) if page.providers != page.configured_providers())
        {
            "● Modified"
        } else {
            ""
        };
        Line::from(vec![" Settings  ".bold().fg(p.accent), state.fg(p.warn)]).render(title, buf);
        path.render(location, buf);
        let wide = actions.width >= 60;
        let button = |label: &str, hit: Hit, x: u16, buf: &mut Buffer| {
            let width = (label.width() as u16).min(actions.right().saturating_sub(x));
            let area = Rect::new(x, actions.y, width, actions.height);
            let disabled = self.committing
                || (self.job.is_some() && !matches!(hit, Hit::Cancel))
                || (matches!(hit, Hit::Apply)
                    && (page.original.is_none() || page.invalid.is_some()));
            let style = if disabled {
                Style::new().fg(p.muted).bg(p.panel)
            } else if matches!(hit, Hit::Apply) {
                Style::new().fg(p.base).bg(p.accent).bold()
            } else {
                Style::new().fg(p.text).bg(p.panel)
            };
            Span::styled(label, style).render(area, buf);
            (area, hit)
        };
        // Keep both primary actions visible, even when the JSON pane collapses.
        let apply = if wide { " Apply  Ctrl+S " } else { " Apply " };
        let cancel = if wide { " Cancel  Ctrl+D " } else { " Cancel " };
        let group = (apply.width() + cancel.width() + 1) as u16;
        let x = actions.right().saturating_sub(group).max(actions.x);
        page.hits.push(button(cancel, Hit::Cancel, x, buf));
        page.hits.push(button(
            apply,
            Hit::Apply,
            x + cancel.width() as u16 + 1,
            buf,
        ));
        let edit = if page.focus == Focus::Json {
            " Fields ⇥ "
        } else {
            " JSON ⇥ "
        };
        let mut left = actions.x;
        for (label, hit) in [(edit, Hit::Edit), (" Reset  Del ", Hit::Reset)] {
            if left + label.width() as u16 >= x
                || (page.focus == Focus::Json && matches!(hit, Hit::Reset))
            {
                break;
            }
            page.hits.push(button(label, hit, left, buf));
            left += label.width() as u16 + 1;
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
                " [Done]".fg(p.good).render(apply, buf);
                "[Back]".fg(p.muted).render(cancel, buf);
                page.hits.extend([(apply, Hit::Done), (cancel, Hit::Back)]);
                "Enter done · Esc back"
            }
            Focus::Providers(_) => {
                let [desc, buttons] =
                    Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(help);
                let hint = if page.scope == super::Scope::Live {
                    "Enable only trusted workers. Disabled notebooks lose bindings and drafts."
                } else {
                    "Only enable workers you trust. Delete restores the bundled providers."
                };
                Line::raw(hint).fg(p.muted).render(desc, buf);
                let [apply, cancel, count] = Layout::horizontal([
                    Constraint::Length(9),
                    Constraint::Length(9),
                    Constraint::Fill(1),
                ])
                .areas(buttons);
                " [Done]".fg(p.good).render(apply, buf);
                " [Back]".fg(p.muted).render(cancel, buf);
                Line::raw(format!("  {} enabled", page.providers.len()))
                    .fg(p.accent)
                    .render(count, buf);
                page.hits.extend([(apply, Hit::Done), (cancel, Hit::Back)]);
                "↑↓ move · Space toggle · Del reset · Enter done · Esc back"
            }
            Focus::Confirm => {
                "Discard changes?".bold().fg(p.warn).render(help, buf);
                "Enter discard · Esc keep editing"
            }
            Focus::Json => {
                "Edit JSON · Tab to return to fields · Ctrl+A select all · Ctrl+U undo"
                    .fg(p.muted)
                    .render(help, buf);
                "Ctrl+S apply · Ctrl+D cancel"
            }
            _ => {
                let desc = field.spec["description"].as_str().unwrap_or_default();
                let label = format!("{}  {}", clean(&field.path.join(" › ")), desc);
                Paragraph::new(label)
                    .fg(p.muted)
                    .wrap(Wrap { trim: false })
                    .render(help, buf);
                if matches!(page.focus, Focus::Choice(_)) {
                    "↑↓ choose · Enter done · Esc back"
                } else {
                    "↑↓ move · Enter edit · Tab JSON · Ctrl+S apply · Esc close"
                }
            }
        };
        let (s, color) = if self.committing {
            ("Applying settings…", p.muted)
        } else if self.job.is_some() {
            ("Checking providers… · Esc cancel", p.muted)
        } else if page.focus == Focus::Confirm {
            (hint, p.warn)
        } else if !page.message.is_empty() {
            (page.message.as_str(), p.warn)
        } else if let Some(e) = &page.invalid {
            (e.as_str(), p.error)
        } else if (page.providers_changed() || matches!(page.focus, Focus::Providers(_)))
            && page.scope == super::Scope::Pinned
        {
            (
                "Launch override active · Apply changes defaults only",
                p.warn,
            )
        } else if page.providers_changed()
            && page.scope == super::Scope::Live
            && matches!(page.focus, Focus::Form | Focus::Json)
        {
            (
                "Disabled notebooks lose bindings and drafts when this session is idle",
                p.warn,
            )
        } else {
            (hint, p.muted)
        };
        Line::from(s).fg(color).render(status, buf);
    }
}

impl Editor {
    fn draw_install(&mut self, buf: &mut Buffer, p: Palette) {
        let Focus::Install(index, ref state) = self.focus else {
            return;
        };
        let provider = &self.pending[index];
        let name = clean(&provider.label);
        let area = buf.area;
        let width = area.width.min(68);
        let (title, detail, color) = match state {
            Install::Confirm(_) => (
                format!("Install {name} via mise?"),
                format!(
                    "Downloads locked tools and runs the worker as your user.\n{}",
                    clean(&provider.directory.display().to_string())
                ),
                p.warn,
            ),
            Install::Running(start) => (
                format!(
                    "{} Installing {name}…",
                    crate::ui::chat::spinner(start.elapsed())
                ),
                String::new(),
                p.accent,
            ),
            Install::Failed => (
                format!("Could not install {name}"),
                self.message.clone(),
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
            || (matches!(state, Install::Confirm(_)) && height > usize::from(area.height))
        {
            let hint = if matches!(state, Install::Running(_)) {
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
            Install::Confirm(yes) => {
                button(" No · N ", Hit::Back, !yes, 11);
                button(" Yes · Y ", Hit::Install, *yes, 0);
            }
            Install::Running(_) => button(" Cancel · Esc ", Hit::Cancel, true, 0),
            Install::Failed => button(" Back · Esc ", Hit::Back, true, 0),
        }
    }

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
                let origin = if self.pending.iter().any(|p| p.mode == *mode) {
                    " · install with mise"
                } else if super::ToolMode::bundled().any(|m| m == *mode) {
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
            let width = if self.fields[self.selected].path == ["tool"] {
                area.width
            } else {
                area.width.min(24)
            };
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
                let suffix = if self.fields[self.selected].path == ["tool"]
                    && self.pending.iter().any(|p| item == p.mode.name())
                {
                    " · install with mise"
                } else {
                    ""
                };
                Line::from(format!(
                    " {} {}{suffix}",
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
