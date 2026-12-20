//! Dispatch session tools to the host. Only the session owner executes edits.
use super::{Agent, EventStream, Result, Slash, Tab, Terminal, Ui};
use crate::ui::{
    inspector::{Command, Inspector},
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
        #[cfg(feature = "gui")]
        if let Terminal::Native { panel, .. } = term {
            panel.show(tab).await;
            return Ok(false);
        }
        let mut browser = Inspector::default();
        browser.open(tab, a.settings.tool == freehands::shell::ToolMode::Ocaml);
        if browser.ocaml {
            browser.attach(a.notebook_view());
            browser.enter_notebook(std::mem::take(&mut self.notebook_draft), false);
        }
        let clipboard = &mut self.interaction.selection.clipboard;
        browser.interaction.clipboard = std::mem::take(clipboard);
        let exit = tui::inspect(&mut browser, a, &mut self.feed, self.theme, keys, term).await;
        // Retain clipboard ownership on X11, including error paths.
        *clipboard = std::mem::take(&mut browser.interaction.clipboard);
        match exit? {
            Exit::Quit => return Ok(true),
            Exit::Resume(id) if id != a.session.meta.id => {
                self.switch_session(a, Slash::Resume, &id, keys, term)
                    .await?;
            }
            Exit::Chat if browser.ocaml => self.notebook_draft = browser.leave_notebook(),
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
                let exit = a.user_cell(&code, cancel).await?;
                anyhow::ensure!(exit == 0, "Evaluation failed · draft retained");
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
