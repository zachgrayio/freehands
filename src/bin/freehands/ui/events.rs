//! Keep frontend input buffered across cancelled select! branches.
use crossterm::event::{Event, MouseButton, MouseEventKind};
use futures_util::{StreamExt, stream::BoxStream};

type Item = std::io::Result<Event>;
pub(super) struct EventStream {
    // Native events distinguish Enter modifiers. Unix consoles negotiate them.
    pub(super) modified_enter: bool,
    #[cfg(windows)]
    native: bool,
    keys: BoxStream<'static, Item>,
    #[cfg(any(windows, test))]
    pending: std::collections::VecDeque<Item>,
}

// Crossterm also reports pointer motion when capture is enabled. Don't redraw
// the entire terminal for a mouse move, or feed it into the text editor.
pub(super) async fn next_event(keys: &mut EventStream) -> Option<std::io::Result<Event>> {
    loop {
        let item = keys.next().await?;
        if !ignored_motion(&item) {
            return Some(item);
        }
    }
}
fn ignored_motion(item: &std::io::Result<Event>) -> bool {
    matches!(item, Ok(Event::Mouse(mouse)) if !matches!(mouse.kind,
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown |
        MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Drag(MouseButton::Left) |
        MouseEventKind::Up(MouseButton::Left)))
}

impl EventStream {
    pub(super) fn new(keys: impl futures_util::Stream<Item = Item> + Send + 'static) -> Self {
        Self {
            modified_enter: true,
            #[cfg(windows)]
            native: false,
            keys: keys.map(normalize).boxed(),
            #[cfg(any(windows, test))]
            pending: Default::default(),
        }
    }
    #[cfg(feature = "gui")]
    pub(super) fn native(events: impl futures_util::Stream<Item = Item> + Send + 'static) -> Self {
        let stream = Self::new(events);
        #[cfg(windows)]
        let stream = Self {
            native: true,
            ..stream
        };
        stream
    }
    pub(super) async fn next(&mut self) -> Option<Item> {
        #[cfg(any(windows, test))]
        if let Some(item) = self.pending.pop_front() {
            return Some(item);
        }
        self.keys.next().await
    }

    // ConPTY consumes bracket markers and reports CR as Enter and LF as
    // Ctrl+Enter. Only look ahead in the prompt: dialogs need to receive
    // confirmations immediately, even if followed by typeahead.
    #[cfg(any(windows, test))]
    async fn burst(&mut self) -> Option<Item> {
        use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers as Mod};
        use std::time::Duration;
        let mut text = String::new();
        let mut paste = false;
        let mut n = 0;
        loop {
            if n == self.pending.len() {
                let item = if n == 0 {
                    self.keys.next().await?
                } else if let Ok(Some(item)) =
                    tokio::time::timeout(Duration::from_millis(12), self.keys.next()).await
                {
                    item
                } else {
                    break;
                };
                if matches!(&item, Ok(Event::Key(k)) if k.kind == KeyEventKind::Release) {
                    continue;
                }
                self.pending.push_back(item);
            }
            let Ok(Event::Key(k)) = &self.pending[n] else {
                break;
            };
            match k.code {
                KeyCode::Enter if (k.modifiers - Mod::CONTROL).is_empty() => {
                    text.push(if k.modifiers.is_empty() { '\r' } else { '\n' });
                    paste |= text.ends_with("\r\n");
                }
                KeyCode::Char(_) | KeyCode::Tab
                    if n > 0 && (k.modifiers - Mod::SHIFT).is_empty() =>
                {
                    paste = true;
                    text.push(if let KeyCode::Char(c) = k.code {
                        c
                    } else {
                        '\t'
                    });
                }
                _ => break,
            }
            n += 1;
        }
        if !paste {
            return self.pending.pop_front();
        }
        self.pending.drain(..n);
        Some(normalize(Ok(Event::Paste(text))))
    }
}

pub(super) async fn prompt_event(keys: &mut EventStream) -> Option<Item> {
    #[cfg(not(windows))]
    return next_event(keys).await;
    #[cfg(windows)]
    loop {
        if keys.native {
            return next_event(keys).await;
        }
        let item = keys.burst().await?;
        if !ignored_motion(&item) {
            return Some(item);
        }
    }
}

fn normalize(event: Item) -> Item {
    match event? {
        Event::Paste(s) if s.contains('\r') => {
            Ok(Event::Paste(s.replace("\r\n", "\n").replace('\r', "\n")))
        }
        other => Ok(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as Mod};

    #[tokio::test]
    async fn conpty_preserves_newlines_and_non_paste_keys() {
        let key = |code| Event::Key(KeyEvent::new(code, Mod::NONE));
        let enter = key(KeyCode::Enter);
        let lf = Event::Key(KeyEvent::new(KeyCode::Enter, Mod::CONTROL));
        let esc = key(KeyCode::Esc);
        let keys = [
            enter.clone(),
            enter.clone(),
            esc.clone(),
            enter.clone(),
            lf.clone(),
            key(KeyCode::Char('λ')),
            lf,
            enter.clone(),
            esc.clone(),
            enter.clone(),
        ];
        let mut keys = EventStream::new(futures_util::stream::iter(keys.map(Ok)));
        let mut result = Vec::new();
        while let Some(item) = keys.burst().await {
            result.push(item.expect("read key"));
        }
        assert_eq!(
            result,
            [
                enter.clone(),
                enter.clone(),
                esc.clone(),
                Event::Paste("\nλ\n\n".into()),
                esc,
                enter
            ]
        );
    }
}
