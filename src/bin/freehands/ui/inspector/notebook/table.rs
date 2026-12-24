//! Blocking worksheet operations. Inline previews never read the private row cache.
use crate::ui::shared::grid::{Page, ROWS};
use freehands_code_mode::TablePreview;

fn write_csv(
    page: Page,
    grid: &TablePreview,
    out: &mut impl std::io::Write,
) -> std::io::Result<()> {
    // Quote every non-null value, including empty strings. A bare empty field is NULL.
    fn record<'a>(
        out: &mut impl std::io::Write,
        fields: impl Iterator<Item = Option<&'a str>>,
    ) -> std::io::Result<()> {
        for (index, field) in fields.enumerate() {
            if index != 0 {
                out.write_all(b",")?;
            }
            if let Some(value) = field {
                out.write_all(b"\"")?;
                for (i, part) in value.split('"').enumerate() {
                    if i != 0 {
                        out.write_all(b"\"\"")?;
                    }
                    out.write_all(part.as_bytes())?;
                }
                out.write_all(b"\"")?;
            }
        }
        out.write_all(b"\r\n")
    }
    record(out, grid.columns.iter().map(|s| Some(s.as_str())))?;
    for row in page.ordered(grid) {
        record(out, row.iter().map(Option::as_deref))?;
    }
    Ok(())
}

fn export_csv(page: Page, grid: &TablePreview) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    let home = std::env::home_dir().ok_or_else(|| std::io::Error::other("No home directory"))?;
    let downloads = home.join("Downloads");
    let dir = if downloads.is_dir() { downloads } else { home };
    let name = format!(
        "freehands-preview-{}.csv",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    let path = dir.join(name);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut out = std::io::BufWriter::new(&mut tmp);
        write_csv(page, grid, &mut out)?;
        out.flush()?;
    }
    tmp.persist_noclobber(&path)?;
    Ok(path)
}

pub(super) fn load(
    page: Page,
    cell: &freehands::shell::NotebookCell,
    export: bool,
) -> anyhow::Result<(Vec<Vec<Option<String>>>, String)> {
    use std::io::{BufRead, Read};
    let grid = cell
        .table
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("No grid"))?;
    let mut full = TablePreview {
        columns: grid.columns.clone(),
        numeric: grid.numeric.clone(),
        total_columns: grid.total_columns,
        total_rows: grid.total_rows,
        ..Default::default()
    };
    if !page.sorted() && !export && page.row().saturating_add(ROWS) <= grid.rows.len() {
        return Ok((
            grid.rows[page.row()..page.row() + ROWS].to_vec(),
            String::new(),
        ));
    }
    if let Some(path) = &cell.table_file {
        let input = std::io::BufReader::new(
            std::fs::File::open(path)?.take(freehands_code_mode::TABLE_BYTES as u64),
        );
        let single_page = !page.sorted() && !export;
        let first = if single_page { page.row() } else { 0 };
        let limit = if single_page { ROWS } else { grid.cached_rows };
        full.rows = input
            .lines()
            .skip(first)
            .take(limit)
            .map(|line| {
                let row: Vec<Option<String>> = serde_json::from_str(&line?)?;
                anyhow::ensure!(row.len() == grid.columns.len(), "Invalid result row");
                Ok(row)
            })
            .collect::<anyhow::Result<_>>()?;
        anyhow::ensure!(
            full.rows.len() == limit.min(grid.cached_rows.saturating_sub(first)),
            "Incomplete result cache"
        );
        if single_page {
            return Ok((full.rows, String::new()));
        }
    } else {
        full.rows.clone_from(&grid.rows);
    }
    if export {
        let path = export_csv(page, &full)?;
        return Ok((
            vec![],
            format!(
                "Saved {} of {} rows: {}",
                full.rows.len(),
                grid.total_rows,
                path.display()
            ),
        ));
    }
    let rows = page.rows(&full);
    Ok((rows, String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sort_and_export_use_all_rows_and_preserve_fields() {
        let grid = TablePreview {
            columns: vec!["id".into(), "note".into()],
            numeric: vec![true, false],
            widths: vec![],
            rows: vec![
                vec![Some("10".into()), Some("a,\"b\"\nc".into())],
                vec![None, Some(String::new())],
                vec![Some("2".into()), None],
            ],
            cached_rows: 0,
            total_rows: 3,
            total_columns: 2,
        };
        let mut page = Page::default();
        page.sort(0);
        let mut csv = Vec::new();
        write_csv(page, &grid, &mut csv).expect("stream CSV");
        assert_eq!(
            std::str::from_utf8(&csv).expect("UTF-8"),
            "\"id\",\"note\"\r\n\"2\",\r\n\"10\",\"a,\"\"b\"\"\nc\"\r\n,\"\"\r\n"
        );
        page.sort(0);
        assert_eq!(page.ordered(&grid)[0][0].as_deref(), Some("10"));
        page.sort(0);
        assert_eq!(page.ordered(&grid)[1][0], None);
    }
}
