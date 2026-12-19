//! Only the console path takes over stdout. Both frontends draw the same frames.
pub(super) enum Terminal {
    Console(ratatui::DefaultTerminal),
    #[cfg(feature = "gui")]
    Native {
        display: freehands_gui::Display<freehands::peer::PeerView>,
        terminal: Option<ratatui::Terminal<ratatui::backend::TestBackend>>,
    },
}

impl Terminal {
    #[cfg(feature = "gui")]
    pub(super) fn native(display: freehands_gui::Display<freehands::peer::PeerView>) -> Self {
        Self::Native {
            display,
            terminal: None,
        }
    }

    #[cfg(feature = "gui")]
    pub(super) async fn listen(&self, agent: &freehands::agent::Agent) {
        if let Self::Native { display, .. } = self {
            display.listen(
                agent.session.meta.cwd.display().to_string(),
                agent.peer_view(),
            );
            let home = agent.settings.home.clone();
            let current = agent.session.meta.id.clone();
            let recent = tokio::task::spawn_blocking(move || {
                freehands::session::browse(&home, None)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|m| m.id != current)
                    .take(10)
                    .map(|m| freehands_gui::Recent {
                        project: m
                            .cwd
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                        title: if m.title.trim().is_empty() {
                            m.id.chars().take(8).collect()
                        } else {
                            super::clean(&m.title)
                        },
                        id: m.id,
                    })
                    .collect()
            })
            .await
            .unwrap_or_default();
            display.recent(recent);
        }
    }

    pub(super) fn status(&mut self, _theme: super::Theme, _ready: bool) {
        #[cfg(feature = "gui")]
        if let Self::Native { display, .. } = self {
            display.status(_theme.name(), _ready);
        }
    }

    pub(super) async fn command(&mut self) -> String {
        #[cfg(feature = "gui")]
        if let Self::Native { display, .. } = self {
            use freehands_gui::Action;
            return match display.action().await {
                Action::Theme(name) => format!("/theme {name}"),
                Action::New => "/reset".into(),
                Action::Browse => "/resume".into(),
                Action::Resume(id) => format!("/resume {id}"),
            };
        }
        std::future::pending().await
    }

    pub(super) fn draw(&mut self, render: impl FnOnce(&mut ratatui::Frame)) -> std::io::Result<()> {
        match self {
            Self::Console(term) => {
                term.draw(render)?;
            }
            #[cfg(feature = "gui")]
            Self::Native { display, terminal } => {
                let (cols, rows) = display.size();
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
                    let Ok(frame) = term.draw(render);
                    display.present(frame.buffer.clone());
                }
            }
        }
        Ok(())
    }
}

/// Project only public workspace fields; never pull transcripts or private RPC data.
#[cfg(feature = "gui")]
pub(super) fn roster(view: &freehands::peer::PeerView) -> Vec<freehands_gui::Member> {
    let label = |s: &str| {
        super::clean(s)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    std::iter::once(&view.local)
        .chain(&view.peers)
        .filter(|p| !p.id.is_empty())
        .map(|p| freehands_gui::Member {
            id: p.id.chars().take(8).collect(),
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
