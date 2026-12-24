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

pub(in crate::ui::chat) struct Viewer {
    name: String,
    image: bool,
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
                let movement = match key.code {
                    KeyCode::Char('q' | 'c' | 'C') if ctrl => {
                        self.viewer = None;
                        return self.prompt.input(event);
                    }
                    KeyCode::Esc => {
                        self.viewer = None;
                        return Input::None;
                    }
                    KeyCode::Up => Scroll::Lines(-1),
                    KeyCode::Down => Scroll::Lines(1),
                    KeyCode::PageUp => Scroll::PageUp,
                    KeyCode::PageDown => Scroll::PageDown,
                    KeyCode::Home => Scroll::First,
                    KeyCode::End => Scroll::Latest,
                    _ => return Input::None,
                };
                viewer.feed.scroll(movement);
            }
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                match m.kind {
                    Mouse::ScrollUp => viewer.feed.scroll(Scroll::Lines(-3)),
                    Mouse::ScrollDown => viewer.feed.scroll(Scroll::Lines(3)),
                    Mouse::Down(Left) => selection.begin(pos),
                    Mouse::Drag(Left) => selection.extend(pos),
                    Mouse::Up(Left) if selection.release_is_click(pos) => {
                        if let Some(link) = viewer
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
                .file(&name, None)
                .ok_or("Image previews are disabled")?;
            feed.push(Kind::Image(Box::new(image)), "");
            return Ok(Self {
                name,
                image: true,
                feed,
                loading: None,
            });
        }
        let extension = path
            .extension()
            .or_else(|| path.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        // File I/O, Markdown parsing and syntax highlighting stay off the
        // input loop. An abandoned load has no access to the replacement UI.
        let loading = tokio::task::spawn_blocking(move || {
            let bytes = local::read_file(&root, &path, MAX_DOCUMENT)?;
            let text = std::str::from_utf8(&bytes).ok()?;
            if text.contains('\0') {
                return None;
            }
            feed.document = Some(path.parent()?.to_owned());
            if matches!(extension.as_str(), "md" | "markdown" | "mdx") {
                let raw = clean(text);
                feed.markdown_rows(&raw, 0);
            } else {
                let language = match extension.as_str() {
                    "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" => "js",
                    _ => &extension,
                };
                let source = Cell::syntax(clean(text.strip_suffix('\n').unwrap_or(text)), language);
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
            feed: Feed::default(),
            loading: Some(loading),
        })
    }

    pub(in crate::ui::chat) fn draw(&mut self, f: &mut Frame, p: Palette) {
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
        let hint = if self.loading.is_some() {
            self.feed.images.begin_frame();
            f.render_widget("  Loading…".fg(p.muted), body);
            " Esc close"
        } else if self.image
            && let Some(Kind::Image(image)) = self.feed.lines.first().map(|row| &row.kind)
        {
            self.feed.images.begin_frame();
            self.feed.images.fullscreen(f, body, image, p);
            " Esc close"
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
