//! Session-owned execution of direct cells. Both entry points create and
//! finish the same feed row; only Chat needs its own redraw and cancel loop.
use crate::ui::chat::{
    Activity, Agent, Control, EventStream, Feed, Input, SPINNER_TICK, Terminal, Ui, feed::Scroll,
    next_event,
};
use crossterm::event::{Event, KeyCode as Key, KeyEventKind, KeyModifiers};
use freehands::{
    agent::UserResult,
    shell::{NotebookView, ProcessReport},
};
use std::time::Instant;
use tokio::sync::watch;

impl Feed {
    pub(in crate::ui::chat) fn user_start(
        &mut self,
        view: &NotebookView,
        code: &str,
        usage: Option<watch::Receiver<ProcessReport>>,
    ) {
        self.finish_tasks();
        self.scroll(Scroll::Latest);
        self.start_tool(String::new(), "User REPL", code, view.mode(), usage);
    }

    pub(in crate::ui::chat) fn user_done(
        &mut self,
        view: &NotebookView,
        result: anyhow::Result<UserResult>,
    ) -> anyhow::Result<i32> {
        let exit = match result {
            Ok(r) => {
                self.complete_tool(
                    "",
                    &r.summary,
                    &r.output,
                    r.processes,
                    Some((std::slice::from_ref(view), &r.output_file)),
                );
                Ok(r.exit)
            }
            Err(e) => {
                self.complete_tool(
                    "",
                    "User REPL · exit -1",
                    &format!("{e:#}"),
                    Default::default(),
                    None,
                );
                Err(e)
            }
        };
        self.finish_tasks();
        exit
    }
}

impl Ui {
    // Keep painting until the runner releases its peer reservation and finishes
    // journaling, even on cancellation, a draw failure or a host disconnect.
    pub(in crate::ui::chat) async fn run_cell(
        &mut self,
        a: &mut Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> anyhow::Result<bool> {
        let Some((view, code)) = self.notebook.composer.submission() else {
            return Ok(false);
        };
        if let Err(error) = a.select_view(&view) {
            self.interaction.notify(error.to_string());
            return Ok(false);
        }
        self.notebook.composer.cancel_submit();
        let mut monitor = a.watch_process();
        let (usage, rx) = watch::channel(ProcessReport::default());
        self.feed.user_start(&view, &code, Some(rx));
        self.feed.phase = format!("Running {}", view.mode().label());
        self.feed.bytes = 0;
        let (control, _) = Control::new();
        let start = Instant::now();
        let mut tick = tokio::time::interval(SPINNER_TICK);
        let mut quit = false;
        let mut failure = None;
        #[cfg(feature = "gui")]
        term.working(true).await;
        let mut run = Box::pin(a.user_notebook(Some(&code), control.cancel.clone()));
        let result = loop {
            tokio::select! {
                result = &mut run => break result,
                _ = tick.tick(), if failure.is_none() => {
                    if let Some(active) = monitor.borrow_and_update().as_ref().filter(|r| !r.finished) {
                        let mut next = ProcessReport::default();
                        next.usage = (active.cpu, active.ram);
                        next.members = active.members.clone();
                        usage.send_if_modified(|cur| {
                            if *cur == next {
                                false
                            } else {
                                *cur = next;
                                true
                            }
                        });
                    }
                    if let Err(e) = self.draw(term, Some(Activity { start, control: None })) {
                        control.cancel.cancel();
                        failure = Some(e);
                    }
                }
                event = next_event(keys), if !quit => {
                    quit = self.cell_input(event.and_then(Result::ok), &control);
                }
            }
        };
        #[cfg(feature = "gui")]
        term.working(false).await;
        if matches!(self.feed.user_done(&view, result), Ok(0)) {
            self.notebook.composer.clear_draft(view.mode());
        }
        if let Some(e) = failure {
            return Err(e);
        }
        Ok(quit)
    }

    // Direct execution is not a model turn. Never enqueue a draft as steering.
    fn cell_input(&mut self, event: Option<Event>, control: &Control) -> bool {
        let quit = match event {
            None => true,
            Some(Event::Key(k)) if k.kind != KeyEventKind::Release => {
                let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
                if k.code == Key::Esc || (ctrl && matches!(k.code, Key::Char('c' | 'C'))) {
                    control.cancel.cancel();
                }
                ctrl && k.code == Key::Char('q')
            }
            Some(mouse @ Event::Mouse(_)) => {
                if let Input::Scroll(by) = self.handle(mouse, false) {
                    self.feed.scroll(by);
                }
                false
            }
            _ => false,
        };
        if quit {
            control.cancel.cancel();
        }
        quit
    }
}
