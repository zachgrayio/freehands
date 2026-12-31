//! Native host for the Freehands TUI. No PTY, subprocess, or second GPU device.
#![recursion_limit = "512"]
mod grid;
pub use grid::{Bitmap, GridFrame, GridSize, Placement};

/// Workspace sidebar width in whole grid columns at the default zoom.
pub const SIDEBAR_COLUMNS: u16 = (navigation::SIDEBAR_WIDTH / grid::CELL + 0.5) as u16;
use zgui::reactive::RenderEffect;
mod input;
mod model;
mod navigation;
mod roster;
pub use navigation::{Action, AgentState, CleanupKind, SessionEntry, Workspace};
use navigation::{Chrome, Navigation};

use crossterm::event::{Event, MouseButton::Left, MouseEventKind as Mouse};
pub use model::{Member, Tab};
use ratatui::buffer::Buffer;
use roster::Binding;
use std::sync::Arc;
use tokio::sync::{mpsc, watch};
use zgui::{prelude::*, surface::SurfaceRenderCx};
use zgui_ui::prelude::*;
use zgui_ui_tokens::prelude::ThemeProviderProps;

/// Ordered window messages. An overflow is a barrier: the desktop must not
/// submit a partially received draft without user acknowledgement.
pub enum WindowInput {
    Event(Event),
    Overflow,
    Closed,
}

#[derive(Clone)]
struct Input(mpsc::Sender<WindowInput>);
impl Input {
    fn send(&self, event: Event) {
        // Never wait in a native callback. Reserve space for keys and button
        // releases during a drag, and report saturation in FIFO order.
        if matches!(event, Event::Mouse(m) if matches!(m.kind, Mouse::Drag(_)))
            && self.0.capacity() < 32
        {
            return;
        }
        if let Ok(slot) = self.0.try_reserve() {
            slot.send(if self.0.capacity() == 0 {
                WindowInput::Overflow
            } else {
                WindowInput::Event(event)
            });
        }
    }
}

#[test]
fn saturation_marks_the_draft_and_preserves_window_close() {
    let (tx, mut rx) = mpsc::channel(4);
    let close = tx.try_reserve().expect("close slot");
    let input = Input(tx.clone());
    for _ in 0..10 {
        input.send(Event::FocusGained);
    }
    close.send(WindowInput::Closed);
    for _ in 0..2 {
        assert!(matches!(
            rx.try_recv(),
            Ok(WindowInput::Event(Event::FocusGained))
        ));
    }
    assert!(matches!(rx.try_recv(), Ok(WindowInput::Overflow)));
    assert!(matches!(rx.try_recv(), Ok(WindowInput::Closed)));
}

/// Worker end of a pane. Only the most recent complete frame is retained.
pub struct Display<T> {
    size: watch::Receiver<GridSize>,
    frame: watch::Sender<Option<Arc<GridFrame>>>,
    invalidate: SurfaceInvalidator,
    bindings: watch::Sender<Binding<T>>,
    chrome: watch::Sender<Chrome>,
    actions: mpsc::Receiver<Action>,
}
impl<T> Display<T> {
    pub fn status(&mut self, theme: &'static str, ready: bool) {
        self.chrome.send_if_modified(|state| {
            if state.theme == theme && state.ready == ready {
                return false;
            }
            state.theme = theme;
            state.ready = ready;
            true
        });
        if !ready {
            while self.actions.try_recv().is_ok() {}
        }
    }
    pub fn offer_cleanup(&self, id: String, message: String, kind: CleanupKind) {
        self.chrome
            .send_modify(|s| s.cleanup = Some(navigation::CleanupOffer { id, message, kind }));
    }
    pub fn tab(&self, tab: Tab) {
        self.chrome.send_modify(|state| state.tab = tab);
    }
    pub fn workspaces(
        &self,
        groups: Vec<Workspace>,
        current: Option<String>,
        leftovers: &[std::path::PathBuf],
    ) {
        self.chrome.send_if_modified(|state| {
            if *state.workspaces == groups
                && state.current == current
                && state.leftovers.as_slice() == leftovers
            {
                return false;
            }
            state.leftovers = Arc::new(leftovers.to_vec());
            state.workspaces = Arc::new(groups);
            state.current = current;
            true
        });
    }
    pub async fn action(&mut self) -> Action {
        match self.actions.recv().await {
            Some(action) => action,
            None => std::future::pending().await,
        }
    }
    pub fn size(&self) -> (u16, u16) {
        self.size.borrow().cells
    }
    pub fn dimensions(&self) -> watch::Receiver<GridSize> {
        self.size.clone()
    }
    pub fn present_grid(&self, buffer: Buffer) {
        self.present(Arc::new(GridFrame {
            buffer,
            ..Default::default()
        }));
    }
    pub fn present(&self, frame: Arc<GridFrame>) {
        self.frame.send_replace(Some(frame));
        self.invalidate.invalidate();
    }
    pub fn listen(&self, folder: String, feed: Option<watch::Receiver<T>>) {
        self.bindings.send_if_modified(|current| {
            let same_feed = match (&current.feed, &feed) {
                (Some(old), Some(new)) => old.same_channel(new),
                (None, None) => true,
                _ => false,
            };
            if same_feed && current.folder == folder {
                return false;
            }
            *current = Binding { folder, feed };
            true
        });
    }
}

