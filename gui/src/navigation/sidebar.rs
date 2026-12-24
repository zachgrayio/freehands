//! Search and navigate workspaces without taking ownership of their sessions.
use super::dialogs::worktree_dialog;
use super::{Action, AgentState, Navigation, SessionEntry, Tab, Workspace};
use std::path::PathBuf;
use zgui::{
    prelude::*,
    reactive::{LocalStorage, Memo, RenderEffect, RwSignal, Signal},
};
use zgui_ui::prelude::*;
use zgui_ui_icons::{
    prelude::*,
    set::{
        chevron::{CHEVRON_DOWN, CHEVRON_RIGHT},
        mark::PLUS,
    },
};
// Filled paths in the same 24-unit view box as the ZGUI icon set.
const CHAT: IconData = IconData::new("chat", 24., "M2 3H22V18H9L2 23ZM4 5V19L8 16H20V5Z");
pub(super) const COG: IconData = IconData::new(
    "processes",
    24.,
    "M10 1H14L14.6 4L16 4.6L18.6 3L21 5.4L19.4 8L20 9.4L23 10V14L20 14.6L19.4 16L21 18.6L18.6 21L16 19.4L14.6 20L14 23H10L9.4 20L8 19.4L5.4 21L3 18.6L4.6 16L4 14.6L1 14V10L4 9.4L4.6 8L3 5.4L5.4 3L8 4.6L9.4 4ZM12 8A4 4 0 1 0 12 16A4 4 0 1 0 12 8Z",
);
// Only the catalog is searched. Never open a worker or read a transcript to filter.
pub(super) fn filtered(group: &Workspace, query: &str) -> Vec<SessionEntry> {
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

// The rail resizes the sidebar on drag; a click without movement still folds it.
#[derive(Clone, Copy)]
struct RailDrag {
    start_x: f32,
    start_w: f32,
    moved: RwSignal<bool, LocalStorage>,
}

// Keep every open session reachable even after selection changes or a
// generated title moves it below the first five alphabetical rows.
pub(super) fn preview(rows: &[SessionEntry]) -> impl Iterator<Item = &SessionEntry> {
    rows.iter()
        .enumerate()
        .filter(|(i, row)| *i < 5 || row.active || row.state != AgentState::Stopped)
        .map(|(_, row)| row)
}

pub(crate) fn sidebar(nav: Navigation) -> impl IntoView {
    let show_leftovers = RwSignal::new(false);
    let filter = RwSignal::new_local(String::new());
    let query = Memo::new(move |_| filter.with(|s| s.trim().to_lowercase()));
    let rail_drag = RwSignal::new_local(None::<RailDrag>);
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
                    ContextMenu {
                        ContextMenuTrigger(class="session-target") {
                            SidebarGroupLabel { text {"Workspaces"} }
                        }
                        ContextMenuContent {
                            MenuItem(on_select=UnsyncCallback::new(move |()| show_leftovers.update(|v| *v = !*v))) {
                                {move || if show_leftovers.get() { "Hide leftover folders" } else { "Show leftover folders" }}
                            }
                        }
                    }
                    SidebarGroupContent {SidebarMenu {
                        for group in move || nav.state.with(|s| workspace_paths(&s.workspaces,&s.leftovers,show_leftovers.get())), key=|path:&PathBuf|path.clone() {
                            {workspace_group(nav, group,query,filter)}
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
            SidebarRail(
                on:pointer_down=move |ev| {
                    if ev.button!=Some(PointerButton::Primary) {return;}
                    if SidebarContext::current().is_some_and(|c| !c.is_open()) {return;}
                    let start_x=ev.position.x.0;
                    let start_w=nav.sidebar_width.get_untracked();
                    rail_drag.set(Some(RailDrag{start_x,start_w,moved:RwSignal::new_local(false)}));
                    ev.capture_pointer();
                },
                on:pointer_move=move |ev| {
                    if let Some(drag)=rail_drag.get_untracked() {
                        let dx=ev.position.x.0-drag.start_x;
                        if dx.abs()>=2. {drag.moved.set(true);}
                        if drag.moved.get_untracked() {
                            nav.sidebar_width.set(super::sidebar_width(drag.start_w+dx));
                        }
                    }
                },
                on:pointer_up=move |ev| {
                    let moved=rail_drag.get_untracked().is_some_and(|d|d.moved.get_untracked());
                    rail_drag.set(None);
                    ev.release_pointer();
                    // A drag is a resize, not a click: stop the release from toggling the rail.
                    if moved {ev.prevent_default();}
                },
                on:pointer_cancel=move |ev| {
                    rail_drag.set(None);
                    ev.release_pointer();
                }
            )
        }
    }
}

pub(super) fn workspace_paths(
    groups: &[Workspace],
    leftovers: &[PathBuf],
    show: bool,
) -> Vec<PathBuf> {
    let mut paths: Vec<_> = groups.iter().map(|g| g.path.clone()).collect();
    if show {
        for path in leftovers {
            if !paths.contains(path) {
                paths.push(path.clone());
            }
        }
    }
    paths
}

// Remove worktree requires an empty checkout, including every subfolder.
// Otherwise offer Delete folder, which previews the affected sessions.
pub(super) fn empty_worktree(groups: &[Workspace], path: &std::path::Path) -> bool {
    groups.iter().any(|w| w.path == path && w.managed)
        && !groups
            .iter()
            .any(|w| w.path.starts_with(path) && !w.sessions.is_empty())
}

fn workspace_group(
    nav: Navigation,
    path: PathBuf,
    query: Memo<String>,
    filter: RwSignal<String, LocalStorage>,
) -> impl IntoView {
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
    let extra = move || sessions.with(|rows| rows.len() - preview(rows).count());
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
    // Only a selection change should reopen a manually folded folder.
    let selected = Memo::new(move |_| {
        nav.state.with(|s| {
            s.workspaces
                .iter()
                .find(|w| w.path == repo)
                .and_then(|w| w.sessions.iter().find(|r| r.active))
                .map(|r| r.id.clone())
        })
    });
    let reveal = RenderEffect::new(move |_| {
        if selected.get().is_some() {
            nav.folded.update(|paths| {
                paths.remove(&target.get_untracked());
            });
        }
    });
    on_cleanup_local(move || drop(reveal));
    let disabled = Signal::derive_local(move || nav.disabled());
    let new_session = UnsyncCallback::new(move |()| {
        let path = target.get_untracked();
        nav.folded.update(|paths| {
            paths.remove(&path);
        });
        filter.set(String::new());
        nav.request(Action::NewIn(path));
    });
    // Never infer emptiness from the filtered session preview.
    let has_sessions = move || {
        nav.state.with(|s| {
            target.with(|path| {
                s.workspaces
                    .iter()
                    .any(|w| &w.path == path && !w.sessions.is_empty())
            })
        })
    };
    let removable = move || {
        nav.state
            .with(|s| target.with(|path| empty_worktree(&s.workspaces, path)))
    };
    view! {
        SidebarMenuItem(class="folder",class:hidden=hidden) {
            ContextMenu {
                ContextMenuTrigger(class="session-target") {
                    column(class="session-target") {
                        row(class="folder-header") {
                            column(class="folder-title") {
                                SidebarMenuButton(label=label, on:click=move |_| {
                                    if filtering() {
                                        search_folded.update(|v| *v = !*v);
                                        return;
                                    }
                                    nav.folded.update(|paths| {
                                        if !paths.remove(&path) { paths.insert(path.clone()); }
                                    });
                                }) {
                                    Icon(icon=Signal::derive_local(move || {
                                        if folded.get() { CHEVRON_RIGHT } else { CHEVRON_DOWN }
                                    }), size=IconSize::Sm)
                                    text(class="recent selected") {{name}}
                                    spacer()
                                    text(class="active-count", class:hidden=move || count.get()==0) {
                                        {move || format!("{} active", count.get())}
                                    }
                                }
                            }
                            DropdownMenu {
                                DropdownMenuTrigger(variant=ButtonVariant::Ghost,size=ButtonSize::IconSm,disabled=disabled,a11y:label="Create in workspace") {
                                    Icon(icon=PLUS,size=IconSize::Sm)
                                }
                                DropdownMenuContent {
                                    MenuItem(on_select=new_session) {"New session"}
                                    MenuItem(on_select=UnsyncCallback::new(move |()|worktree.set(true))) {"New worktree"}
                                }
                            }
                        }
                        text(class="folder-path") {{compact}}
                    }
                }
                ContextMenuContent {
                    MenuItem(disabled=disabled,on_select=new_session) {"New session"}
                    MenuItem(disabled=disabled,on_select=UnsyncCallback::new(move |()|worktree.set(true))) {"New worktree"}
                    MenuSeparator()
                    if removable {
                        MenuItem(disabled=disabled,destructive=true,on_select=UnsyncCallback::new(move |()| {
                            nav.request(Action::InspectWorktree(target.get_untracked()));
                        })) {"Remove worktree…"}
                    } else {
                        MenuItem(disabled=Signal::derive_local(move || disabled.get() || !has_sessions()),destructive=true,on_select=UnsyncCallback::new(move |()| {
                            nav.request(Action::InspectSessions(target.get_untracked()));
                        })) {"Delete sessions…"}
                        MenuItem(disabled=disabled,destructive=true,on_select=UnsyncCallback::new(move |()| {
                            nav.request(Action::InspectFolder(target.get_untracked()));
                        })) {"Delete folder…"}
                    }
                }
            }
            {worktree_dialog(nav,target,worktree,filter)}
            SidebarMenuSub(class="sessions",class:hidden=move ||folded.get()) {
                for id in move || {
                    if folded.get() { Vec::new() } else {
                        sessions.with(|rows| if more.get() || filtering() {
                            rows.iter().map(|s|s.id.clone()).collect::<Vec<_>>()
                        } else {
                            preview(rows).map(|s|s.id.clone()).collect::<Vec<_>>()
                        })
                    }
                }, key=|id:&String|id.clone() {
                    {session_row(nav,sessions,id)}
                }
                SidebarMenuSubItem(class="more",class:hidden=move ||extra()==0 || filtering()) {
                    SidebarMenuSubButton(on:click=move |_|more.update(|show|*show = !*show)) {
                        text(class="phase") {{move || if more.get(){"Show fewer".to_string()}else{format!("Show {} more",extra())}}}
                    }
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
    let read_only =
        Signal::derive_local(move || disabled.get() || state() == AgentState::Elsewhere);
    let resume = move || {
        if let Some(row) = entry.get_untracked() {
            nav.request(Action::Resume(row.id));
        }
    };
    let title = move || entry.with(|row| row.as_ref().map(|s| s.title.clone()).unwrap_or_default());
    view! {
        SidebarMenuSubItem {
            ContextMenu {
                ContextMenuTrigger(class="session-target") {
                    SidebarMenuSubButton(disabled=disabled, active=active, on:click=move |_| resume()) {
                        Icon(icon=CHAT, size=IconSize::Sm)
                        text(class="recent") {{title}}
                        spacer()
                        text(class="phase", class:running=local, class:hidden=move || state()==AgentState::Stopped) {
                            {move || state().label()}
                        }
                    }
                }
                ContextMenuContent {
                    MenuItem(disabled=read_only,on_select=UnsyncCallback::new(move |()| {
                        if let Some(row) = entry.get_untracked() {
                            nav.rename_id.set(row.id);
                            nav.title.set(row.title);
                            nav.renaming.set(true);
                        }
                    })) {"Rename session…"}
                    MenuItem(disabled=disabled,on_select=UnsyncCallback::new(move |()| {
                        if let Some(row) = entry.get_untracked() {
                            nav.request(Action::Fork(row.id));
                        }
                    })) {"Fork session"}
                    MenuItem(disabled=disabled,on_select=UnsyncCallback::new(move |()| {
                        if let Some(row) = entry.get_untracked() {
                            nav.request(if local() { Action::Stop(row.id) } else { Action::Resume(row.id) });
                        }
                    })) {{move ||match state() {
                        AgentState::Elsewhere => "Try to open here",
                        AgentState::Stopped => "Start session",
                        AgentState::Starting => "Starting session…",
                        AgentState::Stopping => "Ending session…",
                        _ => "End session",
                    }}}
                    MenuSeparator()
                    MenuItem(disabled=read_only,destructive=true,on_select=UnsyncCallback::new(move |()| {
                        if let Some(row) = entry.get_untracked() {
                            nav.deletion.set(Some(row));
                            nav.confirm.set(true);
                        }
                    })) {"Delete session…"}
                }
            }
        }
    }
}
