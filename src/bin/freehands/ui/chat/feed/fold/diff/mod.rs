//! File disclosures share one plain patch. Only expanded files need wrap offsets.
mod draw;
mod layout;

use freehands::session::undo::{Checkpoints, Rejection, Restore};
use ratatui::prelude::*;
use std::{ops::Range, sync::Arc};

// Notices occupy a row too, but must not inflate the local file count.
const PREVIEW_FILES: usize = 3;

pub(super) struct Diff {
    pub(super) inline: bool,
    peer: bool,
    git: bool,
    pending: Option<Box<(freehands::session::undo::GitUpdate, std::path::PathBuf)>>,
    turn: Option<String>,
    files: Vec<File>,
    total: Counts,
    notices: usize,
    other_row: Option<usize>,
    rejected: usize,
    // Independent of each file disclosure so hiding the list preserves review state.
    list_open: bool,
}

#[derive(Default)]
struct File {
    patch: Arc<String>,
    private: Option<Box<PrivateBody>>,
    name: Range<usize>,
    body: Range<usize>,
    counts: Option<Counts>,
    notice: Option<Notice>,
    other: bool,
    row: usize,
    open: bool,
    more: bool,
    starts: Vec<usize>,
    action: Option<Action>,
}

// These never enter the shared patch, even after expansion.
enum PrivateBody {
    Pending(Arc<str>, Arc<str>),
    Expanded(String),
}

pub(in crate::ui::chat::feed) enum Action {
    Undo(Restore),
    Rejected,
}

