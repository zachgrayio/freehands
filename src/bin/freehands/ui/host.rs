//! Only the console path takes over stdout. Both frontends draw the same frames.
pub(super) enum Terminal {
    Console(super::tui::ConsoleTerminal, ConsoleImages),
    #[cfg(feature = "gui")]
    Native {
        panel: super::gui::Panel,
        terminal: Option<ratatui::Terminal<ratatui::backend::TestBackend>>,
    },
}

#[derive(Clone)]
pub(super) enum ImageTarget {
    Console(ratatui_image::picker::Picker),
    #[cfg(feature = "gui")]
    Native(freehands_gui::GridSize),
}

#[derive(Default)]
pub(super) struct ConsoleImages {
    pub picker: Option<ratatui_image::picker::Picker>,
    pub kitty: Vec<u32>,
}

impl ConsoleImages {
    // The terminal outlives the feed (including across session changes).
    // Uppercase I deletes the image data as well as its placements.
    pub fn retain(&mut self, ids: Vec<u32>, out: &mut impl std::io::Write) -> std::io::Result<()> {
        let mut changed = false;
        for id in &self.kitty {
            if !ids.contains(id) {
                write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
                changed = true;
            }
        }
        self.kitty = ids;
        if changed {
            out.flush()?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Graphics {
    // None means the feed was not drawn, e.g. behind full-screen settings.
    pub kitty: Option<Vec<u32>>,
    #[cfg(feature = "gui")]
    pub base: Option<ratatui::style::Color>,
    #[cfg(feature = "gui")]
    pub images: Vec<freehands_gui::Placement>,
    #[cfg(feature = "gui")]
    pub hints: Vec<(ratatui::layout::Rect, &'static str)>,
    #[cfg(feature = "gui")]
    pub size: Option<freehands_gui::GridSize>,
}

#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub(super) enum Signal {
    Appearance(super::shared::theme::Appearance),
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

    pub(super) fn image_target(&self) -> Option<ImageTarget> {
        match self {
            Self::Console(_, images) => images.picker.clone().map(ImageTarget::Console),
            #[cfg(feature = "gui")]
            Self::Native { panel, .. } => (std::env::var("FREEHANDS_IMAGES").as_deref()
                != Ok("off"))
            .then(|| ImageTarget::Native(panel.size())),
        }
    }

    pub(super) fn draw(&mut self, render: impl FnOnce(&mut ratatui::Frame)) -> std::io::Result<()> {
        self.draw_with_images(|f, _| render(f))
    }

    pub(super) fn draw_with_images(
        &mut self,
        render: impl FnOnce(&mut ratatui::Frame, &mut Graphics),
    ) -> std::io::Result<()> {
        let mut graphics = Graphics::default();
        match self {
            Self::Console(term, images) => {
                term.draw(|f| render(f, &mut graphics))?;
                if let Some(ids) = graphics.kitty {
                    images.retain(ids, term.backend_mut())?;
                }
            }
            #[cfg(feature = "gui")]
            Self::Native {
                panel, terminal, ..
            } => {
                let grid = panel.size();
                graphics.size = Some(grid);
                let (cols, rows) = grid.cells;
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
                    render(&mut term.get_frame(), &mut graphics);
                    panel.present(term.current_buffer_mut(), graphics);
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
