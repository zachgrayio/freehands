//! Lookup for Bazel runfile manifest paths (both `_main/...` and external repos).
pub fn lookup(manifest: &str, relative: &str) -> Option<String> {
    lookup_rlocation(manifest, &format!("_main/{relative}"))
}

pub fn lookup_rlocation(manifest: &str, rlocation: &str) -> Option<String> {
    let prefix = format!("{rlocation} ");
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
        lookup(r" _main/src/test C:\bProgram\sFiles\btest", "src/test").as_deref(),
        Some(r"C:\Program Files\test")
    );
    assert_eq!(
        lookup_rlocation(
            r" +ext+repo/bin/tool C:\bTools\btool.exe",
            "+ext+repo/bin/tool"
        )
        .as_deref(),
        Some(r"C:\Tools\tool.exe")
    );
}
