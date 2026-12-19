//! Standalone renderer probe. No live sessions, model calls or tools.
#![recursion_limit = "512"]
mod grid;
use ratatui::{
    Frame, Terminal,
    backend::TestBackend,
    layout::{Constraint, Layout},
    style::{Color, Stylize},
    text::Line,
    widgets::{Paragraph, Wrap},
};
use std::{cell::RefCell, rc::Rc, time::Instant};
use zgui::prelude::*;
use zgui::surface::{SurfaceInvalidator, SurfaceRenderCx};
use zgui_ui::prelude::ButtonProps;
use zgui_ui_tokens::prelude::{ColorScheme, Theme, ThemeProviderProps};

const ACCENT: Color = Color::Rgb(57, 255, 106);
const MUTED: Color = Color::Rgb(47, 196, 90);
const RESPONSE: &str = "This is a simulated stream. The other pane keeps its own draft and output. Resize the window while I type.\n\n✓ Unicode probe: café · 東京 · λ\n\nNo request was sent.";

struct Demo {
    draft: String,
    prompt: String,
    started: Instant,
}
impl Demo {
    fn submit(&mut self) {
        if !self.draft.is_empty() {
            self.prompt = std::mem::take(&mut self.draft);
            self.started = Instant::now();
        }
    }
    fn draw(&self, f: &mut Frame, elapsed_ms: u128) -> bool {
        let [body, composer] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(3)]).areas(f.area());
        let response: String = RESPONSE.chars().take((elapsed_ms / 30) as usize).collect();
        let streaming = response.len() < RESPONSE.len();
        let mut lines = vec![
            Line::from("YOU".fg(MUTED).bold()),
            Line::from(self.prompt.as_str()),
            Line::default(),
            Line::from("FREEHANDS".fg(ACCENT).bold()),
        ];
        lines.extend(response.lines().map(Line::from));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
        let prompt = Line::from(vec![
            "› ".fg(ACCENT),
            self.draft.as_str().into(),
            "▏".fg(ACCENT),
        ]);
        f.render_widget(
            Paragraph::new(vec![
                Line::from("─".repeat(composer.width as usize).fg(MUTED)),
                prompt,
                Line::from("Enter to replay  ·  simulated".fg(MUTED)),
            ]),
            composer,
        );
        streaming
    }
}

struct Pane {
    model: Rc<RefCell<Demo>>,
    painter: Option<grid::Painter>,
}
impl SurfaceRenderer for Pane {
    fn render(&mut self, cx: &mut SurfaceRenderCx<'_>) {
        let cols = ((cx.size.width as f32 / (grid::CELL * cx.scale)) as u16).max(1);
        let rows = ((cx.size.height as f32 / (grid::LINE * cx.scale)) as u16).max(1);
        // In-memory backend for a real Frame, not ANSI or a captured terminal.
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).expect("memory terminal");
        let model = self.model.borrow();
        let mut streaming = false;
        let frame = terminal
            .draw(|f| streaming = model.draw(f, model.started.elapsed().as_millis()))
            .expect("memory frame");
        self.painter
            .get_or_insert_with(|| grid::Painter::new(cx))
            .draw(cx, frame.buffer);
        if streaming {
            cx.request_animation_frame();
        }
    }
}

fn pane(title: &'static str) -> impl IntoView {
    let state = Rc::new(RefCell::new(Demo {
        draft: String::new(),
        prompt: title.into(),
        started: Instant::now(),
    }));
    let wake = SurfaceInvalidator::new();
    let surface = zgui::elements::surface()
        .class("grid")
        .renderer_with_invalidator(
            Pane {
                model: state.clone(),
                painter: None,
            },
            &wake,
        );
    view! {
        column(class="pane",tabindex=Focus::Sequential,a11y:role=Role::Group,a11y:label=title,
            on:key_down=move |ev| {
                let mut model=state.borrow_mut();
                match &ev.key {
                    Key::Named(NamedKey::Backspace) => {model.draft.pop();},
                    Key::Named(NamedKey::Enter) => model.submit(),
                    key => if let Some(text)=key.inserted_text() {model.draft.push_str(text);},
                }
                wake.invalidate();
            }) {
            label(class="heading") {{title}}
            {surface.into_view()}
        }
    }
}

