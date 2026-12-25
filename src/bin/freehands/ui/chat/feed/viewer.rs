//! A private feed keeps the file's viewport, links and image jobs separate
//! from the live conversation. Closing it never mutates the chat scrollback.
use super::{Feed, Kind, Scroll, clean, local};
use crate::ui::{
    chat::{Input, Ui, theme::Palette},
    shared::syntax::Cell,
};
use crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton::Left, MouseEventKind as Mouse,
};
use ratatui::prelude::*;
use std::path::Path;
use tokio::task::{JoinHandle, JoinSet};

const MAX_DOCUMENT: u64 = 1 << 20;

#[derive(Clone, Copy)]
enum ZoomAction {
    Out,
    In,
    Fit,
    Native,
}

pub(in crate::ui::chat) struct Viewer {
    name: String,
    image: bool,
    view: super::images::ImageView,
    controls: Vec<(Rect, ZoomAction)>,
    pub(in crate::ui::chat) feed: Feed,
    loading: Option<JoinHandle<Option<Feed>>>,
}

fn web_url(link: &str) -> Option<reqwest::Url> {
    let (scheme, _) = link.split_once("://")?;
    if !super::links::web_scheme(scheme) {
        return None;
    }
    reqwest::Url::parse(link).ok().filter(|url| url.has_host())
}

#[cfg(all(not(test), target_os = "linux"))]
fn has_graphical_browser_display() -> bool {
    [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "WSL_DISTRO_NAME",
        "WSL_INTEROP",
    ]
    .iter()
    .any(|var| std::env::var_os(var).is_some_and(|v| !v.is_empty()))
}

fn launch_browser(url: String) -> Option<String> {
    #[cfg(test)]
    {
        let _ = url;
        None
    }
    #[cfg(not(test))]
    {
        #[cfg(target_os = "linux")]
        if !has_graphical_browser_display() {
            return Some("No graphical display available".into());
        }
        let mut options = webbrowser::BrowserOptions::new();
        options.with_suppress_output(true);
        webbrowser::open_browser_with_options(webbrowser::Browser::Default, &url, &options)
            .err()
            .map(|error| clean(&error.to_string()))
    }
}

pub(in crate::ui::chat) async fn browser_error(jobs: &mut JoinSet<Option<String>>) -> String {
    loop {
        if jobs.is_empty() {
            return std::future::pending().await;
        }
        match jobs.join_next().await {
            Some(Ok(Some(error))) => return error,
            Some(Ok(None)) => continue,
            Some(Err(error)) => return clean(&error.to_string()),
            None => return std::future::pending().await,
        }
    }
}

impl Ui {
    pub(in crate::ui::chat) fn open_link(&mut self, link: String) {
        if let Some(url) = web_url(&link) {
            let url = url.to_string();
            self.browser.spawn_blocking(move || launch_browser(url));
            return;
        }
        let source = self
            .viewer
            .as_ref()
            .map_or(&self.feed, |viewer| &viewer.feed);
        match Viewer::open(source, &link) {
            Ok(viewer) => {
                self.feed.images.hide();
                self.viewer = Some(Box::new(viewer));
            }
            Err(message) => self.interaction.notify(message),
        }
    }

