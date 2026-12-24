//! Native chrome. Actions are typed requests to the session, never pasted commands.
mod dialogs;
mod sidebar;
#[cfg(test)]
mod tests;
use crate::{grid::Face, roster::Snapshot};
pub(crate) use dialogs::{confirm_cleanup, confirm_delete, rename_dialog};
pub(crate) use sidebar::sidebar;

use std::{collections::HashSet, path::PathBuf, sync::Arc};
use tokio::sync::{mpsc, watch};
use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RwSignal, Signal};
use zgui_ui::prelude::*;
use zgui_ui_icons::{prelude::*, set::chevron::CHEVRON_DOWN};
use zgui_ui_tokens::{ColorScheme, Preset, Theme};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SessionEntry {
    pub state: AgentState,
    pub id: String,
    pub title: String,
    pub active: bool,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Workspace {
    pub path: PathBuf,
    pub managed: bool,
    pub sessions: Vec<SessionEntry>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AgentState {
    Stopped,
    Starting,
    Elsewhere,
    Idle,
    Working,
    Stopping,
}

impl Workspace {
    fn active_count(&self) -> usize {
        self.sessions.iter().filter(|s| s.state.running()).count()
    }
}

impl AgentState {
    fn running(self) -> bool {
        matches!(self, Self::Idle | Self::Working)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Stopped => "",
            Self::Starting => "Starting…",
            Self::Elsewhere => "Elsewhere",
            Self::Idle | Self::Working => "●",
            Self::Stopping => "Stopping",
        }
    }
}

use crate::Tab;

pub enum Action {
    View(Tab),
    Settings,
    Worktree(PathBuf, String),
    Stop(String),
    Delete(String),
    InspectWorktree(PathBuf),
    InspectSessions(PathBuf),
    InspectFolder(PathBuf),
    ConfirmCleanup(String),
    CancelCleanup(String),
    Rename(String, String),
    NewIn(PathBuf),
    Resume(String),
    Fork(String),
    Theme(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CleanupKind {
    KeepWorktree,
    RemoveWorktree,
    DeleteSessions,
    DeleteFolder,
}

#[derive(Clone)]
pub(super) struct CleanupOffer {
    pub id: String,
    pub message: String,
    pub kind: CleanupKind,
}

#[derive(Clone)]
pub(super) struct Chrome {
    pub theme: &'static str,
    pub ready: bool,
    pub tab: Tab,
    pub workspaces: Arc<Vec<Workspace>>,
    pub leftovers: Arc<Vec<PathBuf>>,
    pub current: Option<String>,
    pub cleanup: Option<CleanupOffer>,
}
impl Default for Chrome {
    fn default() -> Self {
        Self {
            theme: "phosphor",
            ready: false,
            tab: Tab::Chat,
            workspaces: Default::default(),
            leftovers: Default::default(),
            current: None,
            cleanup: None,
        }
    }
}

const THEMES: [(&str, &str); 8] = [
    ("light", "Light"),
    ("dark", "Dark"),
    ("midnight", "Midnight"),
    ("dracula", "Dracula"),
    ("phosphor", "Phosphor"),
    ("slate", "Slate"),
    ("paper", "Paper"),
    ("grove", "Grove"),
];
fn label(id: &str) -> &'static str {
    THEMES
        .iter()
        .find(|(k, _)| *k == id)
        .map_or("Theme", |(_, label)| *label)
}

fn tokens(id: &str) -> (ColorScheme, Theme) {
    let theme = match id {
        "light" => Theme::light().with_css(include_str!("../../assets/light.css")),
        "dark" => Theme::dark().with_css(include_str!("../../assets/dark.css")),
        "midnight" => Preset::Midnight.dark(),
        "dracula" => Theme::dark().with_css(include_str!("../../assets/dracula.css")),
        "slate" => Theme::dark().with_css("--zui-color-background:#14161a;--zui-color-sidebar:#1f2430;--zui-color-foreground:#e2e8f0;--zui-color-primary:#38bdf8;"),
        "paper" => Theme::light().with_css("--zui-color-background:#faf8f2;--zui-color-sidebar:#e6ebf2;--zui-color-foreground:#242a39;--zui-color-primary:#115aae;"),
        "grove" => Theme::dark().with_css("--zui-color-background:#101c1a;--zui-color-sidebar:#1b302b;--zui-color-foreground:#e1eee6;--zui-color-primary:#69e1bc;"),
        _ => Theme::dark().with_css(crate::PHOSPHOR),
    };
    let scheme = if matches!(id, "light" | "paper") {
        ColorScheme::Light
    } else {
        ColorScheme::Dark
    };
    (
        scheme,
        theme.with_css("--zui-type-family-sans: Geist, system-ui, sans-serif;"),
    )
}

/// The workspace sidebar's default width in CSS pixels. A drag on the rail
/// adjusts it between the bounds below.
pub(super) const SIDEBAR_WIDTH: f32 = 268.;
pub(super) const SIDEBAR_MIN_WIDTH: f32 = 160.;
pub(super) const SIDEBAR_MAX_WIDTH: f32 = 640.;

/// Clamps a drag result to the allowed sidebar width range.
pub(super) fn sidebar_width(raw: f32) -> f32 {
    raw.clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
}

#[derive(Clone, Copy)]
pub(super) struct Navigation {
    state: RwSignal<Chrome>,
    folded: RwSignal<HashSet<PathBuf>>,
    confirm: RwSignal<bool, LocalStorage>,
    deletion: RwSignal<Option<SessionEntry>>,
    renaming: RwSignal<bool, LocalStorage>,
    rename_id: RwSignal<String>,
    title: RwSignal<String, LocalStorage>,
    actions: RwSignal<mpsc::Sender<Action>>,
    action_error: RwSignal<Option<&'static str>>,

    focus: NodeRef,
    pub face: RwSignal<Face>,
    pub theme: RwSignal<Theme, LocalStorage>,
    pub scheme: RwSignal<ColorScheme, LocalStorage>,
    pub sidebar_width: RwSignal<f32>,
}
impl Navigation {
    pub fn new(tx: mpsc::Sender<Action>, mut rx: watch::Receiver<Chrome>, focus: NodeRef) -> Self {
        let initial = rx.borrow_and_update().clone();
        let (scheme, theme) = tokens(initial.theme);
        let nav = Self {
            state: RwSignal::new(initial),
            folded: RwSignal::new(HashSet::new()),
            confirm: RwSignal::new_local(false),
            deletion: RwSignal::new(None),
            renaming: RwSignal::new_local(false),
            rename_id: RwSignal::new(String::new()),
            title: RwSignal::new_local(String::new()),
            face: RwSignal::new(Face::initial()),
            theme: RwSignal::new_local(theme),
            scheme: RwSignal::new_local(scheme),
            sidebar_width: RwSignal::new(SIDEBAR_WIDTH),
            actions: RwSignal::new(tx),
            action_error: RwSignal::new(None),

            focus,
        };
        crate::subscribe_on_ui(async move {
            while rx.changed().await.is_ok() {
                let next = rx.borrow_and_update().clone();
                if nav.state.with_untracked(|s| s.theme != next.theme) {
                    let (scheme, theme) = tokens(next.theme);
                    nav.theme.set(theme);
                    nav.scheme.set(scheme);
                }
                nav.state.set(next);
            }
        });
        nav
    }
    pub fn heading(self) -> String {
        if let Some(error) = self.action_error.get() {
            return error.into();
        }
        self.state
            .with(|s| s.current.clone().unwrap_or_else(|| "Workspaces".into()))
    }
    fn selected(self, tab: Tab) -> bool {
        self.state.with(|s| s.tab == tab)
    }
    fn disabled(self) -> bool {
        self.state.with(|s| !s.ready)
    }
    fn request(self, action: Action) {
        if self.state.with_untracked(|s| s.ready) {
            let error = self.actions.with_untracked(|tx| enqueue(tx, action).err());
            self.action_error.set(error);
        }
        self.focus.focus();
    }
}

fn enqueue(tx: &mpsc::Sender<Action>, action: Action) -> Result<(), &'static str> {
    tx.try_send(action).map_err(|error| match error {
        mpsc::error::TrySendError::Full(_) => "Menu busy — action not sent. Please retry.",
        mpsc::error::TrySendError::Closed(_) => "Session closed — action not sent.",
    })
}

const SWATCH: IconData = IconData::new(
    "theme",
    24.,
    "M12 2A10 10 0 1 0 12 22A10 10 0 1 0 12 2 M12 4A8 8 0 0 1 12 20Z",
);

pub(super) fn settings(nav: Navigation) -> impl IntoView {
    view! {
        Button(variant=ButtonVariant::Ghost,size=ButtonSize::IconSm,a11y:label="Global settings",
          disabled=Signal::derive_local(move || nav.disabled()),on:click=move |_| nav.request(Action::Settings)) {
            Icon(icon=sidebar::COG,size=IconSize::Sm)
        }
    }
}

pub(super) fn appearance(nav: Navigation) -> impl IntoView {
    view! {
        DropdownMenu {
            DropdownMenuTrigger(variant=ButtonVariant::Ghost,disabled=Signal::derive_local(move || nav.disabled())) {
                Icon(icon=SWATCH,size=IconSize::Sm)
                text {{move || nav.state.with(|s|label(s.theme))}}
                Icon(icon=CHEVRON_DOWN,size=IconSize::Sm)
            }
            DropdownMenuContent {
                MenuLabel {"Appearance"}
                MenuSeparator()
                for choice in move || THEMES, key=|choice: &(&str,&str)| choice.0.to_owned() {
                    MenuItem(on_select=UnsyncCallback::new(move |()|nav.request(Action::Theme(choice.0)))) {
                        row(class="theme-entry") {
                            text {{choice.1}}
                            spacer()
                            text(class="selected") {{move || nav.state.with(|s| if s.theme==choice.0 {"✓"}else{""})}}
                        }
                    }
                }
                MenuSeparator()
                MenuLabel {"Grid font"}
                for face in move || Face::ALL, key=|face: &Face| face.label() {
                    MenuItem(on_select=UnsyncCallback::new(move |()| {
                        nav.face.set(face);
                        nav.focus.focus();
                    })) {
                        row(class="theme-entry") {
                            text {{face.label()}}
                            spacer()
                            text(class="selected") {{move || if nav.face.get()==face {"✓"}else{""}}}
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn tabs(nav: Navigation, roster: RwSignal<Snapshot>) -> impl IntoView {
    let disabled =
        Signal::derive_local(move || nav.disabled() || nav.state.with(|s| s.current.is_none()));
    view! {
        row(class="tabs",class:hidden=move ||nav.state.with(|s|s.current.is_none() && s.tab!=Tab::Processes)) {
            for item in move || [(Tab::Chat,"Chat"),(Tab::Outbox,"Peers"),(Tab::Context,"Context"),(Tab::Notebook,"Code"),(Tab::Edits,"Edits"),(Tab::Trace,"Trace")], key=|item:&(Tab,&str)|item.0 {
                column(class="tab",class:current=move ||nav.selected(item.0)) {
                    Button(variant=ButtonVariant::Ghost,disabled=disabled,on:click=move |_|nav.request(Action::View(item.0))) {
                        text {{item.1}}
                        text(class=if item.0==Tab::Outbox {"online"}else{"hidden"}) {{move || roster.with(|s| {
                            let count=s.members.iter().filter(|p|!p.local).count();
                            if !s.connected || s.folder.is_empty(){"–".to_string()}else if count==0{"0".to_string()}else{format!("● {count}")}
                        })}}
                    }
                }
            }
            spacer()
            text(class="phase") {{move ||if nav.selected(Tab::Processes){"Subprocesses · all workspaces"}else{""}}}
        }
    }
}
