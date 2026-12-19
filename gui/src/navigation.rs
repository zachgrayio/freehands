//! Native chrome. Actions are typed requests to the session, never pasted commands.
use crate::{grid::Face, roster::Snapshot};

use std::{collections::HashSet, path::PathBuf, sync::Arc};
use tokio::sync::{mpsc, watch};
use zgui::prelude::*;
use zgui::reactive::{LocalStorage, Memo, RenderEffect, RwSignal, Signal};
use zgui_ui::prelude::*;
use zgui_ui_icons::{
    prelude::*,
    set::{
        chevron::{CHEVRON_DOWN, CHEVRON_RIGHT},
        mark::PLUS,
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
    Worktree(PathBuf, String),
    Stop(String),
    Delete(String),
    Rename(String, String),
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
    confirm: RwSignal<bool, LocalStorage>,
    deletion: RwSignal<Option<SessionEntry>>,
    renaming: RwSignal<bool, LocalStorage>,
    rename_id: RwSignal<String>,
    title: RwSignal<String, LocalStorage>,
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
            confirm: RwSignal::new_local(false),
            deletion: RwSignal::new(None),
            renaming: RwSignal::new_local(false),
            rename_id: RwSignal::new(String::new()),
            title: RwSignal::new_local(String::new()),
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
const COG: IconData = IconData::new(
    "processes",
    24.,
    "M10 1H14L14.6 4L16 4.6L18.6 3L21 5.4L19.4 8L20 9.4L23 10V14L20 14.6L19.4 16L21 18.6L18.6 21L16 19.4L14.6 20L14 23H10L9.4 20L8 19.4L5.4 21L3 18.6L4.6 16L4 14.6L1 14V10L4 9.4L4.6 8L3 5.4L5.4 3L8 4.6L9.4 4ZM12 8A4 4 0 1 0 12 16A4 4 0 1 0 12 8Z",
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
            for item in move || [(Tab::Chat,"Chat"),(Tab::Outbox,"Peers"),(Tab::Context,"Context"),(Tab::Notebook,"OCaml"),(Tab::Edits,"Edits"),(Tab::Trace,"Trace")], key=|item:&(Tab,&str)|item.0 {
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

// Only the catalog is searched. Never open a worker or read a transcript to filter.
fn filtered(group: &Workspace, query: &str) -> Vec<SessionEntry> {
    if query.is_empty() || group.path.to_string_lossy().to_lowercase().contains(query) {
        return group.sessions.clone();
    }
    group
        .sessions
        .iter()
        .filter(|s| s.title.to_lowercase().contains(query))
        .cloned()
        .collect()
}

pub(super) fn sidebar(nav: Navigation) -> impl IntoView {
    let filter = RwSignal::new_local(String::new());
    let query = Memo::new(move |_| filter.with(|s| s.trim().to_lowercase()));
    view! {
        Sidebar(label="Workspace") {
            SidebarHeader {
                row(class="brand") {image(class="brand-icon",src=Some(crate::BRAND.url()),a11y:label="Freehands")}
                SidebarInput(value=filter,placeholder="Filter sessions",a11y:label="Filter sessions",on:key_down=move |ev| {
                    if matches!(ev.key,Key::Named(NamedKey::Escape)) {
                        filter.set(String::new());
                        nav.focus.focus();
                        ev.prevent_default();
                    }
                })
            }
            SidebarSeparator()
            SidebarContent {
                SidebarGroup {
                    SidebarGroupLabel {
                        text {"Workspaces"}
                        spacer()
                        text(class="active-count") {{move || nav.state.with(|s| {
                            let n = s.workspaces.iter().map(Workspace::active_count).sum::<usize>();
                            format!("{n} active")
                        })}}
                    }
                    SidebarGroupContent {SidebarMenu {
                        for group in move || nav.state.with(|s|s.workspaces.iter().map(|g|g.path.clone()).collect::<Vec<_>>()), key=|path:&PathBuf|path.clone() {
                            {workspace_group(nav, group,query)}
                        }
                    }}
                }
            }
            SidebarSeparator()
            SidebarFooter {
                SidebarMenu { SidebarMenuItem {
                    SidebarMenuButton(disabled=Signal::derive_local(move ||nav.disabled()),active=Signal::derive_local(move ||nav.selected(Tab::Processes)),on:click=move |_|nav.request(Action::View(Tab::Processes))) {
                        Icon(icon=COG) "Subprocesses"
                    }
                }}
            }
            SidebarRail()
        }
    }
}

fn workspace_group(nav: Navigation, path: PathBuf, query: Memo<String>) -> impl IntoView {
    // Keep expansion, menus and focus attached to the folder across status updates.
    let folder = path.clone();
    let sessions = Memo::new(move |_| {
        let q = query.get();
        nav.state.with(|s| {
            s.workspaces
                .iter()
                .find(|g| g.path == folder)
                .map(|g| filtered(g, &q))
                .unwrap_or_default()
        })
    });
    let full = path.display().to_string();
    let label = full.clone();
    let lower = full.to_lowercase();
    let filtering = move || query.with(|s| !s.is_empty());
    let hidden = move || sessions.with(Vec::is_empty) && query.with(|q| !lower.contains(q));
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
    let worktree = RwSignal::new_local(false);

    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    const SHOWN: usize = 5;
    let extra = move || sessions.with(|rows| rows.len().saturating_sub(SHOWN));
    let count_path = path.clone();
    let count = Memo::new(move |_| {
        nav.state.with(|s| {
            s.workspaces
                .iter()
                .find(|g| g.path == count_path)
                .map_or(0, Workspace::active_count)
        })
    });
    let repo = path.clone();
    let target = RwSignal::new(path.clone());
    let key = path.clone();
    let search_folded = RwSignal::new(false);
    let reset = RenderEffect::new(move |_| {
        query.get();
        search_folded.set(false);
    });
    on_cleanup_local(move || drop(reset));
    let folded = Signal::derive_local(move || {
        if filtering() {
            search_folded.get()
        } else {
            nav.folded.with(|paths| paths.contains(&key))
        }
    });
    // Keep a chosen search result visible when the filter is cleared, even
    // if it would normally fall below the five-row preview.
    let selected = Memo::new(move |_| {
        nav.state.with(|s| {
            s.workspaces
                .iter()
                .find(|w| w.path == repo)
                .and_then(|w| w.sessions.iter().enumerate().find(|(_, r)| r.active))
                .map(|(i, r)| (r.id.clone(), i))
        })
    });
    let reveal = RenderEffect::new(move |_| {
        if let Some((_, index)) = selected.get() {
            nav.folded.update(|paths| {
                paths.remove(&target.get_untracked());
            });
            if index >= SHOWN {
                more.set(true);
            }
        }
    });
    on_cleanup_local(move || drop(reveal));
    let disabled = Signal::derive_local(move || nav.disabled());
    view! {
        column(class="folder",class:hidden=hidden) {
            row(class="folder-header") {
                column(class="folder-title") {
                SidebarMenuItem {SidebarMenuButton(label=label,on:click=move |_| {
                    if filtering(){search_folded.update(|v|*v= !*v);return;}
                    nav.folded.update(|paths| {if !paths.remove(&path) {paths.insert(path.clone());}});
                }) {
                    Icon(icon=Signal::derive_local(move || if folded.get(){CHEVRON_RIGHT}else{CHEVRON_DOWN}),size=IconSize::Sm)
                    text(class="recent selected") {{name}}
                    spacer()
                    text(class="active-count",class:hidden=move ||count.get()==0) {{move ||format!("{} active",count.get())}}
                }}
                }
                DropdownMenu {
                    DropdownMenuTrigger(variant=ButtonVariant::Ghost,size=ButtonSize::IconSm,disabled=disabled,a11y:label="Create in workspace") {
                        Icon(icon=PLUS,size=IconSize::Sm)
                    }
                    DropdownMenuContent {
                        MenuItem(on_select=UnsyncCallback::new(move |()| {
                            let path=target.get_untracked();
                            nav.folded.update(|paths|{paths.remove(&path);});
                            nav.request(Action::NewIn(path));
                        })) {"New session"}
                        MenuItem(on_select=UnsyncCallback::new(move |()|worktree.set(true))) {"New worktree"}
                    }
                }
            }
            {worktree_dialog(nav,target,worktree)}
            text(class="folder-path") {{compact}}
            column(class="sessions",class:hidden=move ||folded.get()) {
                for id in move || {
                    let n=if folded.get(){0}else if more.get()||filtering(){usize::MAX}else{SHOWN};
                    sessions.with(|rows|rows.iter().take(n).map(|s|s.id.clone()).collect::<Vec<_>>())
                }, key=|id:&String|id.clone() {
                    {session_row(nav,sessions,id)}
                }
                column(class="more",class:hidden=move ||extra()==0 || filtering()) {
                    SidebarMenuItem {SidebarMenuButton(on:click=move |_|more.update(|show|*show = !*show)) {
                        text(class="phase") {{move || if more.get(){"Show fewer".to_string()}else{format!("Show {} more",extra())}}}
                    }}
                }
            }
        }
    }
}

fn session_row(nav: Navigation, sessions: Memo<Vec<SessionEntry>>, id: String) -> impl IntoView {
    let entry = Memo::new(move |_| sessions.with(|rows| rows.iter().find(|s| s.id == id).cloned()));
    let state = move || entry.with(|row| row.as_ref().map_or(AgentState::Stopping, |s| s.state));
    let disabled = Signal::derive_local(move || nav.disabled() || state() == AgentState::Stopping);
    let active = Signal::derive_local(move || entry.with(|r| r.as_ref().is_some_and(|s| s.active)));
    let local = move || state().running();
    view! {
        SidebarMenuItem {
            ContextMenu {
                ContextMenuTrigger(class="session-target") {
                    column(class="session-row",class:current=move ||active.get()) {
                    SidebarMenuButton(disabled=disabled,active=active,on:click=move |_| {
                        if let Some(row)=entry.get_untracked() {nav.request(Action::Resume(row.id));}
                    }) {
                        Icon(icon=CHAT,size=IconSize::Sm)
                        text(class="recent") {{move ||entry.with(|row|row.as_ref().map(|s|s.title.clone()).unwrap_or_default())}}
                        spacer()
                        text(class="phase",class:running=local,class:hidden=move ||state()==AgentState::Stopped) {{move ||state().label()}}
                    }
                    }
                }
                ContextMenuContent {
                    MenuItem(disabled=Signal::derive_local(move ||disabled.get() || state()==AgentState::Elsewhere),on_select=UnsyncCallback::new(move |()| {
                        if let Some(row)=entry.get_untracked() {
                            nav.rename_id.set(row.id);
                            nav.title.set(row.title);
                            nav.renaming.set(true);
                        }
                    })) {"Rename session…"}
                    MenuItem(disabled=disabled,on_select=UnsyncCallback::new(move |()| {
                        if let Some(row)=entry.get_untracked() {
                            nav.request(if local(){Action::Stop(row.id)}else{Action::Resume(row.id)});
                        }
                    })) {{move ||match state() {
                        AgentState::Elsewhere => "Try to open here",
                        AgentState::Stopped => "Start session",
                        AgentState::Starting => "Starting session…",
                        AgentState::Stopping => "Ending session…",
                        _ => "End session",
                    }}}
                    MenuSeparator()
                    MenuItem(disabled=Signal::derive_local(move ||disabled.get() || state()==AgentState::Elsewhere),destructive=true,on_select=UnsyncCallback::new(move |()| {
                        if let Some(row)=entry.get_untracked() {
                            nav.deletion.set(Some(row));
                            nav.confirm.set(true);
                        }
                    })) {"Delete session…"}
                }
            }
        }
    }
}

// Keep the target independent of changes to the catalog while the dialog is open.
pub(super) fn confirm_delete(nav: Navigation) -> impl IntoView {
    view! {
        AlertDialog(open=nav.confirm) {
            AlertDialogContent {
                AlertDialogHeader {
                    AlertDialogTitle {"Delete session?"}
                    AlertDialogDescription {{move || nav.deletion.with(|target| {
                        let Some(row) = target else {return String::new()};
                        format!("This will end “{}” ({}) if running and move its history to the session trash. Workspace files will not be deleted.",row.title,row.id.chars().take(8).collect::<String>())
                    })}}
                }
                AlertDialogFooter {
                    AlertDialogCancel {"Cancel"}
                    AlertDialogAction(variant=ButtonVariant::Destructive,on:click=move |_| {
                        if let Some(row)=nav.deletion.get_untracked() {nav.request(Action::Delete(row.id));}
                    }) {"Delete session"}
                }
            }
        }
    }
}

pub(super) fn rename_dialog(nav: Navigation) -> impl IntoView {
    let disabled =
        Signal::derive_local(move || nav.disabled() || nav.title.with(|s| s.trim().is_empty()));
    let rename = move || {
        if !disabled.get_untracked() {
            nav.request(Action::Rename(
                nav.rename_id.get_untracked(),
                nav.title.get_untracked().trim().to_string(),
            ));
            nav.renaming.set(false);
        }
    };
    view! {
        Dialog(open=nav.renaming) {
            DialogContent {
                DialogHeader {
                    DialogTitle {"Rename session"}
                    DialogDescription {"Change the title shown in the sidebar and session list."}
                }
                Input(value=nav.title,label="Session title",on_change=UnsyncCallback::new(move |s:String|nav.title.set(s)),on:key_down=move |ev| {
                    if matches!(ev.key,Key::Named(NamedKey::Enter)) {
                        ev.prevent_default();
                        rename();
                    }
                })
                DialogFooter {
                    DialogClose(variant=ButtonVariant::Outline) {"Cancel"}
                    Button(disabled=disabled,on:click=move |_|rename()) {"Rename"}
                }
            }
        }
    }
}

fn worktree_dialog(
    nav: Navigation,
    path: RwSignal<PathBuf>,
    open: RwSignal<bool, LocalStorage>,
) -> impl IntoView {
    let branch = RwSignal::new_local(String::new());
    view! {
        Dialog(open=open) {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_local_open_sessions_have_dots_and_count_as_active() {
        let mut group = Workspace {
            path: "project".into(),
            sessions: vec![],
        };
        for state in [
            AgentState::Stopped,
            AgentState::Starting,
            AgentState::Idle,
            AgentState::Working,
            AgentState::Stopping,
            AgentState::Elsewhere,
        ] {
            assert_eq!(state.label() == "●", state.running());
            group.sessions.push(SessionEntry {
                state,
                id: format!("{state:?}"),
                title: String::new(),
                active: false,
            });
        }
        assert_eq!(group.active_count(), 2);
    }

    #[test]
    fn filter_matches_path_or_title_without_losing_selection() {
        let group = Workspace {
            path: "Team/Client".into(),
            sessions: (0..8)
                .map(|i| SessionEntry {
                    id: i.to_string(),
                    title: format!("Session {i}"),
                    active: i == 7,
                    state: AgentState::Stopped,
                })
                .collect(),
        };
        assert_eq!(filtered(&group, ""), group.sessions);
        assert_eq!(filtered(&group, "team/cli"), group.sessions);
        assert_eq!(filtered(&group, "ion 7"), group.sessions[7..]);
        assert!(filtered(&group, "unmatched").is_empty());
    }
}