    pub(in crate::ui::chat) fn viewer_input(&mut self, event: Event) -> Input {
        let Some(viewer) = &mut self.viewer else {
            return Input::None;
        };
        let selection = &mut self.interaction.selection;
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                selection.cancel();
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Char('q' | 'c' | 'C') if ctrl => {
                        self.viewer = None;
                        return self.prompt.input(event);
                    }
                    KeyCode::Esc => {
                        self.viewer = None;
                        return Input::None;
                    }
                    _ if viewer.image => viewer.image_key(key.code),
                    KeyCode::Up => viewer.feed.scroll(Scroll::Lines(-1)),
                    KeyCode::Down => viewer.feed.scroll(Scroll::Lines(1)),
                    KeyCode::PageUp => viewer.feed.scroll(Scroll::PageUp),
                    KeyCode::PageDown => viewer.feed.scroll(Scroll::PageDown),
                    KeyCode::Home => viewer.feed.scroll(Scroll::First),
                    KeyCode::End => viewer.feed.scroll(Scroll::Latest),
                    _ => return Input::None,
                }
            }
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    Mouse::ScrollUp if viewer.image => {
                        if m.modifiers.contains(KeyModifiers::CONTROL) {
                            viewer.zoom(ZoomAction::In);
                        } else if m.modifiers.contains(KeyModifiers::SHIFT) {
                            viewer.pan_fraction(-1, 0, 8);
                        } else {
                            viewer.pan_fraction(0, -1, 8);
                        }
                    }
                    Mouse::ScrollDown if viewer.image => {
                        if m.modifiers.contains(KeyModifiers::CONTROL) {
                            viewer.zoom(ZoomAction::Out);
                        } else if m.modifiers.contains(KeyModifiers::SHIFT) {
                            viewer.pan_fraction(1, 0, 8);
                        } else {
                            viewer.pan_fraction(0, 1, 8);
                        }
                    }
                    Mouse::ScrollLeft if viewer.image => viewer.pan_fraction(-1, 0, 8),
                    Mouse::ScrollRight if viewer.image => viewer.pan_fraction(1, 0, 8),
                    Mouse::ScrollUp => viewer.feed.scroll(Scroll::Lines(-3)),
                    Mouse::ScrollDown => viewer.feed.scroll(Scroll::Lines(3)),
                    Mouse::Down(Left) => selection.begin(pos),
                    Mouse::Drag(Left) => selection.extend(pos),
                    Mouse::Up(Left) if selection.release_is_click(pos) => {
                        if let Some(&(_, action)) =
                            viewer.controls.iter().find(|(rect, _)| rect.contains(pos))
                        {
                            viewer.zoom(action);
                        } else if let Some(link) = viewer
                            .feed
                            .link_at(pos, self.theme.palette())
                            .map(str::to_owned)
                        {
                            self.open_link(link);
                        }
                    }
                    _ => (),
                }
            }
            Event::Resize(..) | Event::FocusLost => selection.cancel(),
            _ => (),
        }
        Input::None
    }
}