struct Pane {
    size: watch::Sender<GridSize>,
    frame: watch::Receiver<Option<Arc<GridFrame>>>,
    input: Input,
    painter: Option<grid::Painter>,
    face: watch::Sender<grid::Face>,
    zoom: watch::Sender<grid::Zoom>,
}
impl SurfaceRenderer for Pane {
    fn render(&mut self, cx: &mut SurfaceRenderCx<'_>) {
        let scale = cx.scale * self.zoom.borrow().factor();
        let cols = ((cx.size.width as f32 / (grid::CELL * scale)) as u16).max(1);
        let rows = ((cx.size.height as f32 / (grid::LINE * scale)) as u16).max(1);
        self.size.send_if_modified(|size| {
            let next = GridSize {
                cells: (cols, rows),
                scale,
                max_texture_dimension_2d: cx.device.limits().max_texture_dimension_2d,
            };
            if *size == next {
                return false;
            }
            *size = next;
            true
        });
        let frame = self.frame.borrow_and_update().clone();
        if let Some(frame) = frame {
            let face = *self.face.borrow();
            self.painter
                .get_or_insert_with(|| grid::Painter::new(cx))
                .draw(cx, &frame, face, scale);
        }
    }
}

fn workspace(
    pane: Pane,
    invalidate: SurfaceInvalidator,
    roster: RwSignal<roster::Snapshot>,
    state: watch::Receiver<Chrome>,
    actions: mpsc::Sender<Action>,
) -> impl IntoView {
    let clipboard = use_clipboard();
    let input = pane.input.clone();
    let frames = pane.frame.clone();
    let hint = RwSignal::new("");
    let face = pane.face.clone();
    let zoom = RwSignal::new(grid::Zoom::default());
    let surface_zoom = pane.zoom.clone();
    let surface = zgui::elements::surface()
        .class("grid")
        .renderer_with_invalidator(pane, &invalidate);
    let focus = NodeRef::new();
    let nav = Navigation::new(actions, state, focus);
    let change_font = RenderEffect::new(move |_| {
        let next = nav.face.get();
        let size = zoom.get();
        let changed = surface_zoom.send_replace(size) != size;
        if face.send_replace(next) != next || changed {
            invalidate.invalidate();
        }
    });
    on_cleanup_local(move || drop(change_font));
    let theme = nav.theme;
    let scheme = nav.scheme;
    let mounted = RenderEffect::new(move |_| {
        if focus.get().is_some() {
            focus.focus();
        }
    });
    on_cleanup_local(move || drop(mounted));
    let field = NodeRef::new();
    let dragging = RwSignal::new(false);
    let down = input.clone();
    let up = input.clone();
    let drag = input.clone();
    let wheel = input.clone();
    view! {
        ThemeProvider(
            light = theme, dark = theme, scheme = scheme
        ) {
            SidebarProvider(class="workspace",collapse=SidebarCollapse::Offcanvas,shortcut=false,
                var:--zui-sidebar-width=move || Some(format!("{}px",nav.sidebar_width.get()))) {
                {navigation::sidebar(nav)}
                {navigation::confirm_delete(nav)}
                {navigation::confirm_cleanup(nav)}
                {navigation::rename_dialog(nav)}
                SidebarInset(class="main") {
                    row(class="toolbar") {
                        SidebarTrigger()
                        text(class="heading") {{move || nav.heading()}}
                        spacer()
                        row { {navigation::appearance(nav)} {navigation::settings(nav)} }
                    }
                    {navigation::tabs(nav,roster)}
                    column(class="pane",node_ref=focus,tabindex=Focus::Sequential,a11y:role=Role::Group,a11y:label="Freehands session",
                    on:key_down=move |ev| {
                        hint.set("");
                        let key=if ev.modifiers.primary() {&ev.key_without_modifiers} else {&ev.key};
                        if ev.modifiers.primary() && !ev.modifiers.alt()
                            && let Some(next) = [ev.key.inserted_text(), key.inserted_text()].into_iter().flatten()
                                .find_map(|s|zoom.get_untracked().shortcut(s)) {
                            ev.prevent_default();
                            ev.stop_propagation();
                            zoom.set(next);
                        } else if ev.modifiers.primary() && key.inserted_text()==Some("v") {
                            ev.prevent_default();
                            let tx=input.clone();
                            clipboard.read_text(ClipboardKind::Standard,move |text| {
                                if let Some(text)=text.filter(|t| !t.is_empty()) {tx.send(Event::Paste(text));}
                                else {
                                    // Only the chat composer handles image paste. Preserve normal
                                    // text delivery (including Wayland) in every other field.
                                    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
                                    tx.send(Event::Key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL)));
                                }
                            });
                        } else if let Some(event)=input::key(key,ev.modifiers) {
                            ev.prevent_default();
                            input.send(event);
                        }
                    }) {
                    column(class="grid",node_ref=field,
                        on:pointer_down=move |ev| {
                            if ev.button!=Some(PointerButton::Primary) {return;}
                            hint.set("");
                            focus.focus();
                            ev.capture_pointer();
                            dragging.set(true);
                            if let Some(e)=input::mouse(field,zoom.get_untracked(),ev.position.x.0,ev.position.y.0,Mouse::Down(Left)) {down.send(e);}
                        },
                        on:pointer_move=move |ev| {
                            let kind = if dragging.get_untracked() { Mouse::Drag(Left) } else { Mouse::Moved };
                            let Some(Event::Mouse(m)) = input::mouse(field,zoom.get_untracked(),ev.position.x.0,ev.position.y.0,kind) else {return};
                            if kind == Mouse::Moved {
                                let pos = ratatui::layout::Position::new(m.column, m.row);
                                let next = frames.borrow().as_ref().and_then(|frame| frame.hints.iter()
                                    .find(|(area,_)| area.contains(pos)).map(|(_,text)| *text)).unwrap_or("");
                                if hint.get_untracked() != next {hint.set(next);}
                            } else { drag.send(Event::Mouse(m)); }
                        },
                        on:pointer_leave=move |_| hint.set(""),
                        on:pointer_up=move |ev| {
                            if !dragging.get_untracked() {return;}
                            dragging.set(false);
                            ev.release_pointer();
                            if let Some(e)=input::mouse(field,zoom.get_untracked(),ev.position.x.0,ev.position.y.0,Mouse::Up(Left)) {up.send(e);}
                        },
                        on:pointer_cancel=move |ev| {dragging.set(false);ev.release_pointer();},
                        on:wheel=move |ev| {
                            let delta=ev.delta.to_pixels(zgui::geom::CssPx(grid::LINE * zoom.get_untracked().factor())).height.0;
                            if delta==0. {return;}
                            let kind=if delta>0. {Mouse::ScrollDown} else {Mouse::ScrollUp};
                            if let Some(e)=input::mouse(field,zoom.get_untracked(),ev.position.x.0,ev.position.y.0,kind) {wheel.send(e);}
                            ev.prevent_default();
                        }
                    ) {
                        {surface.into_view()}
                        text(class="grid-tip", class:hidden=move || hint.get().is_empty()) {{move || hint.get()}}
                    }
                    }
                }
            }
        }
    }
}