fn workspace() -> impl IntoView {
    let stacked = RwSignal::new(false);
    view! {
        ThemeProvider(
            light = Theme::dark().with_css(PHOSPHOR),
            dark = Theme::dark().with_css(PHOSPHOR),
            scheme = ColorScheme::Dark
        ) {
            row(class="workspace") {
                column(class="rail") {
                    label(class="brand") {"Freehands"}
                    label(class="caption") {"RENDERER LAB"}
                    Button(on:click=move |_| stacked.update(|s| *s=!*s)) {"Rotate split"}
                    text(class="hint") {"Click a pane or use Tab. Type a prompt and press Enter to replay its stream."}
                }
                row(class="panes", class:stacked=move || stacked.get()) {
                    {pane("01  /  Explore the workspace")}
                    {pane("02  /  Review changes")}
                }
            }
        }
    }
}
const PHOSPHOR: &str = include_str!("../assets/phosphor.css");
const STYLE: &str = css!("
:root {
    --zui-surface-enter-scale: 1;
    --zui-surface-enter-opacity: 1;
    --zui-surface-exit-opacity: 1;
    --zui-surface-exit-scale: 1;
    --zui-surface-enter-duration: 0ms;
    --zui-surface-exit-duration: 0ms;
    --zui-surface-border: 1px solid #39ff6a;
    --zui-scrim-blur: 0px;
    --phosphor-glow: 0 0 6px oklch(0.85 0.25 145 / 55%); }
.workspace { text-shadow: var(--phosphor-glow); }
.workspace .zui-button {
    text-transform: uppercase; letter-spacing: 0.04em;
    border: 1px solid var(--zui-color-primary); text-shadow: none;
}
.workspace .zui-button:hover {
    background-color: var(--zui-color-background); color: var(--zui-color-primary);
    text-shadow: var(--phosphor-glow);
}
.workspace {
    width: 100vw; height: 100vh; padding: 14px; gap: 14px;
    font-family: var(--zui-type-family-sans);
    background-color: var(--zui-color-background); color: var(--zui-color-foreground);
    background-image: repeating-linear-gradient(0deg, transparent 0px, transparent 2px, oklch(0 0 0 / 42%) 3px, transparent 4px), radial-gradient(ellipse at 50% 40%, oklch(0.45 0.14 150 / 22%), transparent 70%);
}
.rail {
    width: 200px; gap: 18px; padding: 16px;
    color: var(--zui-color-sidebar-foreground);
    background-color: var(--zui-color-sidebar);
    border: 1px solid var(--zui-color-sidebar-border);
    border-radius: var(--zui-radius-base);
}
.brand {text-transform: uppercase; font-size: var(--zui-type-size-2xl);}
.caption {color: var(--zui-color-sidebar-accent-foreground); font-size: var(--zui-type-size-xs); letter-spacing: 2px;}
.hint {font-size: var(--zui-type-size-sm); color: var(--zui-color-muted-foreground);}
.panes {flex: 1; gap: 12px; min-width: 0; min-height: 0;}
.stacked {flex-direction: column;}
.pane {
    flex: 1; min-width: 0; min-height: 0; padding: 16px; gap: 16px;
    border-radius: var(--zui-radius-base); border: 1px solid var(--zui-color-border);
    background-color: var(--zui-color-card); color: var(--zui-color-card-foreground);
}
.pane:focus {border-color: var(--zui-color-ring);}
.heading {text-transform: uppercase; font-size: var(--zui-type-size-md);}
.grid {flex: 1; width: 100%; min-height: 0;}");

fn main() -> Result<(), zgui::Error> {
    let fonts = Fonts::system();
    fonts
        .register(
            std::sync::Arc::new(include_bytes!("../assets/VT323.ttf").as_slice()),
            Some("VT323"),
        )
        .expect("embedded VT323 font");
    app()
        .with_fonts(fonts)
        .with_title("Freehands · Renderer lab")
        .with_size(1220., 760.)
        .with_stylesheet(STYLE)
        .run(workspace)
}

#[test]
fn phosphor_tokens_match_the_pinned_zgui_schema() {
    let mut theme = Theme::dark();
    let unknown: Vec<_> = PHOSPHOR
        .lines()
        .filter(|line| line.starts_with("--zui-") && theme.apply_css(line) == 0)
        .collect();
    assert!(unknown.is_empty(), "{unknown:?}");
}