impl Viewer {
    fn open(source: &Feed, link: &str) -> Result<Self, &'static str> {
        let root = source
            .images
            .root
            .clone()
            .ok_or("File previews require a trusted folder")?;
        let base = source.document.as_deref().unwrap_or(Path::new(""));
        let path =
            local::resolve(&root, base, link).ok_or("Not a workspace file or HTTP(S) link")?;
        let name = clean(&path.to_string_lossy());
        let mut feed = Feed::default();
        feed.configure_images(source.images.target.clone(), &root, true);
        if super::images::supported(&path) {
            let image = feed
                .images
                .viewer_file(&name)
                .ok_or("Image previews are disabled")?;
            feed.push(Kind::Image(Box::new(image)), "");
            return Ok(Self {
                name,
                image: true,
                view: Default::default(),
                controls: Vec::new(),
                feed,
                loading: None,
            });
        }
        let is_markdown = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| {
                matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx")
            });
        // File I/O, Markdown parsing and syntax highlighting stay off the
        // input loop. An abandoned load has no access to the replacement UI.
        let loading = tokio::task::spawn_blocking(move || {
            let bytes = local::read_file(&root, &path, MAX_DOCUMENT)?;
            let text = std::str::from_utf8(&bytes).ok()?;
            if text.contains('\0') {
                return None;
            }
            feed.document = Some(path.parent()?.to_owned());
            if is_markdown {
                let raw = clean(text);
                feed.markdown_rows(&raw, 0);
            } else {
                let source = Cell::for_path(clean(text.strip_suffix('\n').unwrap_or(text)), &path);
                for (i, line) in source.source_lines().into_iter().enumerate() {
                    feed.push(Kind::Source(i + 1), line);
                }
            }
            feed.scroll(Scroll::First);
            Some(feed)
        });
        Ok(Self {
            name,
            image: false,
            view: Default::default(),
            controls: Vec::new(),
            feed: Feed::default(),
            loading: Some(loading),
        })
    }

    fn zoom(&mut self, action: ZoomAction) {
        let metrics = self.feed.images.metrics(0);
        match action {
            ZoomAction::In => self.view.zoom_in(metrics),
            ZoomAction::Out => self.view.zoom_out(metrics),
            ZoomAction::Fit => self.view.reset_fit(),
            ZoomAction::Native => self.view.set_native(),
        }
    }

    fn pan_fraction(&mut self, dir_x: i32, dir_y: i32, divisor: i32) {
        let Some(metrics) = self.feed.images.metrics(0) else {
            return;
        };
        let step_x = (i32::from(metrics.viewport.width) / divisor).max(24);
        let step_y = (i32::from(metrics.viewport.height) / divisor).max(24);
        self.view.pan(dir_x * step_x, dir_y * step_y, Some(metrics));
    }

    fn image_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('+' | '=') => self.zoom(ZoomAction::In),
            KeyCode::Char('-' | '_') => self.zoom(ZoomAction::Out),
            KeyCode::Char('0') => self.zoom(ZoomAction::Fit),
            KeyCode::Char('1') => self.zoom(ZoomAction::Native),
            KeyCode::Left => self.pan_fraction(-1, 0, 8),
            KeyCode::Right => self.pan_fraction(1, 0, 8),
            KeyCode::Up => self.pan_fraction(0, -1, 8),
            KeyCode::Down => self.pan_fraction(0, 1, 8),
            KeyCode::PageUp => self.pan_fraction(0, -1, 2),
            KeyCode::PageDown => self.pan_fraction(0, 1, 2),
            KeyCode::Home => {
                self.view.pan_x = 0;
                self.view.pan_y = 0;
            }
            _ => (),
        }
    }

    pub(in crate::ui::chat) fn draw(&mut self, f: &mut Frame, p: Palette) {
        self.controls.clear();
        let [title, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(f.area());
        f.render_widget(
            Line::from(format!(" {}", self.name))
                .bold()
                .fg(p.accent)
                .bg(p.panel),
            title,
        );
        if self.image {
            let metrics = self.feed.images.metrics(0);
            if let Some(metrics) = metrics {
                self.view.clamp_pan(metrics);
            }
            let pct = self.view.effective_percent(metrics);
            let label = match self.view.zoom {
                super::images::ImageZoom::Fit => format!("Fit {pct}%"),
                super::images::ImageZoom::Percent(_) => format!("{pct}%"),
            };
            let items: [(&str, Option<ZoomAction>); 5] = [
                ("[-] ", Some(ZoomAction::Out)),
                (&label, None),
                (" [+]", Some(ZoomAction::In)),
                (" [Fit]", Some(ZoomAction::Fit)),
                (" [100%]", Some(ZoomAction::Native)),
            ];
            let total: usize = items.iter().map(|(s, _)| s.len()).sum::<usize>() + 1;
            if usize::from(title.width) > self.name.len() + total + 3 {
                let mut x = title.right().saturating_sub(total as u16);
                for (text, action) in items {
                    let w = text.len() as u16;
                    let rect = Rect::new(x, title.y, w, 1);
                    let style = match action {
                        Some(_) => Style::new().fg(p.text).bg(p.panel),
                        None => Style::new().fg(p.muted).bg(p.panel),
                    };
                    f.render_widget(Span::styled(text, style), rect);
                    if let Some(action) = action {
                        self.controls.push((rect, action));
                    }
                    x = x.saturating_add(w);
                }
            }
        }
        let hint = if self.loading.is_some() {
            self.feed.images.begin_frame();
            f.render_widget("  Loading…".fg(p.muted), body);
            " Esc close"
        } else if self.image
            && let Some(Kind::Image(image)) = self.feed.lines.first().map(|row| &row.kind)
        {
            self.feed.images.begin_frame();
            self.feed.images.fullscreen(f, body, image, self.view, p);
            if self
                .feed
                .images
                .metrics(0)
                .is_some_and(|m| m.max_pan != (0, 0))
            {
                " Esc close  ·  +/- zoom  ·  0 fit  ·  1 100%  ·  ↑↓←→/scroll pan"
            } else {
                " Esc close  ·  +/- zoom  ·  0 fit  ·  1 100%"
            }
        } else {
            self.feed.draw(f, body, p);
            " Esc close  ·  ↑↓ scroll  ·  PgUp/PgDn  ·  Home/End"
        };
        f.render_widget(hint.fg(p.muted), footer);
    }
}

pub(in crate::ui::chat) async fn loaded(viewer: &mut Option<Box<Viewer>>) {
    let Some(viewer) = viewer else {
        return std::future::pending().await;
    };
    if let Some(task) = &mut viewer.loading {
        match task.await {
            Ok(Some(feed)) => viewer.feed = feed,
            _ => viewer
                .feed
                .line("Cannot preview file. Choose a UTF-8 file up to 1 MiB in this workspace."),
        }
        viewer.loading = None;
    } else {
        viewer.feed.content_loaded().await;
    }
}

#[test]
fn only_web_links_go_to_the_browser() {
    for url in ["http://localhost:8000", "HTTPS://example.org/a?b=c#d"] {
        assert!(web_url(url).is_some(), "{url}");
    }
    for url in [
        "https://",
        "file:///tmp/foo",
        "data:text/html,x",
        "javascript:alert(1)",
        "guide.md",
    ] {
        assert!(web_url(url).is_none(), "{url}");
    }
}
