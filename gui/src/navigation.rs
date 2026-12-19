//! Native chrome. Actions are typed requests to the session, never pasted commands.
use crate::{
    Input,
    roster::{Member, Snapshot},
};
use crossterm::event::{Event, KeyCode};
use tokio::sync::{mpsc, watch};
use zgui::prelude::*;
use zgui::reactive::{LocalStorage, RwSignal, Signal};
use zgui_ui::prelude::*;
use zgui_ui_icons::{
    prelude::*,
    set::{chevron::CHEVRON_DOWN, mark::PLUS, ui::SEARCH},
};
use zgui_ui_tokens::{ColorScheme, Preset, Theme};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Recent {
    pub id: String,
    pub title: String,
    pub project: String,
}

pub enum Action {
    New,
    Browse,
    Resume(String),
    Theme(&'static str),
}

#[derive(Clone)]
pub(super) struct Chrome {
    pub theme: &'static str,
    pub ready: bool,
    pub recent: Vec<Recent>,
}
impl Default for Chrome {
    fn default() -> Self {
        Self {
            theme: "phosphor",
            ready: false,
            recent: vec![],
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
    actions: RwSignal<mpsc::Sender<Action>>,
    keys: RwSignal<Input>,
    focus: NodeRef,
    pub theme: RwSignal<Theme, LocalStorage>,
    pub scheme: RwSignal<ColorScheme, LocalStorage>,
}
impl Navigation {
    pub fn new(
        tx: mpsc::Sender<Action>,
        mut rx: watch::Receiver<Chrome>,
        focus: NodeRef,
        input: Input,
    ) -> Self {
        let initial = rx.borrow_and_update().clone();
        let (scheme, theme) = tokens(initial.theme);
        let nav = Self {
            state: RwSignal::new(initial),
            theme: RwSignal::new_local(theme),
            scheme: RwSignal::new_local(scheme),
            actions: RwSignal::new(tx),
            keys: RwSignal::new(input),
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
    fn hotkey(self, n: u8) {
        self.keys.with_untracked(|tx| {
            let _ = tx.send(Some(Event::Key(KeyCode::F(n).into())));
        });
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
const CONTEXT: IconData = IconData::new(
    "context",
    24.,
    "M2 6H7V4H9V10H7V8H2Z M11 6H22V8H11Z M2 16H13V14H15V20H13V18H2Z M17 16H22V18H17Z",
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
            }
        }
    }
}

pub(super) fn sidebar(nav: Navigation, roster: RwSignal<Snapshot>) -> impl IntoView {
    let disabled = Signal::derive_local(move || nav.disabled());
    view! {
        Sidebar(label="Workspace") {
            SidebarHeader {
                row(class="brand") {label(class="monogram") {"FH"} label {"Freehands"}}
                SidebarMenu {
                    SidebarMenuItem {SidebarMenuButton(disabled=disabled,on:click=move |_|nav.request(Action::New)) {
                        Icon(icon=PLUS) "New session"
                    }}
                    SidebarMenuItem {SidebarMenuButton(disabled=disabled,on:click=move |_|nav.request(Action::Browse)) {
                        Icon(icon=CHAT) "All sessions"
                    }}
                    SidebarMenuItem {SidebarMenuButton(on:click=move |_|nav.hotkey(4)) {
                        Icon(icon=SEARCH) "Find in chat"
                    }}
                }
            }
            SidebarSeparator()
            SidebarContent {
                SidebarGroup {
                    SidebarGroupLabel {"Workspace"}
                    SidebarGroupContent {
                        SidebarMenu {
                            SidebarMenuItem {
                                SidebarMenuButton(on:click=move |_|nav.hotkey(2)) {
                                    Icon(icon=PEERS) "Live agents"
                                }
                                SidebarMenuBadge {text {{move || roster.with(|s|if s.connected {s.members.len().to_string()} else {"–".into()})}}}
                            }
                            for peer in move ||roster.with(|s|s.members.clone()), key=|peer:&Member|peer.clone() {
                                column(class=if peer.paths.is_empty() {"member"} else {"member editing"}) {
                                    row(class="member-name") {
                                        label {{if peer.local {"You".to_owned()} else {peer.id.clone()}}}
                                        text(class="phase") {{peer.phase.clone()}}
                                    }
                                    text(class=if peer.details().is_empty() {"hidden"} else {"claims"}) {{peer.details()}}
                                }
                            }
                        }
                    }
                }
                SidebarGroup {
                    SidebarGroupLabel {"Recent sessions"}
                    text(class="empty",class:hidden=move || nav.state.with(|s|!s.recent.is_empty())) {"No recent sessions"}
                    SidebarGroupContent {SidebarMenu {
                        for entry in move || nav.state.with(|s|s.recent.clone()), key=|entry:&Recent|entry.clone() {
                            SidebarMenuItem {
                                SidebarMenuButton(disabled=disabled, on:click=move |_|nav.request(Action::Resume(entry.id.clone()))) {
                                    Icon(icon=CHAT,size=IconSize::Sm)
                                    text(class="recent") {{format!("{}  /  {}",entry.project,entry.title)}}
                                }
                            }
                        }
                    }}
                }
            }
            SidebarSeparator()
            SidebarFooter {
                SidebarMenu {
                    SidebarMenuItem {SidebarMenuButton(on:click=move |_|nav.hotkey(6)) {
                        Icon(icon=CONTEXT) "Context settings"
                    }}
                }
            }
            SidebarRail()
        }
    }
}
