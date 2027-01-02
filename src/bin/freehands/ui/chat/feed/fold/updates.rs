//! Translate live and replayed tool events into feed disclosures.
use super::super::plain_patch;
use super::{Content, Diff, Feed, Fold, Kind, Row, Section, clean};
use freehands::shell::{NotebookView, ProcessReport, ToolMode};
use std::sync::Arc;
impl Feed {
    fn fold(&mut self, title: &str, content: Content, open: bool) {
        let mut hidden = false;
        if let Some(id) = self.active_tasks
            && matches!(
                &content,
                Content::Tool { .. } | Content::Diff(Diff { inline: true, .. })
            )
        {
            let header = &mut self.folds[id];
            let Content::Tasks { rows, count } = &mut header.content else {
                unreachable!()
            };
            rows.push(self.lines.len());
            *count += usize::from(matches!(content, Content::Tool { .. }));
            hidden = !header.open;
        }
        self.push(Kind::Fold(self.folds.len()), "");
        self.folds.push(Fold {
            notebook: self.notebook,
            hidden,
            title: clean(title),
            open,
            content,
        });
    }
    #[cfg(test)]
    pub fn tool(&mut self, title: &str, command: &str) {
        self.start_tool(
            String::new(),
            title,
            command,
            "bash".parse::<ToolMode>().expect("provider ID"),
            None,
        );
    }
    pub fn start_tool(
        &mut self,
        id: String,
        title: &str,
        command: &str,
        tool: ToolMode,
        resources: Option<tokio::sync::watch::Receiver<ProcessReport>>,
    ) {
        self.end_response();
        // Replay supplies the completed summary, live calls just the title.
        let description = title
            .rsplit_once(" · exit ")
            .map_or(title, |(text, _)| text);
        let titled = !description.trim().is_empty()
            && (command.is_empty()
                || !freehands::session::journal::tool_title(command).eq(description.chars()));
        // A fast tool can start and finish in one UI batch. Save its safe
        // description before the fold title becomes an exit summary.
        self.last_tool_description = titled.then(|| clean(description));
        let mut command = Section::new(command);
        // A final newline is not another command line. Older journals only have output.
        if command.text.ends_with('\n') {
            command.text.pop();
        }
        if command.text.is_empty() {
            command.text.push_str("Details");
        }
        let user = description == "User REPL";
        command.full = user;
        command.notebook = Some(Box::new(super::cell::Cell::new(tool, user)));
        if user {
            // Direct commands stand alone so closing model task groups cannot hide them.
            self.finish_tasks();
        } else if self.active_tasks.is_none() {
            self.active_tasks = Some(self.folds.len());
            self.fold(
                "Tasks",
                Content::Tasks {
                    rows: Vec::new(),
                    count: 0,
                },
                true,
            );
        }
        self.cell_rows.push(self.lines.len());
        self.running.push((id, self.lines.len()));
        self.fold(
            title,
            Content::Tool {
                titled,
                compact: false,
                status: super::Status::new(resources),
                command,
                output: None,
            },
            user,
        );
    }
    // Toggle in place so messages, peer changes and Undo targets keep their row IDs.
    pub(in crate::ui::chat::feed) fn toggle_tasks(&mut self, id: usize) {
        let (prefix, tasks) = self.folds.split_at_mut(id + 1);
        let header = &mut prefix[id];
        let Content::Tasks { rows, .. } = &header.content else {
            unreachable!()
        };
        header.open = !header.open;
        for &row in rows {
            let Kind::Fold(task) = self.lines[row].kind else {
                unreachable!()
            };
            tasks[task - id - 1].hidden = !header.open;
            self.viewport.invalidate(row);
        }
    }
    pub fn finish_tasks(&mut self) {
        if let Some(id) = self.active_tasks.take()
            && self.folds[id].open
        {
            self.toggle_tasks(id);
        }
    }
    pub fn replay_tool(
        &mut self,
        title: &str,
        command: &str,
        tool: ToolMode,
        output: &str,
        sample: ProcessReport,
    ) {
        self.start_tool(String::new(), title, command, tool, None);
        self.complete_tool("", title, output, sample, None);
    }
    #[cfg(test)]
    pub fn tool_result(&mut self, summary: &str, output: &str) {
        self.finish_tool("", summary, output);
    }
    pub fn end_tools(&mut self) {
        // Cancellation may discard progress events if the UI channel was full.
        for (_, row) in self.running.drain(..) {
            if let Kind::Fold(id) = self.lines[row].kind
                && let Content::Tool {
                    status,
                    output,
                    command,
                    ..
                } = &mut self.folds[id].content
            {
                status.freeze();
                if let Some(cell) = &mut command.notebook
                    && let Some(tree) = &mut cell.tree
                {
                    tree.finish();
                }
                *output = Some(super::Output::default());
                self.viewport.invalidate(row);
            }
        }
        self.finish_tasks();
    }
    // Don't expose the raw command fallback (which can include credentials)
    // or streamed reasoning in a terminal title.
    pub fn tab_activity(&self) -> &str {
        if let Some((_, row)) = self.running.last() {
            if let Kind::Fold(id) = self.lines[*row].kind {
                let fold = &self.folds[id];
                if matches!(fold.content, Content::Tool { titled: true, .. }) {
                    return &fold.title;
                }
            }
            return "Running command";
        }
        if let Some(title) = self.last_tool_description.as_deref() {
            return title;
        }
        match self.phase.as_str() {
            "Writing" => "Writing",
            "Working" | "Recording workspace" => "Working",
            _ => "Thinking",
        }
    }
    pub fn tools_running(&self) -> bool {
        !self.running.is_empty()
    }
    pub fn tool_phase(&mut self) {
        self.phase = match self.running.len() {
            0 => "Recording workspace".into(),
            1 => "Running command".into(),
            n => format!("Running {n} commands"),
        };
    }
    #[cfg(test)]
    pub fn finish_tool(&mut self, call_id: &str, summary: &str, output: &str) {
        self.complete_tool(call_id, summary, output, ProcessReport::default(), None);
    }

