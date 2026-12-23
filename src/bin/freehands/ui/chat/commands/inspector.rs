//! Dispatch session tools to the host. Only the session owner executes edits.
use super::{Agent, EventStream, Result, Slash, Tab, Terminal, Ui};
use crate::ui::{
    inspector::{Command, Inspector, Runtimes},
    tui::{self, Exit},
};

impl Ui {
    pub(super) async fn browse(
        &mut self,
        tab: Tab,
        a: &mut Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<bool> {
        let notebook = Runtimes::new(a);
        let Some(browser) = self.open_browser(tab, notebook, term).await else {
            return Ok(false);
        };
        self.continue_browsing(browser, a, keys, term).await
    }

    pub(in crate::ui::chat) async fn open_browser(
        &mut self,
        tab: Tab,
        notebook: Runtimes,
        _term: &mut Terminal,
    ) -> Option<Inspector> {
        #[cfg(feature = "gui")]
        if let Terminal::Native { panel, .. } = _term {
            panel.show(tab, self.drafts.selected.take()).await;
            return None;
        }
        let mut browser = Inspector::default();
        if tab == Tab::Notebook {
            browser.open_code(&notebook, &mut self.drafts, false);
        } else {
            browser.open(tab, false);
        }
        browser.interaction.clipboard = std::mem::take(&mut self.interaction.selection.clipboard);
        Some(browser)
    }

    pub(in crate::ui::chat) async fn continue_browsing(
        &mut self,
        mut browser: Inspector,
        a: &mut Agent,
        keys: &mut EventStream,
        term: &mut Terminal,
    ) -> Result<bool> {
        let clipboard = &mut self.interaction.selection.clipboard;
        let exit = tui::inspect(&mut browser, a, &mut self.feed, self.theme, keys, term).await;
        // Retain clipboard ownership on X11, including error paths.
        *clipboard = std::mem::take(&mut browser.interaction.clipboard);
        match exit? {
            Exit::Quit => return Ok(true),
            Exit::Resume(id) if id != a.session.meta.id => {
                self.switch_session(a, Slash::Resume, &id, keys, term)
                    .await?;
            }
            Exit::Chat if browser.live_notebook => self.drafts = browser.leave_notebook(),
            _ => (),
        }
        Ok(false)
    }
}

impl Command {
    pub async fn run(
        self,
        a: &mut freehands::agent::Agent,
        feed: &mut crate::ui::chat::Feed,
        cancel: tokio_util::sync::CancellationToken,
    ) -> anyhow::Result<String> {
        match self {
            Command::Delete(i, revision) => {
                a.session.remove_context_item(i, revision).await?;
                Ok("Saved transcript.json · chat history unchanged".into())
            }
            Command::Eval(code) => {
                let view = a.notebook_view();
                feed.user_start(&view, &code, None);
                let result = a.user_notebook(Some(&code), cancel).await;
                anyhow::ensure!(
                    feed.user_done(&view, result)? == 0,
                    "Evaluation failed · draft retained"
                );
                Ok(String::new())
            }
            Command::Pop => {
                anyhow::ensure!(a.pop_cell(cancel).await? == 0, "Could not pop cell");
                Ok("Bindings restored · file and process effects remain".into())
            }
            Command::Jump(turn) => {
                feed.jump_turn(turn);
                Ok(String::new())
            }
        }
    }
}
