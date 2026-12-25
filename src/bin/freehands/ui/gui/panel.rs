//! Worker end of the desktop bridge. The session lock stays with its agent.
use super::{Panel, Request, Update};
use crate::ui::{
    chat, host,
    inspector::Command,
    shared::theme::{Appearance, Theme},
};
use anyhow::{Result, ensure};
use freehands::agent::Agent;
use freehands_gui::{GridFrame, GridSize, Tab};
use ratatui::buffer::Buffer;
use std::sync::Arc;

impl Panel {
    pub fn size(&self) -> GridSize {
        *self.size.borrow()
    }
    pub fn present(&self, buffer: &mut Buffer, graphics: host::Graphics) {
        let area = buffer.area;
        let frame = Arc::new(GridFrame {
            buffer: std::mem::take(buffer),
            base: graphics.base,
            images: graphics.images,
            hints: graphics.hints,
        });
        // A background worker normally owns its previous grid exclusively.
        // Never overwrite a frame still in the renderer or from another size.
        *buffer = match self
            .frame
            .send_replace(Some(frame))
            .and_then(Arc::into_inner)
        {
            Some(mut old) if old.buffer.area == area => {
                old.buffer.reset();
                old.buffer
            }
            _ => Buffer::empty(area),
        };
    }
    async fn send(&self, update: Update) {
        let _ = self.updates.send((tokio::task::id(), update)).await;
    }
    pub async fn opening(&self, meta: &freehands::session::Meta) {
        self.send(Update::Opening(Box::new(meta.clone()))).await;
    }
    pub async fn listen(&self, agent: &Agent) {
        self.listen_with_drafts(agent, None).await;
    }
    pub async fn listen_with_drafts(&self, agent: &Agent, drafts: Option<super::Drafts>) {
        self.send(Update::Session(
            Box::new(agent.session.meta.clone()),
            agent.peer_view(),
            agent.context_prefix(),
            super::Runtimes::new(agent),
            drafts.map(Box::new),
        ))
        .await;
    }
    pub async fn settings(&self) {
        self.send(Update::Settings).await;
    }
    pub async fn show(&self, tab: Tab, language: Option<freehands::shell::ToolMode>) {
        self.send(Update::View(tab, language)).await;
    }
    pub async fn working(&self, busy: bool) {
        self.send(Update::Working(busy)).await;
    }
    pub async fn set_theme(&self, theme: Theme) {
        self.send(Update::Theme(theme)).await;
    }
    pub fn pending_appearance(&mut self) -> Option<Appearance> {
        self.appearance
            .has_changed()
            .unwrap_or(false)
            .then(|| *self.appearance.borrow_and_update())
    }
    pub fn take_auto(&mut self, session: &str) -> Option<freehands::agent::PreparedCodeMode> {
        if !self.auto.has_changed().unwrap_or(false) {
            return None;
        }
        let update = self.auto.borrow_and_update();
        let (target, prepared) = update.as_ref()?;
        (target == session).then(|| prepared.clone())
    }
    pub async fn idle_signal(&mut self) -> host::Signal {
        tokio::select! {
            Ok(())=self.appearance.changed()=>host::Signal::Appearance(*self.appearance.borrow_and_update()),
            Ok(())=self.auto.changed()=> {
                // The idle loop and turn boundaries both consume via take_auto.
                self.auto.mark_changed();
                host::Signal::Auto
            }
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
                let result = match check(&session) {
                    Ok(()) => a.session.rename_async(title).await,
                    Err(e) => Err(e),
                };
                match result {
                    Ok(()) => self.listen(a).await,
                    Err(e) => self.send(Update::RenameFailed(e)).await,
                }
                return;
            }
            Request::Inspector {
                session,
                target,
                tab,
                command,
            } => (
                tab,
                command,
                check(&session).and_then(|()| {
                    if let Some(view) = target {
                        a.select_view(&view)?;
                    }
                    Ok(())
                }),
            ),
        };
        self.working(true).await;
        let eval = matches!(command, Command::Eval(_));
        let result = async {
            checked?;
            command.run(a, feed, self.cancel.clone()).await
        }
        .await;
        self.send(Update::Done(tab, eval, result)).await;
        self.working(false).await;
    }
}
#[test]
fn busy_frames_follow_desktop_theme_without_waiting_for_idle() -> Result<()> {
    use crate::ui::host::Terminal;
    use tokio::sync::{mpsc, watch};
    use tokio_util::sync::CancellationToken;
    let (appearance, changes) = watch::channel(Appearance::default());
    let (frame, frames) = watch::channel(None);
    let panel = Panel {
        auto: watch::channel(None).1,
        requests: mpsc::channel(1).1,
        cancel: CancellationToken::new(),
        size: watch::channel(GridSize {
            cells: (80, 32),
            max_texture_dimension_2d: 2048,
            scale: 1.,
        })
        .1,
        frame,
        updates: mpsc::channel(1).0,
        appearance: changes,
    };
    let mut term = Terminal::Native {
        panel,
        terminal: None,
    };
    // The next draw starts blank, even if the renderer retains the prior frame.
    term.draw(|f| {
        f.buffer_mut()[(0, 0)].set_symbol("x");
    })?;
    let retained = frames.borrow().clone().expect("retained frame");
    for _ in 0..3 {
        term.draw(|f| assert_eq!(f.buffer_mut()[(0, 0)].symbol(), " "))?;
    }
    assert_eq!(retained.buffer[(0, 0)].symbol(), "x");
    let mut ui = chat::Ui::default();
    let (control, _events) = freehands::agent::Control::new();
    let start = std::time::Instant::now();
    for next in [
        Theme::Midnight,
        Theme::Dracula,
        Theme::Light,
        Theme::Phosphor,
    ] {
        appearance.send_modify(|a| a.theme = next);
        ui.draw(
            &mut term,
            Some(chat::Activity {
                start,
                control: Some(&control),
            }),
        )?;
        assert_eq!(
            frames.borrow().as_ref().expect("desktop frame").buffer[(0, 0)].bg,
            next.palette().base
        );
    }
    Ok(())
}