    // Take the running row once. Apply the preview, meters and text together,
    // then invalidate its geometry once, for live, direct and replayed calls.
    pub(in crate::ui::chat) fn complete_tool(
        &mut self,
        call_id: &str,
        summary: &str,
        output: &str,
        report: ProcessReport,
        source: Option<(&[NotebookView], &std::path::Path)>,
    ) {
        let Some(i) = self.running.iter().position(|(id, _)| id == call_id) else {
            return;
        };
        let (_, row) = self.running.swap_remove(i);
        let Kind::Fold(id) = self.lines[row].kind else {
            unreachable!()
        };
        let fold = &mut self.folds[id];
        let Content::Tool {
            output: result,
            command,
            status,
            ..
        } = &mut fold.content
        else {
            unreachable!()
        };
        if report.usage == (None, None) {
            status.freeze();
        } else {
            *status = super::Status::Frozen(report.usage);
        }
        if let Some(cell) = &mut command.notebook {
            cell.attach(report.members, source);
        }
        fold.title = clean(summary);
        let failed = summary
            .rsplit_once(" · exit ")
            .and_then(|(_, exit)| exit.split_whitespace().next()?.parse::<i32>().ok())
            .is_some_and(|code| code != 0);
        let text = clean(output);
        *result = Some(super::Output {
            lines: text.lines().count(),
            open: command.notebook.as_ref().is_some_and(|cell| cell.user),
            failed,
            text,
            ..Default::default()
        });
        self.viewport.invalidate(row);
    }
    pub fn diff(&mut self, summary: &str, patch: Arc<String>, open: bool) {
        self.push(Kind::Rail, "");
        self.fold(summary, Content::Diff(Diff::new(patch, false, open)), open);
    }
    pub fn peer_diff(&mut self, title: &str, patch: Arc<String>) {
        self.push(Kind::Rail, "");
        self.fold(title, Content::Diff(Diff::peer(patch)), false);
    }
    pub fn git_update(
        &mut self,
        update: freehands::session::undo::GitUpdate,
        dir: &std::path::Path,
    ) {
        self.push(Kind::Rail, "");
        let title = update.title.clone();
        self.fold(&title, Content::Diff(Diff::git(update, dir)), false);
    }
    pub async fn content_loaded(&mut self) {
        let git = tokio::select! {
            result = self.git_loads.join_next(), if !self.git_loads.is_empty() => result,
            result = self.ignored_loads.join_next(), if !self.ignored_loads.is_empty() => {
                if let Some(Ok((id, row, previews))) = result
                    && let Some(Fold { content: Content::Diff(diff), .. }) = self.folds.get_mut(id)
                {
                    diff.ignored_previews(previews);
                    self.viewport.invalidate(row);
                }
                return;
            }
            row = self.images.loaded(&mut self.lines) => {
                self.viewport.invalidate(row);
                return;
            }
        };
        if let Some(Ok((id, row, result))) = git
            && let Some(Fold {
                content: Content::Diff(diff),
                ..
            }) = self.folds.get_mut(id)
        {
            diff.loaded(result);
            self.viewport.invalidate(row);
        }
    }
    pub fn ignored_previews(&mut self, previews: freehands::session::undo::IgnoredPreviews) {
        if !previews.is_empty()
            && let Some(Row {
                kind: Kind::Fold(id),
                ..
            }) = self.lines.last()
            && let Content::Diff(diff) = &self.folds[*id].content
            && let Some(original) = diff.ignored_patch()
        {
            let id = *id;
            let row = self.lines.len() - 1;
            self.ignored_loads.spawn_blocking(move || {
                (id, row, super::IgnoredDiffs::prepare(original, previews))
            });
        }
    }
    pub fn checkpoints(&mut self, saved: freehands::session::undo::Checkpoints) {
        if !saved.is_empty()
            && let Some(Fold {
                content: Content::Diff(diff),
                ..
            }) = self.folds.last_mut()
        {
            diff.checkpoints(saved);
        }
    }
    pub fn reject(&mut self, mut event: freehands::session::undo::Rejection) {
        for (id, fold) in self.folds.iter_mut().enumerate() {
            if let Content::Diff(diff) = &mut fold.content
                && diff.reject(&mut event)
                && let Some(i) = self
                    .lines
                    .iter()
                    .position(|row| matches!(row.kind, Kind::Fold(n) if n == id))
            {
                self.viewport.invalidate(i);
            }
        }
        // Two commands may originally have canceled each other out, so
        // there was no end-of-turn box until one of them was undone.
        if let Some(diff) = event.remaining {
            self.diff("Turn edits", plain_patch(diff.text), false);
            self.checkpoints(diff.actions);
        }
    }
    // A running command owns at most one rail, even across repeated saves.
    pub fn inline_diff(&mut self, patch: Arc<String>) {
        if let Some(Row {
            kind: Kind::Fold(id),
            ..
        }) = self.lines.last()
            && let Content::Diff(diff) = &mut self.folds[*id].content
            && diff.inline
        {
            let row = self.lines.len() - 1;
            self.viewport.invalidate(row);
            if patch.is_empty() {
                // Discard membership before another fold can reuse this row ID.
                if let Some(group) = self.active_tasks
                    && let Content::Tasks { rows, .. } = &mut self.folds[group].content
                    && rows.last() == Some(&row)
                {
                    rows.pop();
                }
                self.lines.pop();
                self.folds.pop();
                self.viewport.reveal = None;
            } else {
                diff.update(patch);
            }
        } else if !patch.is_empty() {
            self.fold(
                "Edited",
                Content::Diff(Diff::new(patch, true, false)),
                false,
            );
        }
    }
}
