//! Display-only inspection activity. Disposable workers never receive the live
//! interpreter view. A parallel read only updates this small, separate snapshot.
use super::{Args, Instant, NotebookCell, NotebookView};
use std::{collections::VecDeque, sync::Arc};

const KEEP: usize = 12;

/// Read-only previews, separate from the interpreter stack and bindings.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct InspectionState {
    /// Number of currently outstanding reads, including worker startup.
    pub running: usize,
    /// Start of the current group of overlapping reads.
    pub since: Option<Instant>,
    /// Completed reads since this session started, including errors.
    pub total: usize,
    /// Recent results in completion order. Full history is in the journal.
    pub recent: VecDeque<Arc<NotebookCell>>,
}

impl NotebookView {
    /// Get inspection progress without copying the runtime or its bindings.
    pub fn inspections(&self) -> Arc<InspectionState> {
        self.inspections
            .read()
            .map(|s| Arc::clone(&s))
            .unwrap_or_default()
    }

    pub(in crate::shell) fn begin_inspection(&self) -> Inspection<'_> {
        let started = Instant::now();
        if let Ok(mut snapshot) = self.inspections.write() {
            let state = Arc::make_mut(&mut snapshot);
            state.running += 1;
            state.since.get_or_insert(started);
        }
        Inspection {
            view: self,
            started,
            result: None,
        }
    }
}

pub(in crate::shell) struct Inspection<'a> {
    view: &'a NotebookView,
    started: Instant,
    result: Option<Arc<NotebookCell>>,
}

fn preview(text: &str) -> String {
    let mut chars = text.chars();
    let mut value = chars.by_ref().take(4096).collect::<String>();
    if chars.next().is_some() {
        value.push_str("…  [F6 for history]");
    }
    value
}

impl Inspection<'_> {
    pub(in crate::shell) fn finish(mut self, args: &Args, result: &anyhow::Result<(String, i32)>) {
        let (output, failed) = match result {
            Ok((output, code)) => {
                let body = output
                    .rsplit_once("\n[inspect ")
                    .map_or(output.as_str(), |(body, _)| body);
                (preview(body), *code != 0)
            }
            Err(e) => (preview(&format!("{e:#}")), true),
        };
        self.result = Some(Arc::new(NotebookCell {
            user: false,
            title: args.description.chars().take(256).collect(),
            code: preview(&args.command),
            output,
            output_file: None,
            table: None,
            table_file: None,
            failed,
            elapsed: self.started.elapsed(),
            completed_at: Instant::now(),
        }));
    }
}

impl Drop for Inspection<'_> {
    fn drop(&mut self) {
        if let Ok(mut snapshot) = self.view.inspections.write() {
            let state = Arc::make_mut(&mut snapshot);
            state.running -= 1;
            if state.running == 0 {
                state.since = None;
            }
            if let Some(cell) = self.result.take() {
                state.total += 1;
                if state.recent.len() == KEEP {
                    state.recent.pop_front();
                }
                state.recent.push_back(cell);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn simultaneous_reads_are_visible_but_never_become_live_cells() {
        let view = NotebookView::empty("javascript".parse().expect("mode"));
        let live = view.shared_snapshot();
        let first = view.begin_inspection();
        let second = view.begin_inspection();
        let both = view.inspections();
        assert_eq!(both.running, 2);
        let args =
            crate::shell::Cell::decode_for(r#"{"action":"inspect","code":"6 * 7"}"#, view.mode())
                .expect("inspect");
        second.finish(&args, &Ok(("42\n[inspect 0]".into(), 0)));
        assert_eq!(view.inspections().running, 1);
        drop(first);
        let done = view.inspections();
        assert!(done.since.is_none() && done.running == 0);
        assert_eq!(done.recent[0].output, "42");
        assert_eq!(both.running, 2);
        for i in 0..KEEP {
            view.begin_inspection()
                .finish(&args, &Ok((i.to_string(), 0)));
        }
        assert_eq!(view.inspections().recent.len(), KEEP);
        assert_eq!(view.inspections().total, KEEP + 1);
        assert!(Arc::ptr_eq(&live, &view.shared_snapshot()));
    }
}
