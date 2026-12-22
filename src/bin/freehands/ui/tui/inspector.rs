//! A console inspector temporarily owns input until it returns a navigation decision.
use crate::ui::{
    chat::Feed,
    events::{EventStream, next_event},
    host::{Tab, Terminal},
    inspector::{Command, Inspector, Intent},
    shared::theme::Theme,
};
use crossterm::event::{Event, KeyCode as Key};

pub(in crate::ui) enum Exit {
    Chat,
    Resume(String),
    Jump,
    Quit,
}

pub(in crate::ui) async fn inspect(
    browser: &mut Inspector,
    a: &mut freehands::agent::Agent,
    feed: &mut Feed,
    theme: Theme,
    keys: &mut EventStream,
    term: &mut Terminal,
) -> anyhow::Result<Exit> {
    let tab = browser.tab;
    let peers = a.peer_view();
    let watching = matches!(tab, Tab::Outbox | Tab::Processes);
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.reset();
    let mut refresh = true;
    let draw = |browser: &mut Inspector, term: &mut Terminal| {
        term.draw(|f| {
            let size = f.area();
            *f.buffer_mut() = browser.draw((size.width, size.height), theme.palette());
        })
    };
    loop {
        if refresh {
            browser.load(
                &a.settings.home,
                Some(&a.session.meta),
                || a.context_prefix(),
                || peers.as_ref().map(|rx| rx.borrow().clone()),
            );
            refresh = false;
        }
        draw(browser, term)?;
        let event = tokio::select! {
            () = browser.loaded() => continue,
            _ = tick.tick(), if watching => { refresh = true; continue; }
            event = next_event(keys) => event,
        };
        let Some(event) = event else {
            return Ok(Exit::Quit);
        };
        match browser.input(event?) {
            Some(Intent::Chat) => return Ok(Exit::Chat),
            Some(Intent::Refresh) => refresh = true,
            Some(Intent::Resume(id)) => return Ok(Exit::Resume(id)),
            Some(Intent::Send(command)) => {
                let eval = matches!(command, Command::Eval(_));
                let jump = matches!(command, Command::Jump(_));
                let target = browser.live_notebook.then(|| browser.runtime().clone());
                if let Some(view) = &target {
                    a.select_view(view)?;
                }
                browser.pending = true;
                draw(browser, term)?;
                let cancel = tokio_util::sync::CancellationToken::new();
                // Keep the large evaluation future off the terminal's stack.
                let mut run = Box::pin(command.run(a, feed, cancel.clone()));
                // Let the runner release workspace claims and finish logging on cancellation.
                let result = loop {
                    tokio::select! {
                        result = &mut run => break result,
                        _ = tick.tick(), if browser.live_notebook => draw(browser,term)?,
                        event = next_event(keys) => match event.transpose()? {
                            None => { cancel.cancel(); run.await.ok(); return Ok(Exit::Quit); }
                            Some(Event::Key(k)) if k.code == Key::Esc => cancel.cancel(),
                            Some(event) if browser.live_notebook && browser.language_input(&event) => {
                                draw(browser, term)?;
                            }
                            Some(Event::Resize(..)) => draw(browser, term)?,
                            _ => (),
                        }
                    }
                };
                if jump {
                    return Ok(Exit::Jump);
                }
                if let Some(view) = target {
                    browser.complete_code(&view, result, eval);
                } else {
                    browser.complete(result, eval);
                }
                refresh = true;
            }
            None => (),
        }
    }
}
