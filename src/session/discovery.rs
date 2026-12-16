//! Filter names before reading metadata. Only the session picker needs a sort.
use super::Meta;
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path};
use uuid::Uuid;

fn metadata(dir: &Path, cwd: &Path) -> Option<Meta> {
    let data = fs::read(dir.join("session.json")).ok()?;
    let row: Meta = serde_json::from_slice(&data).ok()?;
    (row.cwd == cwd && dir.file_name()? == row.id.as_str()).then_some(row)
}
fn matching<'a>(
    home: &Path,
    cwd: &'a Path,
    prefix: &'a str,
) -> Result<impl Iterator<Item = Meta> + 'a> {
    let entries = match fs::read_dir(home.join("sessions")) {
        Ok(d) => Some(d),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    Ok(entries
        .into_iter()
        .flatten()
        .flatten()
        .filter(move |e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(prefix))
        })
        .filter_map(move |e| metadata(&e.path(), cwd)))
}
pub fn list(home: &Path, cwd: &Path) -> Result<Vec<Meta>> {
    let mut rows: Vec<_> = matching(home, cwd, "")?.collect();
    rows.sort_by_key(|m| std::cmp::Reverse(m.updated));
    Ok(rows)
}
pub(super) fn find(home: &Path, cwd: &Path, prefix: &str) -> Result<Meta> {
    const MISSING: &str = "No matching session in this folder";
    // Only canonical IDs may become path components. Never join arbitrary input.
    if Uuid::parse_str(prefix).is_ok_and(|id| id.to_string() == prefix) {
        return metadata(&home.join("sessions").join(prefix), cwd).context(MISSING);
    }
    let mut rows = matching(home, cwd, prefix)?;
    if prefix.is_empty() {
        return rows
            .min_by_key(|m| std::cmp::Reverse(m.updated))
            .context(MISSING);
    }
    let row = rows.next().context(MISSING)?;
    ensure!(rows.next().is_none(), "Ambiguous session prefix");
    Ok(row)
}
