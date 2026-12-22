//! Lookup for workspace-relative paths without special characters in the key.
pub fn lookup(manifest: &str, relative: &str) -> Option<String> {
    let prefix = format!("_main/{relative} ");
    manifest.lines().find_map(|line| {
        if let Some(escaped) = line.strip_prefix(' ') {
            let value = escaped.strip_prefix(&prefix)?;
            // Decode backslashes last: a literal `\s` is encoded as `\bs`.
            Some(
                value
                    .replace("\\s", " ")
                    .replace("\\n", "\n")
                    .replace("\\b", "\\"),
            )
        } else {
            line.strip_prefix(&prefix).map(str::to_owned)
        }
    })
}

#[cfg(test)]
#[test]
fn escaped_output_root() {
    assert_eq!(
        lookup(r" _main/dist/test C:\bProgram\sFiles\btest", "dist/test").as_deref(),
        Some(r"C:\Program Files\test")
    );
}
