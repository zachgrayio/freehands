//! Frontend selection. Both hosts run the same chat and inspector code.
pub(super) mod capture;
mod chat;
mod events;
#[cfg(feature = "gui")]
mod gui;
mod host;
mod inspector;
mod install;
mod settings;
mod shared;
mod tui;

use anyhow::Result;
use freehands::auth::Settings;
pub(crate) use shared::clean;
use std::path::PathBuf;

pub(crate) async fn start(
    settings: Settings,
    cwd: PathBuf,
    options: crate::Options,
    model: String,
    effort: String,
) -> Result<()> {
    #[cfg(feature = "gui")]
    if options.gui {
        return gui::start(settings, cwd, options, model, effort);
    }
    tui::start(settings, cwd, options, model, effort).await
}
