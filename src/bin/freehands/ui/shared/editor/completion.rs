//! Complete a token at the cursor from the current provider's live environment.
use freehands::shell::{NotebookState, ToolMode};
use ratatui_textarea::TextArea;

fn prefix<'a>(field: &'a TextArea<'_>) -> &'a str {
    let cursor = field.cursor();
    let line = &field.lines()[cursor.0];
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '\'' | '.' | ':');
    let next = line.char_indices().nth(cursor.1);
    if field.is_selecting() || next.is_some_and(|(_, c)| word(c)) {
        return "";
    }
    let token = line[..next.map_or(line.len(), |(i, _)| i)]
        .rsplit(|c| !word(c))
        .next()
        .unwrap_or_default();
    if token.contains("::") {
        token
    } else {
        token.rsplit(':').next().unwrap_or("")
    }
}
pub(in crate::ui) fn suggestions<'a>(
    field: &TextArea<'_>,
    state: &'a NotebookState,
    mode: ToolMode,
) -> Vec<&'a str> {
    let prefix = prefix(field);
    if prefix.is_empty() {
        return vec![];
    }
    let metadata = mode.editor();
    let words = &metadata.keywords;
    // Prefer names from this live environment over prelude/keyword matches.
    let mut choices: Vec<_> = state
        .bindings
        .iter()
        .map(|(_, name, _)| name.as_str())
        .filter(|name| {
            name.starts_with(prefix) && *name != prefix && !name.contains(char::is_control)
        })
        .collect();
    choices.sort_unstable();
    choices.dedup();
    let lower_sql = metadata.extension == "sql" && !prefix.bytes().any(|b| b.is_ascii_uppercase());
    let mut keywords = words
        .split_whitespace()
        .filter(|word| {
            word.get(..prefix.len()).is_some_and(|head| {
                head == prefix || (lower_sql && head.eq_ignore_ascii_case(prefix))
            }) && word.len() > prefix.len()
                && choices.binary_search(word).is_err()
        })
        .collect::<Vec<_>>();
    keywords.sort_unstable_by_key(|word| (!word.starts_with(prefix), *word));
    keywords.dedup();
    choices.extend(keywords);
    choices
}

/// The selected name already matched the token up to the cursor.
pub(in crate::ui) fn suffix(field: &TextArea<'_>, choice: &str) -> String {
    let typed = prefix(field);
    let rest = choice.get(typed.len()..).unwrap_or_default();
    if choice.starts_with(typed) {
        rest.to_owned()
    } else {
        // Only lowercase SQL keywords can match without an exact prefix.
        rest.to_ascii_lowercase()
    }
}

pub(in crate::ui) fn accept(
    field: &mut TextArea<'_>,
    state: &NotebookState,
    mode: ToolMode,
) -> bool {
    let choices = suggestions(field, state, mode);
    let Some(choice) = choices.first() else {
        return false;
    };
    field.insert_str(suffix(field, choice));
    true
}

#[test]
fn sql_keyword_case_matches_ghost_and_tab() {
    let mode = "sql".parse().expect("SQL provider");
    let mut state = NotebookState::default();
    state
        .bindings
        .push(("Values".into(), "myTable".into(), String::new()));
    for (typed, expected) in [("sel", "select"), ("SEL", "SELECT"), ("my", "myTable")] {
        let mut field = TextArea::default();
        field.insert_str(typed);
        let choice = suggestions(&field, &state, mode)[0];
        assert_eq!(format!("{typed}{}", suffix(&field, choice)), expected);
        assert!(accept(&mut field, &state, mode));
        assert_eq!(field.lines(), [expected]);
    }
}
