//! Only the console path takes over stdout. Both frontends draw the same frames.
pub(super) enum Terminal {
    Console(
        super::tui::ConsoleTerminal,
        Option<ratatui_image::picker::Picker>,
    ),
    #[cfg(feature = "gui")]
    Native {
        panel: super::gui::Panel,
        terminal: Option<ratatui::Terminal<ratatui::backend::TestBackend>>,
    },
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(super) enum Signal {
    Theme(super::shared::theme::Theme),
    #[cfg(feature = "gui")]
    Request(super::gui::Request),
    #[cfg(feature = "gui")]
    Auto,
}
impl Terminal {
    #[cfg(feature = "gui")]
    pub(super) async fn listen(&self, agent: &freehands::agent::Agent) {
        if let Self::Native { panel, .. } = self {
            panel.listen(agent).await;
        }
    }
    #[cfg(feature = "gui")]
    pub(super) async fn working(&self, busy: bool) {
        if let Self::Native { panel, .. } = self {
            panel.working(busy).await;
        }
    }
    #[cfg(feature = "gui")]
    pub(super) async fn set_theme(&self, theme: super::shared::theme::Theme) {
        if let Self::Native { panel, .. } = self {
            panel.set_theme(theme).await;
        }
    }
    pub(super) async fn idle_signal(&mut self) -> Signal {
        #[cfg(feature = "gui")]
        if let Self::Native { panel, .. } = self {
            return panel.idle_signal().await;
        }
        std::future::pending().await
    }

    pub(super) fn draw(&mut self, render: impl FnOnce(&mut ratatui::Frame)) -> std::io::Result<()> {
        match self {
            Self::Console(term, _) => {
                term.draw(render)?;
            }
            #[cfg(feature = "gui")]
            Self::Native {
                panel, terminal, ..
            } => {
                let (cols, rows) = panel.size();
                let size = ratatui::layout::Size::new(cols, rows);
                if terminal
                    .as_ref()
                    .is_none_or(|term| term.size().ok() != Some(size))
                {
                    let Ok(next) =
                        ratatui::Terminal::new(ratatui::backend::TestBackend::new(cols, rows));
                    *terminal = Some(next);
                }
                if let Some(term) = terminal {
                    // Native presentation consumes the complete grid. Don't diff
                    // into TestBackend or clone every cell after rendering.
                    render(&mut term.get_frame());
                    panel.present(term.current_buffer_mut());
                }
            }
        }
        Ok(())
    }
}

#[cfg(not(feature = "gui"))]
#[path = "../../../../gui/src/model.rs"]
mod model;
#[cfg(feature = "gui")]
pub(super) use freehands_gui::{Member, Tab};
#[cfg(not(feature = "gui"))]
pub(super) use model::{Member, Tab};

/// Project only public workspace fields; never pull transcripts or private RPC data.
pub(super) fn roster(view: &freehands::peer::PeerView) -> Vec<Member> {
    let label = |s: &str| {
        super::clean(s)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    std::iter::once(&view.local)
        .chain(&view.peers)
        .filter(|p| !p.id.is_empty())
        .map(|p| Member {
            id: p.id.clone(),
            local: p.id == view.local.id,
            title: label(&p.title),
            phase: label(&p.phase),
            task: label(&p.task),
            paths: p.paths.iter().map(|s| label(s)).collect(),
            last_message: p.notes.last().map(|s| label(s)),
            generation: p.generation,
        })
        .collect()
}