// ZGUI drives these subscriptions inside a single poll of Tokio's main future.
// Tokio never replenishes that poll's cooperative budget while the window is
// open. Without this boundary, watch::changed eventually stays pending forever.
fn subscribe_on_ui(future: impl Future<Output = ()> + 'static) {
    let _task = spawn_local(tokio::task::unconstrained(future));
}

/// Run the window on the caller's main thread and join the session after input EOF.
pub fn run<T: Clone + Send + Sync + 'static>(
    project: fn(&T) -> Vec<Member>,
    worker: impl FnOnce(Display<T>, mpsc::Receiver<WindowInput>) -> anyhow::Result<()> + Send,
) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel(1026);
    // Even a saturated queue must accept window close without blocking.
    let close = tx.try_reserve()?;
    let keys = Input(tx.clone());
    let (size, size_rx) = watch::channel(GridSize {
        cells: (100, 30),
        scale: 1.,
        max_texture_dimension_2d: 2048,
    });
    let (frame, frame_rx) = watch::channel(None);
    let (bindings, binding_rx) = watch::channel(Binding {
        folder: String::new(),
        feed: None,
    });
    let invalidate = SurfaceInvalidator::new();
    let (chrome, state) = watch::channel(Chrome::default());
    let (actions_tx, actions) = mpsc::channel(128);
    let display = Display {
        chrome,
        actions,
        size: size_rx,
        frame,
        bindings,
        invalidate: invalidate.clone(),
    };
    std::thread::scope(|scope| {
        let session = scope.spawn(move || worker(display, rx));
        let window = launch(move || {
            let pane = Pane {
                input: keys.clone(),
                size: size.clone(),
                frame: frame_rx.clone(),
                painter: None,
                face: watch::channel(grid::Face::initial()).0,
                zoom: watch::channel(grid::Zoom::default()).0,
            };
            workspace(
                pane,
                invalidate.clone(),
                roster::subscribe(binding_rx.clone(), project),
                state.clone(),
                actions_tx.clone(),
            )
        });
        close.send(WindowInput::Closed);
        session
            .join()
            .map_err(|_| anyhow::anyhow!("Session worker panicked"))??;
        window.map_err(|e| anyhow::anyhow!("GUI: {e}"))
    })
}
const PHOSPHOR: &str = include_str!("../assets/phosphor.css");
const STYLE: &str = css!("
.workspace {
    height:100vh; width:100vw; overflow:hidden;
    color:var(--zui-color-foreground); background-color:var(--zui-color-background);
    font-family:var(--zui-type-family-sans); font-size:14px;
}
.workspace {--zui-sidebar-width:268px;}
.brand {padding:12px 8px 18px;}
.brand-icon {width:96px;height:48px;border-radius:7px;}
.hidden {display:none;}
.theme-entry {align-items:center;flex:1;gap:24px;}
.selected {font-weight:600;}
.tabs {padding:0 12px 2px;align-items:center;border-bottom:1px solid var(--zui-color-border);}
.tabs.hidden {display:none;}
.tab {border-bottom:3px solid transparent;}
.tab.current {border-bottom:3px solid var(--zui-color-primary);font-weight:600;}
.online {color:#21b66a;font-size:12px;}
.phase {color:var(--zui-color-muted-foreground);font-size:12px;}
.claims {color:var(--zui-color-muted-foreground);font-size:12px;white-space:pre-wrap;overflow-wrap:anywhere;}
.main {min-width:0;min-height:0;overflow:hidden;}
.toolbar {height:56px;align-items:center;gap:12px;padding:0 16px;border-bottom:1px solid var(--zui-color-border);}
.session-target {width:100%;min-width:0;}
.folder-header {align-items:center;min-width:0;}
.folder-title {flex:1;min-width:0;}
.folder.hidden {display:none;}
.active-count,.phase.running {color:#21b66a;font-size:12px;font-weight:600;flex-shrink:0;}
.phase.running {font-size:14px;}
.folder {min-width:0;flex-shrink:0;}
.sessions.hidden,.more.hidden,.phase.hidden,.active-count.hidden {display:none;}
.folder-path {color:var(--zui-color-muted-foreground);font-size:11px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;padding:0 8px 4px 24px;}
.heading,.recent {overflow:hidden;white-space:nowrap;text-overflow:ellipsis;min-width:0;}
.heading {font-size:14px;font-weight:600;}
.pane {flex:1;min-width:0;min-height:0;padding:8px;background-color:var(--zui-color-background);}
.grid {flex:1;width:100%;min-height:0;overflow:hidden;}
.grid-tip {position:absolute;right:16px;bottom:4px;background-color:var(--zui-color-background);color:var(--zui-color-foreground);border:1px solid var(--zui-color-border);padding:4px 8px;border-radius:5px;font-size:13px;}");

const ICON: &[u8] = include_bytes!("../../icons/freehands.png");
// Keep the registered URL alive while ZGUI decodes the sidebar asynchronously.
static BRAND: std::sync::LazyLock<zgui_image::ImageBytes> = std::sync::LazyLock::new(|| {
    zgui_image::ImageBytes::new(include_bytes!("../../icons/sidebar.png").as_slice())
});

fn launch<V: IntoView>(root: impl FnMut() -> V + 'static) -> Result<(), zgui::Error> {
    let fonts = Fonts::system();
    for face in [
        include_bytes!("../assets/Geist-400.ttf").as_slice(),
        include_bytes!("../assets/Geist-600.ttf").as_slice(),
    ] {
        fonts
            .register(Arc::new(face), Some("Geist"))
            .expect("embedded Geist font");
    }
    let icon = zgui_image::decode_scaled(ICON, 256, Default::default()).expect("embedded icon");
    let icon = WindowIcon::from_rgba(
        Arc::unwrap_or_clone(icon.texels),
        icon.size.width,
        icon.size.height,
    )
    .expect("RGBA icon");
    app()
        .with_application_id("io.github.zachgrayio.Freehands")
        .with_icon(icon)
        .with_fonts(fonts)
        .with_title("Freehands")
        .with_size(1220., 760.)
        .with_stylesheet(STYLE)
        .run(root)
}

#[test]
fn gallery_tokens_match_the_pinned_zgui_schema() {
    for css in [
        PHOSPHOR,
        include_str!("../assets/light.css"),
        include_str!("../assets/dark.css"),
        include_str!("../assets/dracula.css"),
    ] {
        let mut theme = zgui_ui_tokens::Theme::dark();
        let unknown: Vec<_> = css
            .lines()
            .filter(|line| line.starts_with("--zui-") && theme.apply_css(line) == 0)
            .collect();
        assert!(unknown.is_empty(), "{unknown:?}");
    }
}
