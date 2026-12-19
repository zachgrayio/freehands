//! Native chrome. Actions are typed requests to the session, never pasted commands.
use crate::{grid::Face, roster::Snapshot};

use std::{collections::HashSet, path::PathBuf, sync::Arc};
use tokio::sync::{mpsc, watch};
use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RwSignal, Signal};
use zgui_ui::prelude::*;
use zgui_ui_icons::{
    prelude::*,
    set::{
        chevron::{CHEVRON_DOWN, CHEVRON_RIGHT},
        mark::PLUS,
        ui::SEARCH,
    },
};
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
    pub sessions: Vec<SessionEntry>,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AgentState {
    Stopped,
    Elsewhere,
    Idle,
    Working,
    Stopping,
}

impl AgentState {
    fn label(self) -> &'static str {
        match self {
            Self::Stopped => "",
            Self::Elsewhere => "Elsewhere",
            Self::Idle => "Idle",
            Self::Working => "Working",
            Self::Stopping => "Stopping",
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Chat,
    Peers,
    Outbox,
    Context,
    Notebook,
    Edits,
    Trace,
    Processes,
}

pub enum Action {
    View(Tab),
    Find,
    Worktree(PathBuf, String),
    Stop(String),
    NewIn(PathBuf),
    Resume(String),
    Theme(&'static str),
}

#[derive(Clone)]
pub(super) struct Chrome {
    pub theme: &'static str,
    pub ready: bool,
    pub tab: Tab,
    pub workspaces: Arc<Vec<Workspace>>,
    pub current: Option<String>,
}
impl Default for Chrome {
    fn default() -> Self {
        Self {
            theme: "phosphor",
            ready: false,
            tab: Tab::Chat,
            workspaces: Default::default(),
            current: None,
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
        "light" => Theme::light().with_css(include_str!("../assets/light.css")),
        "dark" => Theme::dark().with_css(include_str!("../assets/dark.css")),
        "midnight" => Preset::Midnight.dark(),
        "dracula" => Theme::dark().with_css(include_str!("../assets/dracula.css")),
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

#[derive(Clone, Copy)]
pub(super) struct Navigation {
    state: RwSignal<Chrome>,
    folded: RwSignal<HashSet<PathBuf>>,
    actions: RwSignal<mpsc::Sender<Action>>,

    focus: NodeRef,
    pub face: RwSignal<Face>,
    pub theme: RwSignal<Theme, LocalStorage>,
    pub scheme: RwSignal<ColorScheme, LocalStorage>,
}
impl Navigation {
    pub fn new(tx: mpsc::Sender<Action>, mut rx: watch::Receiver<Chrome>, focus: NodeRef) -> Self {
        let initial = rx.borrow_and_update().clone();
        let (scheme, theme) = tokens(initial.theme);
        let nav = Self {
            state: RwSignal::new(initial),
            folded: RwSignal::new(HashSet::new()),
            face: RwSignal::new(Face::initial()),
            theme: RwSignal::new_local(theme),
            scheme: RwSignal::new_local(scheme),
            actions: RwSignal::new(tx),

            focus,
        };
        let _task = spawn_local(async move {
            while rx.changed().await.is_ok() {
                let next = rx.borrow_and_update().clone();
                if nav.state.with_untracked(|s| s.theme != next.theme) {
                    let (scheme, theme) = tokens(next.theme);
                    nav.theme.set(theme);
                    nav.scheme.set(scheme);
                }
                if nav.state.with_untracked(|s| s.current != next.current)
                    && let Some(active) = next
                        .workspaces
                        .iter()
                        .find(|w| w.sessions.iter().any(|s| s.active))
                {
                    nav.folded.update(|paths| {
                        paths.remove(&active.path);
                    });
                }
                nav.state.set(next);
            }
        });
        nav
    }
    pub fn heading(self) -> String {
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
            self.actions.with_untracked(|tx| {
                let _ = tx.try_send(action);
            });
        }
        self.focus.focus();
    }
}

// Filled paths in the same 24-unit view box as the ZGUI icon set.
const CHAT: IconData = IconData::new("chat", 24., "M2 3H22V18H9L2 23ZM4 5V19L8 16H20V5Z");
const PEERS: IconData = IconData::new(
    "agents",
    24.,
    "M8 3A4 4 0 1 0 8 11A4 4 0 1 0 8 3 M17 5A3 3 0 1 0 17 11A3 3 0 1 0 17 5 M1 20Q1 13 8 13Q15 13 15 20Z M17 20Q17 15 14 13Q23 12 23 20Z",
);
const SWATCH: IconData = IconData::new(
    "theme",
    24.,
    "M12 2A10 10 0 1 0 12 22A10 10 0 1 0 12 2 M12 4A8 8 0 0 1 12 20Z",
);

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
            for item in move || [(Tab::Chat,"Chat"),(Tab::Peers,"Peers"),(Tab::Outbox,"Outbox"),(Tab::Context,"Context"),(Tab::Notebook,"OCaml"),(Tab::Edits,"Edits"),(Tab::Trace,"Trace")], key=|item:&(Tab,&str)|item.0 {
                column(class="tab",class:current=move ||nav.selected(item.0)) {
                    Button(variant=ButtonVariant::Ghost,disabled=disabled,on:click=move |_|nav.request(Action::View(item.0))) {
                        text {{item.1}}
                        text(class=if item.0==Tab::Peers {"online"}else{"hidden"}) {{move || roster.with(|s| {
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

pub(super) fn sidebar(nav: Navigation) -> impl IntoView {
    let inactive = Signal::derive_local(move || nav.state.with(|s| s.current.is_none()));
    view! {
        Sidebar(label="Workspace") {
            SidebarHeader {
                row(class="brand") {label(class="monogram") {"FH"} label {"Freehands"}}
                SidebarMenu {
                    SidebarMenuItem {SidebarMenuButton(disabled=inactive,on:click=move |_|nav.request(Action::Find)) {
                        Icon(icon=SEARCH) "Find in chat"
                    }}
                }
            }
            SidebarSeparator()
            SidebarContent {
                SidebarGroup {
                    SidebarGroupLabel {"Workspaces"}
                    SidebarGroupContent {SidebarMenu {
                        for group in move || nav.state.with(|s|s.workspaces.as_ref().clone()), key=|group:&Workspace|group.clone() {
                            {workspace_group(nav, group)}
                        }
                    }}
                }
            }
            SidebarSeparator()
            SidebarFooter {
                SidebarMenu { SidebarMenuItem {
                    SidebarMenuButton(disabled=Signal::derive_local(move ||nav.disabled()),active=Signal::derive_local(move ||nav.selected(Tab::Processes)),on:click=move |_|nav.request(Action::View(Tab::Processes))) {
                        Icon(icon=PEERS) "Subprocesses"
                    }
                }}
            }
            SidebarRail()
        }
    }
}

fn workspace_group(nav: Navigation, group: Workspace) -> impl IntoView {
    let Workspace { path, sessions } = group;
    let full = path.display().to_string();
    let label = full.clone();
    // Preserve the distinguishing end of long paths in the narrow rail.
    let compact = match full.char_indices().rev().nth(29) {
        Some((i, _)) => {
            let tail = &full[i..];
            let start = tail
                .find(std::path::MAIN_SEPARATOR)
                .filter(|&n| n < 12)
                .unwrap_or(0);
            format!("…{}", &tail[start..])
        }
        None => full,
    };
    let more = RwSignal::new(false);

    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    let live = sessions
        .iter()
        .filter(|s| s.state != AgentState::Stopped)
        .count();
    let shown = live.max(5);
    let extra = sessions.len().saturating_sub(shown);
    let working = sessions
        .iter()
        .filter(|s| s.state == AgentState::Working)
        .count();
    let count = if working > 0 {
        format!("{working} working")
    } else if live > 0 {
        format!("{live} live")
    } else {
        sessions.len().to_string()
    };
    let repo = path.clone();
    let key = path.clone();
    let folded = Signal::derive_local(move || nav.folded.with(|paths| paths.contains(&key)));
    let target = path.clone();
    let disabled = Signal::derive_local(move || nav.disabled());
    view! {
        column(class="folder") {
            SidebarMenuItem {SidebarMenuButton(label=label,on:click=move |_| {
                nav.folded.update(|paths| {if !paths.remove(&path) {paths.insert(path.clone());}});
            }) {
                Icon(icon=Signal::derive_local(move || if folded.get(){CHEVRON_RIGHT}else{CHEVRON_DOWN}),size=IconSize::Sm)
                text(class="recent selected") {{name}}
                spacer()
                text(class=if working>0 {"working"}else if live>0 {"live"}else{"phase"}) {{count}}
            }}
            text(class="folder-path") {{compact}}
            column(class="sessions",class:hidden=move ||folded.get()) {
                SidebarMenuItem {SidebarMenuButton(disabled=disabled,on:click=move |_|nav.request(Action::NewIn(target.clone()))) {
                    Icon(icon=PLUS,size=IconSize::Sm) "New session"
                }}
                {worktree_dialog(nav, repo)}
                for entry in move || {
                    let n=if folded.get(){0}else if more.get(){sessions.len()}else{shown};
                    sessions.iter().take(n).cloned().collect::<Vec<_>>()
                }, key=|entry:&SessionEntry|entry.clone() {
                    {session_row(nav,entry)}
                }
                column(class=if extra==0 {"hidden"}else{"more"}) {
                    SidebarMenuItem {SidebarMenuButton(on:click=move |_|more.update(|show|*show = !*show)) {
                        text(class="phase") {{move || if more.get(){"Show fewer".to_string()}else{format!("Show {extra} more")}}}
                    }}
                }
            }
        }
    }
}

fn session_row(nav: Navigation, entry: SessionEntry) -> impl IntoView {
    let SessionEntry {
        id,
        title,
        active,
        state,
    } = entry;
    let target = RwSignal::new(id.clone());
    let running = state != AgentState::Stopped;
    let disabled = Signal::derive_local(move || nav.disabled() || state == AgentState::Stopping);
    view! {
        SidebarMenuItem {
            ContextMenu {
                ContextMenuTrigger(class="session-target") {
                    SidebarMenuButton(disabled=disabled,active=active,on:click=move |_| {
                        nav.request(Action::Resume(id.clone()))
                    }) {
                        Icon(icon=CHAT,size=IconSize::Sm)
                        text(class="recent") {{title}}
                        spacer()
                        text(class=if state==AgentState::Working {"working"} else if running {"live"} else {"hidden"}) {{state.label()}}
                    }
                }
                ContextMenuContent {
                    MenuItem(disabled=disabled, destructive=running && state!=AgentState::Elsewhere, on_select=UnsyncCallback::new(move |()| {
                        nav.request(if running && state!=AgentState::Elsewhere {Action::Stop(target.get_untracked())}else{Action::Resume(target.get_untracked())});
                    })) {{if state==AgentState::Elsewhere {"Try to open here"}else if running {"Stop agent"}else{"Start agent"}}}
                }
            }
        }
    }
}

fn worktree_dialog(nav: Navigation, path: PathBuf) -> impl IntoView {
    let branch = RwSignal::new_local(String::new());
    let path = RwSignal::new(path);
    view! {
        Dialog {
            DialogTrigger(variant=ButtonVariant::Ghost,class="new-tree") {
                Icon(icon=PLUS,size=IconSize::Sm) "New worktree"
            }
            DialogContent {
                DialogHeader {
                    DialogTitle {"New worktree"}
                    DialogDescription {{format!("Create an isolated checkout from HEAD in {} and start a session there.",path.get_untracked().display())}}
                }
                Input(value=branch,label="Branch name",placeholder="Branch name (optional)",on_change=UnsyncCallback::new(move |s:String|branch.set(s)))
                DialogFooter {
                    DialogClose(variant=ButtonVariant::Outline) {"Cancel"}
                    DialogClose(on:click=move |_| {
                        nav.request(Action::Worktree(path.get_untracked(),branch.get_untracked().trim().to_string()));
                        branch.set(String::new());
                    }) {"Create and start"}
                }
            }
        }
    }
}
