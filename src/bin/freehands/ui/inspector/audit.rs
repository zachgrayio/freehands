//! Local session journal only. Never stat or open a reported destination.
use super::{Inspector, Page, Row, data::records, transcript::text};
use crossterm::event::{Event, KeyCode as Key, KeyModifiers as Mod};
use std::path::Path;

pub(super) fn load(dir: &Path, cwd: &Path) -> anyhow::Result<Page> {
    let mut page = Page::default();
    let mut writes = 0;
    let mut partial = false;
    records(dir, "events.jsonl", |event| {
        let data = &event["data"];
        let kind = text(&event, "kind");
        if !matches!(kind, "filesystem_activity" | "filesystem_coverage") {
            return;
        }
        partial |= data["incomplete"] == true;
        if kind != "filesystem_activity" {
            return;
        }
        let time = event["ts"]
            .as_i64()
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        let mut push = |path: &str, operation: &str, helper: bool| {
            let file = Path::new(path);
            if !file.is_absolute() || file.starts_with(cwd) || path.len() > 4096 {
                return;
            }
            let name = file.file_name().and_then(|s| s.to_str()).unwrap_or(path);
            let source = if helper {
                writes += 1;
                format!("Helper write · {}", text(data, "provider"))
            } else {
                format!("Observed {operation} · unattributed")
            };
            let label = if helper { "Write" } else { "Seen" };
            let body = format!(
                "{source}\n{time}\n\n{}",
                path.replace('\n', "\\n").replace('\r', "\\r")
            );
            let mut row = Row::new(format!("{label}  {name}"), body);
            row.key = format!("{label} {}", row.body).to_lowercase();
            page.rows.push(row);
        };
        match text(data, "source") {
            "helper" => {
                if let Some(paths) = data["paths"].as_array() {
                    for path in paths.iter().filter_map(|v| v.as_str()) {
                        push(path, "write", true);
                    }
                }
            }
            "observed" => {
                if let Some(paths) = data["paths"].as_object() {
                    for (name, op) in paths {
                        push(name, op.as_str().unwrap_or("change"), false);
                    }
                }
            }
            _ => (),
        }
    })?;
    page.rows.reverse();
    let seen = page.rows.len() - writes;
    let coverage = if partial { " · gaps reported" } else { "" };
    page.title =
        format!("Audit · Outside workspace · Helper writes: {writes} · Observed: {seen}{coverage}");
    Ok(page)
}

impl Page {
    pub(super) fn filter_audit(&mut self, query: &str) {
        let query = query.to_lowercase();
        self.matches = (!query.is_empty()).then(|| {
            self.rows
                .iter()
                .enumerate()
                .filter_map(|(i, r)| r.key.contains(&query).then_some(i))
                .collect()
        });
    }
}

impl Inspector {
    pub(super) fn audit_input(&mut self, event: &Event) -> bool {
        match event {
            Event::Key(k) if !k.modifiers.intersects(Mod::CONTROL | Mod::ALT | Mod::SUPER) => {
                match k.code {
                    Key::Char(ch) if !ch.is_control() => self.query.push(ch),
                    Key::Backspace => {
                        self.query.pop();
                    }
                    Key::Esc if !self.query.is_empty() => self.query.clear(),
                    _ => return false,
                }
            }
            Event::Paste(text) => self.query.extend(text.chars().filter(|c| !c.is_control())),
            _ => return false,
        }
        self.page.filter_audit(&self.query);
        self.selected = 0;
        self.scroll = 0;
        self.notice.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{host::Tab, shared::theme::Theme};
    use serde_json::json;

    #[tokio::test]
    async fn outside_only_search_keeps_evidence_separate_and_refreshes() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let cwd = dir.path().join("repo");
        let sibling = dir.path().join("repo-two").join("π.rs");
        let events = [
            json!({"kind":"filesystem_coverage", "data":{"incomplete":true}}),
            json!({"kind":"filesystem_activity", "data":{"source":"helper", "provider":"blood", "paths":[cwd.join("inside"),"relative",sibling]}}),
            json!({"kind":"filesystem_activity", "data":{"source":"observed", "paths":{(sibling.to_string_lossy()):"delete"}}}),
        ];
        let mut log = events.iter().map(|v| format!("{v}\n")).collect::<String>();
        log.push('{'); // partially appended event during a turn
        std::fs::write(dir.path().join("events.jsonl"), log)?;
        let mut view = Inspector::default();
        view.open(Tab::Audit, false);
        view.page = load(dir.path(), &cwd)?;
        assert_eq!(view.page.len(), 2);
        assert!(view.page.title.contains("gaps reported"));
        assert!(
            view.page
                .row(0)
                .expect("observation")
                .body
                .contains("unattributed")
        );
        view.input(Event::Paste("BlOoD".into()));
        assert_eq!(view.page.len(), 1);
        assert!(view.page.row(0).expect("write").body.contains("π.rs"));
        let next = load(dir.path(), &cwd)?;
        view.loading.spawn(async { Ok(next) });
        view.loaded().await;
        assert_eq!(view.page.len(), 1);
        view.input(Event::Key(Key::Char('z').into()));
        assert_eq!(view.page.len(), 0);
        view.draw((45, 8), Theme::default().palette());
        assert!(view.input(Event::Key(Key::Esc.into())).is_none());
        assert_eq!(view.page.len(), 2);
        assert!(matches!(
            view.input(Event::Key(Key::Esc.into())),
            Some(super::super::Intent::Chat)
        ));
        Ok(())
    }
}
