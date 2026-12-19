use crossterm::event::{Event, KeyCode as Code, KeyEvent, KeyModifiers as Mods};
use zgui::prelude::{Key, Modifiers, NamedKey as N};

pub fn key(key: &Key, mods: Modifiers) -> Option<Event> {
    let mut flags = Mods::empty();
    flags.set(Mods::SHIFT, mods.shift());
    flags.set(Mods::CONTROL, mods.control());
    flags.set(Mods::ALT, mods.alt());
    flags.set(Mods::SUPER, mods.meta());
    let code = match key {
        Key::Named(N::Enter) => Code::Enter,
        Key::Named(N::Backspace) => Code::Backspace,
        Key::Named(N::Escape) => Code::Esc,
        Key::Named(N::Tab) if mods.shift() => Code::BackTab,
        Key::Named(N::Tab) => Code::Tab,
        Key::Named(N::ArrowLeft) => Code::Left,
        Key::Named(N::ArrowRight) => Code::Right,
        Key::Named(N::ArrowDown) => Code::Down,
        Key::Named(N::ArrowUp) => Code::Up,
        Key::Named(N::Home) => Code::Home,
        Key::Named(N::End) => Code::End,
        Key::Named(N::Delete) => Code::Delete,
        Key::Named(N::Insert) => Code::Insert,
        Key::Named(N::PageUp) => Code::PageUp,
        Key::Named(N::PageDown) => Code::PageDown,
        Key::Named(k) if k.as_str().starts_with('F') => Code::F(k.as_str()[1..].parse().ok()?),
        _ => {
            let text = key.inserted_text()?;
            let mut chars = text.chars();
            let first = chars.next()?;
            if chars.next().is_some() {
                return Some(Event::Paste(text.to_owned()));
            }
            Code::Char(first)
        }
    };
    Some(Event::Key(KeyEvent::new(code, flags)))
}

/// Map a position in logical window coordinates to the same cell as the renderer.
pub fn mouse(
    node: zgui::prelude::NodeRef,
    zoom: crate::grid::Zoom,
    x: f32,
    y: f32,
    kind: crossterm::event::MouseEventKind,
) -> Option<Event> {
    let origin = node.window_bounds()?.origin;
    let dpi = node.scale();
    let (column, row) = zoom.hit(x * dpi - origin.x.0, y * dpi - origin.y.0, dpi);
    Some(Event::Mouse(crossterm::event::MouseEvent {
        column,
        row,
        kind,
        modifiers: Mods::empty(),
    }))
}