impl Action {
    fn label(&self) -> &'static str {
        match self {
            Self::Undo(r) if r.local_only() => "Undo ours",
            Self::Undo(_) => "Undo",
            Self::Rejected => "Rejected",
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Counts {
    plus: usize,
    minus: usize,
}

// Workspace headers end in counts. Split from the right for paths with spaces.
fn header(line: &str) -> Option<(&str, Counts)> {
    if !["M ", "A ", "D ", "T "].iter().any(|s| line.starts_with(s)) {
        return None;
    }
    let (rest, minus) = line.rsplit_once(" -")?;
    let (name, plus) = rest.rsplit_once(" +")?;
    Some((
        name,
        Counts {
            plus: plus.parse().ok()?,
            minus: minus.parse().ok()?,
        },
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Notice {
    Peer,
    Caution,
}

impl Notice {
    fn parse(line: &str) -> Option<Self> {
        if let Some((id, _)) = line
            .strip_prefix("Peer ")
            .and_then(|s| s.split_once(" edited "))
            && id.len() == 8
            && id.bytes().all(|c| c.is_ascii_hexdigit())
        {
            Some(Self::Peer)
        } else if ["Shared: ", "Unknown: ", "External: ", "Ignored: "]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        {
            Some(Self::Caution)
        } else {
            None
        }
    }
}

impl Diff {
    // A workspace snapshot can contain both local edits and independent peer notices.
    pub(super) fn peer_notices(&self) -> impl Iterator<Item = &str> {
        self.files
            .iter()
            .filter(|file| file.notice == Some(Notice::Peer))
            .map(File::name)
    }

    pub(super) fn new(patch: Arc<String>, inline: bool, open: bool) -> Self {
        let mut files = Vec::<File>::new();
        let mut pos = 0;
        for line in patch.split_inclusive('\n') {
            let trimmed = line.trim_end();
            let notice = Notice::parse(trimmed);
            // Saved patches from earlier builds included this redundant suffix.
            let title = if notice == Some(Notice::Caution) {
                trimmed.strip_suffix(" · not undoable").unwrap_or(trimmed)
            } else {
                trimmed
            };
            let parsed = header(trimmed)
                .map(|(name, counts)| (name, Some(counts)))
                .or_else(|| notice.map(|_| (title, None)));
            if let Some((name, counts)) = parsed {
                if let Some(prev) = files.last_mut() {
                    prev.body.end = pos;
                }
                // The journal can prefix a local patch with a separate ownership
                // notice. Only combine adjacent records for the exact same path.
                let annotated = counts.is_some()
                    && files.last().is_some_and(|prev| {
                        prev.notice == Some(Notice::Caution)
                            && prev.body.is_empty()
                            && prev.other
                            && prev.name() == &name[2..]
                    });
                if annotated {
                    files.pop();
                }
                let other_name = ["Shared: ", "Unknown: ", "External: "]
                    .iter()
                    .find_map(|prefix| name.strip_prefix(prefix));
                files.push(File {
                    other: annotated || other_name.is_some(),
                    patch: patch.clone(),
                    name: pos + name.len() - other_name.unwrap_or(name).len()..pos + name.len(),
                    body: pos + line.len()..patch.len(),
                    counts,
                    notice,
                    ..Default::default()
                });
            } else if files.is_empty() {
                // /diff git and unrecognized patches: preserve every byte as a single disclosure.
                files.push(File {
                    patch: patch.clone(),
                    body: 0..patch.len(),
                    ..Default::default()
                });
                break;
            }
            pos += line.len();
        }
        if files.iter().any(|file| file.other) {
            files = combine_command_patches(files);
            files.sort_by_key(|file| file.other);
        }
        // Even /diff should first reveal a list, not every body in a large patch.
        if open && files.len() <= PREVIEW_FILES {
            for file in &mut files {
                file.open = file.notice.is_none();
            }
        }
        Self {
            list_open: false,
            other_row: None,
            git: false,
            pending: None,
            peer: !files.is_empty() && files.iter().all(|f| f.notice == Some(Notice::Peer)),
            notices: files.iter().filter(|f| f.notice.is_some()).count(),
            total: Counts::sum(&files),
            files,
            inline,
            turn: None,
            rejected: 0,
        }
    }
    pub(super) fn peer(patch: Arc<String>) -> Self {
        Self {
            peer: true,
            ..Self::new(patch, false, false)
        }
    }
    pub(super) fn git(update: freehands::session::undo::GitUpdate, dir: &std::path::Path) -> Self {
        Self {
            pending: Some(Box::new((update, dir.to_owned()))),
            ..Self::git_message("Loading Git changes…")
        }
    }
    fn git_message(message: &str) -> Self {
        let mut diff = Self::peer(message.to_owned().into());
        diff.git = true;
        diff.files[0].notice = Some(Notice::Peer);
        diff.files[0].name = 0..message.len();
        diff.notices = 1;
        diff
    }
    pub(super) fn pending_git(
        &mut self,
    ) -> Option<(freehands::session::undo::GitUpdate, std::path::PathBuf)> {
        self.pending.take().map(|request| *request)
    }
    pub(super) fn loaded(&mut self, patch: anyhow::Result<Arc<String>>) {
        *self = match patch {
            Ok(patch) if !patch.is_empty() => Self {
                git: true,
                ..Self::peer(super::super::plain_patch(patch))
            },
            _ => Self::git_message("Saved Git changes unavailable"),
        };
    }
    pub(super) fn ignored_previews(
        &mut self,
        mut previews: freehands::session::undo::IgnoredPreviews,
    ) {
        if self.peer {
            return;
        }
        for file in &mut self.files {
            if file.notice == Some(Notice::Caution)
                && let Some((a, b)) = previews.take(file.name())
            {
                file.private = Some(Box::new(PrivateBody::Pending(a, b)));
            }
        }
    }
    pub(super) fn checkpoints(&mut self, mut saved: Checkpoints) {
        if self.peer {
            return;
        }
        self.turn = saved.values().next().map(|r| r.turn().to_owned());
        for file in &mut self.files {
            if file.notice.is_some() {
                continue;
            }
            let name = file.name();
            file.action = saved
                .remove(name)
                .filter(|r| name.get(2..) == Some(&r.path) && file.other == r.local_only())
                .map(Action::Undo);
        }
    }
    // Replacing an expanded patch can change its wrapped height. A status
    // change alone does not require remeasuring the conversation.
    pub(super) fn reject(&mut self, event: &mut Rejection) -> bool {
        if self.turn.as_deref() != Some(event.turn()) {
            return false;
        }
        if !self.inline
            && let Some(diff) = event.remaining.take()
        {
            let mut update = Self::new(super::super::plain_patch(diff.text), false, false);
            update.checkpoints(diff.actions);
            let Some(mut next) = update.files.pop() else {
                return false;
            };
            if let Some(file) = self
                .files
                .iter_mut()
                .find(|f| f.name().get(2..) == next.name().get(2..))
            {
                next.open = file.open;
                *file = next;
            } else {
                // This file originally had no net change at the end of the turn.
                self.files.push(next);
            }
            self.files.sort_by_key(|file| file.other);
            self.total = Counts::sum(&self.files);
            return true;
        }
        for file in &mut self.files {
            if let Some(Action::Undo(restore)) = &file.action
                && event.covers(restore)
            {
                file.action = Some(Action::Rejected);
                self.rejected += 1;
            }
        }
        if !self.inline {
            self.total = Counts::sum(&self.files);
        }
        false
    }
    pub(super) fn update(&mut self, patch: Arc<String>) {
        let mut next = Self::new(patch, true, false);
        let open: std::collections::HashSet<_> = self
            .files
            .iter()
            .filter(|f| f.open)
            .map(File::name)
            .collect();
        for file in &mut next.files {
            file.open = file.notice.is_none() && open.contains(file.name());
        }
        // Keep the preview choice independent of individual file disclosures.
        next.list_open = self.list_open;
        *self = next;
    }
}

// When a net diff cannot be attributed, the journal stores a single ownership
// notice followed by the verified command patches for that path. Combine these
// before grouping or pagination; never promote a continuation to a local edit.
fn combine_command_patches(files: Vec<File>) -> Vec<File> {
    let mut result = Vec::with_capacity(files.len());
    let mut records = files.into_iter().peekable();
    while let Some(mut file) = records.next() {
        if file.other
            && let Some(mut counts) = file.counts
        {
            let mut joined = None;
            while let Some(next) = records
                .next_if(|next| next.counts.is_some() && next.name()[2..] == file.name()[2..])
            {
                let text = joined.get_or_insert_with(|| {
                    let mut text = file.name().to_owned();
                    text.push_str(&file.patch[file.body.clone()]);
                    text
                });
                text.push_str(&next.patch[next.body]);
                let delta = next.counts.expect("command patch");
                counts.plus += delta.plus;
                counts.minus += delta.minus;
            }
            if let Some(text) = joined {
                file.name = 0..file.name.len();
                file.body = file.name.end..text.len();
                file.patch = Arc::new(text);
                file.counts = Some(counts);
            }
        }
        result.push(file);
    }
    result
}

impl Counts {
    fn sum(files: &[File]) -> Self {
        let mut total = Self::default();
        for file in files {
            if let Some(c) = file.counts
                && !matches!(file.action, Some(Action::Rejected))
            {
                total.plus = total.plus.saturating_add(c.plus);
                total.minus = total.minus.saturating_add(c.minus);
            }
        }
        total
    }
}

impl File {
    fn name(&self) -> &str {
        &self.patch[self.name.clone()]
    }
    fn body(&self) -> &str {
        match self.private.as_deref() {
            Some(PrivateBody::Expanded(text)) => text,
            _ => &self.patch[self.body.clone()],
        }
        .trim_end_matches('\n')
    }
    fn expand_private(&mut self) {
        if let Some(PrivateBody::Pending(a, b)) = self.private.as_deref() {
            let patch = similar::TextDiff::configure()
                .timeout(std::time::Duration::from_millis(100))
                .diff_lines(a.as_ref(), b.as_ref())
                .unified_diff()
                .to_string();
            self.private = Some(Box::new(PrivateBody::Expanded(super::super::clean(&patch))));
        }
    }
    fn height(&self) -> usize {
        1 + self.starts.len() + usize::from(self.open || self.more)
    }
    fn button(&self, row: Rect) -> Option<Rect> {
        let width = self.action.as_ref()?.label().len() as u16;
        (row.width >= 18).then(|| Rect::new(row.right() - width + 1, row.y, width, 1))
    }
}

#[test]
fn ignored_disclosure_is_lazy_and_never_modifies_the_patch() {
    let patch = Arc::new("Ignored: local.tmp · Modified · +0 B\n".to_owned());
    let mut diff = Diff::new(patch.clone(), true, false);
    diff.files[0].private = Some(Box::new(PrivateBody::Pending(
        "private old\n".into(),
        "private new\n".into(),
    )));
    let height = diff.layout(72);
    assert!(diff.files[0].body().is_empty());
    assert_eq!(diff.toggle(1, 9, 72), Some(1));
    assert!(diff.layout(72) > height);
    assert!(diff.files[0].body().contains("-private old\n+private new"));
    assert_eq!(diff.file_count(), 0);
    assert!(diff.files[0].action.is_none());
    assert_eq!(diff.toggle(1, 9, 72), Some(1));
    assert_eq!(diff.layout(72), height);
    assert!(!patch.contains("private"));
}
