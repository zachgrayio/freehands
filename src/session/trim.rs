//! Shorten old tool outputs when the provider must reread the history anyway.
use super::{Mode, Session, compaction};
use crate::storage::replace;
use anyhow::Result;
use serde_json::Value;
use std::{
    fmt::Write as _,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX: usize = 2000;
const HEAD: usize = 800;
const TAIL: usize = 400;
/// Below this, losing detail is not worth the saving.
const MIN_SAVING: usize = 40_000;

pub(crate) struct Trimmed {
    pub archive: PathBuf,
    pub outputs: usize,
    pub tokens: u64,
}

/// An archived edit that still has to be adopted.
pub(crate) struct Trim {
    base: Arc<Vec<Value>>,
    edit: Edit,
    path: PathBuf,
}

struct Edit {
    items: Vec<Value>,
    archive: String,
    outputs: usize,
    chars: usize,
}

fn plan(items: &[Value], saved: usize, keep: u64, path: &Path) -> Option<Edit> {
    // Leave the newest work intact, by the same measure as compaction.
    let mut recent = 0;
    let old = items
        .iter()
        .rposition(|v| {
            recent += compaction::tokens(std::slice::from_ref(v));
            recent > keep
        })
        .map_or(0, |i| i + 1)
        .min(saved);
    let mut edit = Edit {
        items: Vec::new(),
        archive: String::new(),
        outputs: 0,
        chars: 0,
    };
    let mut line = 1;
    let mut replaced = vec![];
    for (i, item) in items[..old].iter().enumerate() {
        let Some(text) = item["output"]
            .as_str()
            .filter(|_| item["type"] == "function_call_output")
        else {
            continue;
        };
        let count = text.chars().count();
        if count <= MAX {
            continue;
        }
        let at = |n| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
        let (head, tail) = (&text[..at(HEAD)], &text[at(count - TAIL)..]);
        let lines = text.lines().count();
        // A long result is already a preview. Keep its pointer to the full file.
        let preview = path
            .parent()
            .map(|dir| format!("truncated; full output: {}", dir.display()))
            .and_then(|link| {
                text.lines()
                    .find(|l| l.starts_with('[') && l.len() < 500 && l.contains(&link))
            })
            .map(|l| format!("\n{l}"))
            .unwrap_or_default();
        let _ = writeln!(edit.archive, "== {}", item["call_id"]);
        edit.archive.push_str(text);
        if !text.ends_with('\n') {
            edit.archive.push('\n');
        }
        // Forks relocate this exact "truncated; full output: " form.
        let short = format!(
            "{head}\n[{} chars truncated; full output: {} lines {}-{}]{preview}\n{tail}",
            count - HEAD - TAIL,
            path.display(),
            line + 1,
            line + lines,
        );
        line += lines + 1;
        edit.outputs += 1;
        edit.chars += count.saturating_sub(short.chars().count());
        replaced.push((i, short));
    }
    if edit.chars < MIN_SAVING {
        return None;
    }
    edit.items = items[..saved].to_vec();
    for (i, short) in replaced {
        edit.items[i]["output"] = short.into();
    }
    Some(edit)
}

impl Session {
    /// Shorten old tool outputs, keeping the last `keep` tokens intact, and
    /// archive the originals. Nothing changes until `commit_trim`.
    pub(crate) async fn plan_trim(&self, keep: u64) -> Result<Option<Trim>> {
        if self.meta.mode == Mode::Api {
            return Ok(None);
        }
        let base = Arc::clone(&self.transcript.items);
        let items = Arc::clone(&base);
        let saved = self.transcript.saved_len;
        let path = self
            .dir
            .join(format!("outputs/trim-{}.txt", uuid::Uuid::new_v4()));
        let archive = path.clone();
        let Some(mut edit) =
            crate::runtime::cpu(move || plan(&items, saved, keep, &archive)).await?
        else {
            return Ok(None);
        };
        let archive = path.clone();
        let text = std::mem::take(&mut edit.archive);
        tokio::task::spawn_blocking(move || {
            replace(&archive, |f| Ok(f.write_all(text.as_bytes())?))
        })
        .await??;
        Ok(Some(Trim { base, edit, path }))
    }

    /// Adopt a planned trim unless the transcript changed in the meantime.
    /// The provider can still reject the edit and restore the original.
    pub(crate) fn commit_trim(&mut self, trim: Trim) -> Option<Trimmed> {
        let Trim { base, edit, path } = trim;
        if !Arc::ptr_eq(&base, &self.transcript.items) {
            // Nothing refers to the archive yet.
            let _ = std::fs::remove_file(path);
            return None;
        }
        drop(base);
        self.transcript.adopt(edit.items);
        self.meta.compaction_usage = None;
        Some(Trimmed {
            archive: path,
            outputs: edit.outputs,
            tokens: (edit.chars as u64).div_ceil(4),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{message, tool_output};

    #[test]
    fn old_long_outputs_shrink_and_point_to_their_archived_lines() {
        let long = |tag: &str| format!("{tag} é\n").repeat(6000);
        let items = vec![
            message("user", "x".repeat(50_000)),
            tool_output("a", long("first")),
            tool_output("b", "short"),
            tool_output("c", long("second")),
            tool_output("d", long("recent")),
        ];
        let path = Path::new("/s/outputs/trim.txt");
        let edit = plan(&items, items.len(), 15_000, path).expect("trim");
        assert_eq!(edit.outputs, 2);
        for i in [0, 2, 4] {
            assert_eq!(edit.items[i], items[i]);
        }
        for (i, tag) in [(1, "first"), (3, "second")] {
            let text = edit.items[i]["output"].as_str().expect("text");
            assert!(text.chars().count() < MAX && text.starts_with(tag));
            let range = text
                .split_once("truncated; full output: /s/outputs/trim.txt lines ")
                .and_then(|(_, rest)| rest.split_once(']'))
                .and_then(|(range, _)| range.split_once('-'))
                .expect("pointer");
            let (from, to): (usize, usize) =
                (range.0.parse().expect("from"), range.1.parse().expect("to"));
            let lines: Vec<_> = edit.archive.lines().collect();
            assert_eq!(
                format!("{}\n", lines[from - 1..to].join("\n")),
                items[i]["output"].as_str().expect("text")
            );
        }
        // A preview keeps its pointer to the complete file.
        let link = "[99 chars truncated; full output: /s/outputs/t001_c0.txt]";
        let shown = format!("{}\n{link}\n{}", long("head"), long("tail"));
        let edit2 = plan(&[tool_output("p", shown)], 1, 0, path).expect("trim");
        let text = edit2.items[0]["output"].as_str().expect("text");
        assert!(text.contains(link) && text.contains("trim.txt lines 2-"));
        // A second pass has nothing left to do.
        assert!(plan(&edit.items, items.len(), 15_000, path).is_none());
        // Unsaved items belong to the current turn.
        assert!(plan(&items, 1, 15_000, path).is_none());
        // Nor is a small saving worth the lost detail.
        assert!(plan(&items[2..], 3, 0, path).is_some());
        assert!(plan(&[tool_output("a", "x".repeat(9000))], 1, 0, path).is_none());
    }

    #[tokio::test]
    async fn an_external_edit_during_a_trim_wins() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (model, effort) = ("m".into(), "low".into());
        let mut s = Session::open(dir.path(), dir.path(), Mode::Local, model, effort, None)?;
        s.push(message("user", "go"));
        s.push(serde_json::json!({
            "type": "function_call", "name": "bash", "call_id": "c", "arguments": "{}"
        }));
        s.push(tool_output("c", "x".repeat(90_000)));
        s.save().await?;
        let trim = s.plan_trim(0).await?.expect("trim");
        let archive = trim.path.clone();
        assert!(archive.exists());
        let edited = vec![message("user", "edited")];
        crate::atomic(&s.dir.join("transcript.json"), &edited)?;
        assert!(s.edits().await?.is_some());
        assert!(s.commit_trim(trim).is_none());
        assert_eq!(s.items(), edited);
        assert!(!archive.exists());
        Ok(())
    }
}
