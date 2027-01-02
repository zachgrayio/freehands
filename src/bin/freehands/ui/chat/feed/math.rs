//! Read-only Unicode math for both chat hosts. Never run a TeX engine or
//! interpret the rendered result as Markdown, ANSI or a link destination.
use rust_latex_parser::{EqNode, Node, parse_equation, to_unicode};
use std::borrow::Cow;
use tui_markdown::pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

// CommonMark consumes the backslashes in \(…\) and \[…\] before emitting
// text. Locate escaped punctuation via source offsets, not a global replace:
// code, HTML and link destinations must stay byte-for-byte intact.
pub(super) fn delimiters(raw: &str, flags: Options) -> Cow<'_, str> {
    if !raw.contains(r"\(")
        && !raw.contains(r"\[")
        && !raw
            .as_bytes()
            .windows(2)
            .any(|w| w[0] == b'$' && w[1].is_ascii_digit())
    {
        return Cow::Borrowed(raw);
    }
    let mut out = String::new();
    let mut from = 0;
    let mut open = None;
    let mut code = false;
    for (event, range) in Parser::new_ext(raw, flags - Options::ENABLE_MATH).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::End(TagEnd::CodeBlock) => code = false,
            Event::Text(_) if !code => {
                let at = range.start;
                if escaped(raw, at) {
                    match raw.as_bytes().get(at) {
                        Some(b'(') => open = Some((at, b')', "$")),
                        Some(b'[') => open = Some((at, b']', "$$")),
                        Some(ch) => {
                            if let Some((start, close, marker)) = open
                                && close == *ch
                            {
                                open = None;
                                // Preserve line breaks for the math-enabled parser: it
                                // strips blockquote/list prefixes on continuation lines.
                                let source = &raw[start + 1..at - 1];
                                let body = source.trim();
                                if !body.is_empty() && !body.contains('$') {
                                    out.push_str(&raw[from..start - 1]);
                                    out.push_str(marker);
                                    out.push_str(if source.contains('\n') { source } else { body });
                                    out.push_str(marker);
                                    from = at + 1;
                                }
                            }
                        }
                        None => (),
                    }
                }
                // Prices can otherwise consume the next formula or even
                // the opening dollar inside a later Markdown code span.
                if open.is_none() {
                    for (i, _) in raw[range].match_indices('$') {
                        let pos = at + i;
                        if !escaped(raw, pos)
                            && !raw[..pos].ends_with('$')
                            && price(&raw[pos + 1..])
                        {
                            out.push_str(&raw[from..pos]);
                            out.push('\\');
                            from = pos;
                        }
                    }
                }
            }
            Event::SoftBreak
            | Event::HardBreak
            | Event::Start(Tag::Emphasis | Tag::Strong)
            | Event::End(TagEnd::Emphasis | TagEnd::Strong) => (),
            _ => open = None,
        }
    }
    if from == 0 {
        Cow::Borrowed(raw)
    } else {
        out.push_str(&raw[from..]);
        Cow::Owned(out)
    }
}

fn escaped(raw: &str, at: usize) -> bool {
    let before = &raw[..at];
    (at - before.trim_end_matches('\\').len()) % 2 == 1
}

fn price(after: &str) -> bool {
    if !after.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let tail = after.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, ',' | '.'));
    tail.is_empty()
        || (tail.starts_with(char::is_whitespace)
            && !tail
                .trim_start()
                .starts_with(['+', '-', '*', '/', '=', '<', '>', '\\']))
}

// The editor-oriented parser recovers missing operands as empty text and
// unknown commands as literal backslashes. Prefer source to misleading math.
fn complete(node: &Node, depth: usize) -> bool {
    depth < 64
        && !matches!(&node.kind, EqNode::Text(t) if t.is_empty() || t.contains('\\'))
        && node.children().into_iter().all(|n| complete(n, depth + 1))
}

pub(super) fn render(source: &str) -> Option<String> {
    let body = source.trim();
    if body.is_empty() || body.len() > 4096 {
        return None;
    }
    let mut depth = 0usize;
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                chars.next()?;
            }
            '{' if depth >= 32 => return None,
            '{' => depth += 1,
            '}' => depth = depth.checked_sub(1)?,
            '$' => return None,
            _ => (),
        }
    }
    if depth != 0 {
        return None;
    }
    let tree = parse_equation(body);
    if !complete(&tree, 0) {
        return None;
    }
    let text = to_unicode(&tree);
    (!text.trim().is_empty() && !text.chars().any(|c| c.is_control() && c != '\n')).then_some(text)
}

// Preserve display boundaries when the model puts a formula on its own
// line without blank lines. Other Markdown soft breaks still reflow normally.
pub(super) fn events<'a>(
    events: impl Iterator<Item = Event<'a>>,
) -> impl Iterator<Item = Event<'a>> {
    let mut events = events.peekable();
    let mut after_display = false;
    std::iter::from_fn(move || {
        let event = events.next()?;
        let before = after_display;
        after_display = matches!(event, Event::DisplayMath(_));
        Some(match &event {
            Event::SoftBreak if before || matches!(events.peek(), Some(Event::DisplayMath(_))) => {
                Event::HardBreak
            }
            Event::InlineMath(body) | Event::DisplayMath(body) if let Some(text) = render(body) => {
                Event::Text(text.into())
            }
            _ => event,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latex_escape_parity_and_container_prefixes() {
        let flags = Options::ENABLE_MATH;
        for raw in [r"\\(x^2\)", r"\(x^2\\)", r"\\[x^2\]", r"\[x^2\\]"] {
            assert_eq!(delimiters(raw, flags), raw);
        }
        assert_eq!(delimiters(r"\\\(x^2\)", flags), r"\\$x^2$");
        for (raw, expected) in [
            ("> \\[\n> x^2\n> \\]", "x^2"),
            ("> > \\[\r\n> > x^2\r\n> > \\]", "x^2"),
            ("> \\[\n> \\sqrt{x^2}\n> \\]", r"\sqrt{x^2}"),
            ("> \\[\n> x > y\n> \\]", "x > y"),
        ] {
            let normalized = delimiters(raw, flags);
            let body = Parser::new_ext(&normalized, flags)
                .find_map(|event| match event {
                    Event::DisplayMath(body) => Some(body),
                    _ => None,
                })
                .expect("display math inside quote");
            assert_eq!(body.trim(), expected, "{normalized:?}");
        }
    }

    #[test]
    fn latex_render_or_preserve_source() {
        assert_eq!(render(r"\sqrt{x^2 + y_1}").as_deref(), Some("√(x² + y₁)"));
        assert_eq!(render(r"\frac{a+b}{c}").as_deref(), Some("(a + b)/c"));
        for input in [
            r"\unknown{x}",
            r"\frac{1}",
            "x^{2",
            "x^",
            "",
            &"x".repeat(4097),
            &"{".repeat(80),
        ] {
            assert_eq!(render(input), None, "{input}");
        }
    }
}
