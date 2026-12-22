//! TUI-only history. The model transcript and ACP history never include patches.
use super::{Feed, feed::plain_patch};
use anyhow::Result;
use freehands::session::{
    Session,
    journal::{self, Role},
    undo::Rejection,
};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};
use tokio_util::sync::CancellationToken;

impl super::Ui {
    pub(super) async fn rejected(&mut self, s: &Session, event: Rejection) {
        let json = serde_json::to_string(&event).expect("rejection contains only strings");
        let saved = if let Some(diff) = &event.remaining {
            journal::record_diff(
                "revised_diff",
                s,
                json,
                diff.text.clone(),
                // Keep the single updated action usable even if persistence fails.
                diff.actions.clone(),
            )
            .await
            .map(|_| ())
        } else {
            s.journal("rejected", &json).await
        };
        self.feed.reject(event);
        if let Err(e) = saved {
            self.interaction.notify(format!(
                "Undone, but could not save status: {}",
                super::feed::clean(&e.to_string())
            ));
        }
    }
}

type Sample = (Option<f64>, Option<f64>);

// Resource records arrive in completion order, whereas tool_call and the
// journal are written in submission order. Join by output file, not by
// command text: parallel calls often run identical commands. Only retain
// pending samples, never the (potentially large) process trees.
fn samples<'a>(
    dir: &Path,
    stop: &'a CancellationToken,
) -> impl Iterator<Item = (String, Sample)> + 'a {
    #[derive(serde::Deserialize)]
    struct Event {
        kind: String,
        data: Data,
    }
    #[derive(serde::Deserialize)]
    struct Data {
        output_file: String,
        command: Option<String>,
        cpu: Option<f64>,
        ram: Option<f64>,
    }
    let path = dir.join("events.jsonl");
    let mut reader = path
        .symlink_metadata()
        .ok()
        .filter(|m| m.is_file())
        .and_then(|_| File::open(path).ok())
        .map(BufReader::new);
    let mut pending = HashMap::new();
    let mut line = Vec::new();
    std::iter::from_fn(move || {
        let input = reader.as_mut()?;
        while !stop.is_cancelled() {
            line.clear();
            let n = input
                .by_ref()
                .take((32 << 20) + 1)
                .read_until(b'\n', &mut line)
                .ok()?;
            if n == 0 || n > 32 << 20 {
                return None;
            }
            let Ok(Event { kind, data }) = serde_json::from_slice(&line) else {
                continue;
            };
            match kind.as_str() {
                "resources" => {
                    pending.insert(data.output_file, (data.cpu, data.ram));
                }
                "tool_call" => {
                    let sample = pending.remove(&data.output_file).unwrap_or_default();
                    if let Some(command) = data.command {
                        return Some((command, sample));
                    }
                }
                _ => (),
            }
        }
        None
    })
    .fuse()
}

pub(super) fn replay(
    feed: &mut Feed,
    dir: &Path,
    stop: &CancellationToken,
) -> Result<crate::ui::inspector::Archive> {
    let mut archive = crate::ui::inspector::Archive::default();
    let mut samples = samples(dir, stop).peekable();
    journal::replay_with_tools(dir, stop, |role, text, command, output, tool| match role {
        Role::Assistant => feed.markdown(text),
        Role::User => feed.user(text),
        Role::Tool => {
            let sample = samples
                .next_if(|(saved, _)| saved == command)
                .map(|(_, value)| value)
                .unwrap_or_default();
            archive.record(tool, command, output);
            feed.replay_tool(text, command, tool, output, sample);
        }
        Role::Other(name) if name == "git_update" => {
            if let Ok(update) = serde_json::from_str(text) {
                feed.git_update(update, dir);
            }
        }
        Role::Other(name) if matches!(name.as_str(), "diff" | "inline_diff" | "peer_diff") => {
            match journal::read_diff(dir, text) {
                Ok((summary, patch, saved)) => {
                    let patch = plain_patch(patch.into());
                    if name == "peer_diff" {
                        feed.peer_diff(summary.trim_end(), patch);
                    } else {
                        if name == "inline_diff" {
                            feed.inline_diff(patch);
                        } else {
                            feed.diff(summary.trim_end(), patch, false);
                        }
                        feed.checkpoints(saved);
                    }
                }
                Err(_) => feed.line("Saved diff unavailable"),
            }
        }
        Role::Other(name) if name == "revised_diff" => {
            if let Ok((json, patch, actions)) = journal::read_diff(dir, text)
                && let Ok(mut event) = serde_json::from_str::<Rejection>(&json)
            {
                event.remaining = Some(freehands::session::undo::Diff::new(patch.into(), actions));
                feed.reject(event);
            } else {
                feed.line("Saved diff revision unavailable");
            }
        }
        Role::Other(name) if name == "rejected" => {
            if let Ok(event) = serde_json::from_str(text) {
                feed.reject(event);
            }
        }
        Role::Other(_) => feed.line(text),
        _ => (),
    })?;
    feed.finish_tasks();
    Ok(archive)
}
