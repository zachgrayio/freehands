//! TUI-only history. The model transcript and ACP history never include patches.
use super::{Feed, feed::plain_patch};
use anyhow::Result;
use freehands::session::{
    Session,
    journal::{self, Role},
    undo::Rejection,
};
use std::path::Path;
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

pub(super) fn replay(feed: &mut Feed, dir: &Path, stop: &CancellationToken) -> Result<()> {
    journal::replay_with_tools(dir, stop, |role, text, command, output, tool| match role {
        Role::Assistant => feed.markdown(text),
        Role::User => feed.user(text),
        Role::Tool => {
            feed.start_tool(String::new(), text, command, tool, None);
            feed.tool_result(text, output);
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
    })
}
