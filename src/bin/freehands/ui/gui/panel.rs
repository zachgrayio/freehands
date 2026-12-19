//! Worker end of the desktop bridge. The session lock stays with its agent.
use super::{Panel, Request, Update};
use crate::ui::{chat, host, inspector::Command, shared::theme::Theme};
use anyhow::{Result, ensure};
use freehands::agent::Agent;
use freehands_gui::Tab;
use ratatui::buffer::Buffer;
use std::sync::Arc;

impl Panel {
    pub fn size(&self) -> (u16, u16) {
        *self.size.borrow()
    }
    pub fn present(&self, buffer: Buffer) {
        self.frame.send_replace(Some(Arc::new(buffer)));
    }
    fn send(&self, update: Update) {
        let _ = self.updates.send((tokio::task::id(), update));
    }
    pub fn listen(&self, agent: &Agent) {
        self.send(Update::Session(
            Box::new(agent.session.meta.clone()),
            agent.peer_view(),
            agent.context_prefix(),
            agent.notebook_view(),
        ));
    }
    pub fn show(&self, tab: Tab) {
        self.send(Update::View(tab));
    }
    pub fn working(&self, busy: bool) {
        self.send(Update::Working(busy));
    }
    pub fn set_theme(&self, theme: Theme) {
        self.send(Update::Theme(theme));
    }
    pub fn pending_theme(&mut self) -> Option<Theme> {
        self.theme
            .has_changed()
            .unwrap_or(false)
            .then(|| *self.theme.borrow_and_update())
    }
    pub async fn idle_signal(&mut self) -> host::Signal {
        tokio::select! {
            Ok(())=self.theme.changed()=>host::Signal::Theme(*self.theme.borrow_and_update()),
            Some(r)=self.requests.recv()=>host::Signal::Request(r),
            else=>std::future::pending().await,
        }
    }
    pub async fn handle(&self, r: Request, a: &mut Agent, feed: &mut chat::Feed) {
        let check = |session: &str| -> Result<()> {
            ensure!(
                session == a.session.meta.id && !self.cancel.is_cancelled(),
                "Session changed"
            );
            Ok(())
        };
        let (tab, command, checked) = match r {
            Request::Rename { session, title } => {
                match check(&session).and_then(|()| a.session.rename(&title)) {
                    Ok(()) => self.listen(a),
                    Err(e) => self.send(Update::RenameFailed(e)),
                }
                return;
            }
            Request::Inspector {
                session,
                tab,
                command,
            } => (tab, command, check(&session)),
        };
        self.working(true);
        let eval = matches!(command, Command::Eval(_));
        let result = async {
            checked?;
            command.run(a, feed, self.cancel.clone()).await
        }
        .await;
        self.send(Update::Done(tab, eval, result));
        self.working(false);
    }
}
#[test]
fn busy_frames_follow_desktop_theme_without_waiting_for_idle() -> Result<()> {
    use crate::ui::host::Terminal;
    use tokio::sync::{mpsc, watch};
    use tokio_util::sync::CancellationToken;
    let (theme, changes) = watch::channel(Theme::Phosphor);
    let (frame, frames) = watch::channel(None);
    let panel = Panel {
        requests: mpsc::channel(1).1,
        cancel: CancellationToken::new(),
        size: watch::channel((80, 32)).1,
        frame,
        updates: mpsc::unbounded_channel().0,
        theme: changes,
    };
    let mut term = Terminal::Native {
        panel,
        terminal: None,
    };
    let mut ui = chat::Ui::default();
    let (control, _events) = freehands::agent::Control::new();
    let start = std::time::Instant::now();
    for next in [
        Theme::Midnight,
        Theme::Dracula,
        Theme::Light,
        Theme::Phosphor,
    ] {
        theme.send_replace(next);
        ui.draw(&mut term, Some((&control, start)))?;
        assert_eq!(
            frames.borrow().as_ref().expect("desktop frame")[(0, 0)].bg,
            next.palette().base
        );
    }
    Ok(())
}
