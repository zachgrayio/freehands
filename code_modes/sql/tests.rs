use super::*;
#[test]
fn financial_analysis() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().to_string_lossy().replace('\'', "''");
    fs::write(dir.path().join("guide.md"), "Exclude refunds")?;
    fs::write(
        dir.path().join("payments.csv"),
        "country,refund\nNL,false\nDE,false\nNL,false\nDE,true\n",
    )?;
    let db = Database::open(false)?;
    assert!(
        db.preview(&format!("FROM read_text('{path}/guide.md')"))?
            .contains("Exclude refunds")
    );
    db.preview(&format!(
        "CREATE TEMP VIEW payments AS FROM read_csv('{path}/payments.csv')"
    ))?;
    assert!(
        db.catalog()?
            .iter()
            .any(|(group, name, detail)| group == "Values"
                && name == "payments"
                && detail.contains("country VARCHAR"))
    );
    assert!(db.preview("SELECT bad FROM payments").is_err());
    assert!(Database::open(false)?.preview("FROM payments").is_err());
    db.preview(&format!("COPY (SELECT country FROM payments WHERE NOT refund GROUP BY country ORDER BY count(*) DESC LIMIT 1) TO '{path}/answer.txt' (FORMAT CSV, HEADER false)"))?;
    assert_eq!(
        fs::read_to_string(dir.path().join("answer.txt"))?.trim(),
        "NL"
    );
    Ok(())
}

#[test]
fn batch_and_catalog() -> Result<()> {
    let db = Database::open(false)?;
    let text = db.preview("SET VARIABLE x=21; CREATE TEMP MACRO twice(n) AS n*2; SELECT twice(getvariable('x')) AS answer")?;
    assert_eq!(text, "answer\n42\n");
    let items = db.catalog()?;
    assert!(
        items
            .iter()
            .any(|(group, name, _)| group == "Functions" && name == "twice")
    );
    assert!(items.iter().any(|(group, name, detail)| group == "Values"
        && name == "x"
        && detail.ends_with(" = 21")));
    Ok(())
}

#[test]
fn bounded_stream_and_recovery() -> Result<()> {
    let db = Database::open(false)?;
    assert!(db.preview("FROM range(10000)")?.contains("10000 rows"));
    let text = db.preview("SELECT repeat('界',100000) AS large")?;
    assert!(text.len() <= MAX_BYTES && text.ends_with("[preview truncated]\n"));
    assert!(
        db.preview("SELECT i FROM range(10000) t(i) WHERE if(i=9999,error('late'),true)")
            .is_err()
    );
    assert_eq!(db.preview("SELECT NULL AS missing")?, "missing\nNULL\n");
    Ok(())
}

#[test]
fn offline_extensions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("payments.parquet");
    let path = path.to_string_lossy().replace('\'', "''");
    let db = Database::open(false)?;
    db.preview(&format!(
        r#"COPY (
        SELECT json_extract('{{"amount":42}}', '$.amount')::INT AS amount,
               TIMESTAMPTZ '2024-01-01 12:00:00+00' AT TIME ZONE 'America/New_York' AS local_time
    ) TO '{path}' (FORMAT PARQUET)"#
    ))?;
    let result = db.preview(&format!(
        "SELECT amount, hour(local_time) AS h FROM read_parquet('{path}')"
    ))?;
    assert_eq!(result, "amount\th\n42\t7\n");
    Ok(())
}

#[test]
fn live_grid_preserves_field_boundaries_and_limits() -> Result<()> {
    let db = Database::open(false)?;
    let (_, table) = db.query(
        "SELECT 'a\tb\nc' AS note, NULL AS missing, 'NULL' AS literal FROM range(75)",
        true,
    )?;
    let grid = table.context("grid")?;
    assert!(grid.is_valid());
    assert_eq!(grid.total_rows, 75);
    assert_eq!(grid.rows.len(), MAX_ROWS);
    assert_eq!(
        grid.rows[0],
        [Some("a\tb\nc".into()), None, Some("NULL".into())]
    );
    let (_, empty) = db.query("SELECT 1 AS n WHERE false", true)?;
    assert_eq!(empty.context("empty grid")?.columns, ["n"]);
    assert!(db.query("SELECT 42", false)?.1.is_none());
    Ok(())
}

#[test]
fn draft_check_parses_batches_without_running_or_binding() -> Result<()> {
    let db = Database::open(false)?;
    let draft = "CREATE TABLE t(x INT); SELECT '界' WHERE )";
    let errors = db.diagnostics(draft)?;
    assert_eq!(errors.len(), 1);
    assert_eq!(&draft[errors[0].start..errors[0].end], ")");
    assert!(
        db.diagnostics("CREATE TABLE t(x INT); SELECT * FROM absent")?
            .is_empty()
    );
    assert!(db.diagnostics("SELECT * FROM absent")?.is_empty());
    assert!(db.catalog()?.is_empty());
    Ok(())
}

#[test]
fn widths_include_late_batches_and_wide_characters() -> Result<()> {
    let db = Database::open(false)?;
    let cache = tempfile::NamedTempFile::new()?;
    let (_, table) = db.run(
        "SELECT IF(i=9999,repeat('界',12),'x') AS note, NULL AS v FROM range(10000) t(i)",
        true,
        cache.path().to_str(),
    )?;
    let table = table.context("table")?;
    assert_eq!(table.widths, [24, 4]);
    assert_eq!(table.rows.len(), 50);
    Ok(())
}

#[cfg(duckdb_batch)]
#[test]
fn batch_previews_queries_and_keeps_last_grid() -> Result<()> {
    let db = Database::open(false)?;
    let cache = tempfile::NamedTempFile::new()?;
    let (text, grid) = db.run(
        "CREATE TEMP TABLE t(x INT); INSERT INTO t VALUES (42); \
         SELECT 'a;b' AS note; /* ; */ SELECT sum(x) AS total FROM t; SET VARIABLE y=1;",
        true,
        cache.path().to_str(),
    )?;
    assert_eq!(text, "[statement 3]\nnote\na;b\n[statement 4]\ntotal\n42\n");
    assert_eq!(grid.context("last grid")?.columns, ["total"]);
    assert_eq!(fs::read_to_string(cache.path())?.trim(), r#"["42"]"#);
    Ok(())
}

#[cfg(duckdb_batch)]
#[test]
fn returning_and_empty_results_are_not_acknowledgements() -> Result<()> {
    let db = Database::open(false)?;
    let text = db.preview(
        "CREATE TABLE t(x INT); INSERT INTO t VALUES (7) RETURNING x; \
         SELECT x FROM t WHERE false; SELECT count(*) AS n FROM t;",
    )?;
    assert_eq!(
        text,
        "[statement 2]\nx\n7\n[statement 3]\nx\n(0 rows)\n[statement 4]\nn\n1\n"
    );
    Ok(())
}

#[cfg(duckdb_batch)]
#[test]
fn batch_preview_budget_reserves_space_for_last_result() -> Result<()> {
    let db = Database::open(false)?;
    let cache = tempfile::NamedTempFile::new()?;
    let (text, grid) = db.run(
        "SELECT repeat('界', 30000) AS large; SELECT i FROM range(10003) t(i) ORDER BY i;",
        true,
        cache.path().to_str(),
    )?;
    assert!(text.len() <= MAX_BYTES);
    assert!(text.contains("[preview truncated]\n[statement 2]\ni\n0\n"));
    let grid = grid.context("last grid")?;
    assert!(grid.is_valid());
    assert_eq!(grid.cached_rows, 10003);
    assert_eq!(fs::read_to_string(cache.path())?.lines().count(), 10003);
    Ok(())
}

#[cfg(duckdb_batch)]
#[test]
fn batch_stops_at_first_execution_error_and_recovers() -> Result<()> {
    let db = Database::open(false)?;
    db.preview("CREATE TABLE t(x INT)")?;
    let err = db.preview(
        "INSERT INTO t VALUES (1); SELECT i FROM range(10000) t(i) WHERE if(i=9999,error('late'),true); INSERT INTO t VALUES (2)",
    ).expect_err("late result error");
    assert!(format!("{err:#}").contains("statement 2: "));
    assert!(format!("{err:#}").contains("late"));
    assert!(db.preview("INSERT INTO t VALUES (3); SELECT )").is_err());
    assert_eq!(db.preview("FROM t")?, "x\n1\n");
    Ok(())
}

#[test]
fn locked_workers_bound_both_thread_pools_and_never_spill() -> Result<()> {
    for (check_only, threads) in [(true, 1), (false, 4)] {
        let db = Database::open(check_only)?;
        assert_eq!(
            db.preview(
                "SELECT current_setting('temp_directory') AS spill, current_setting('threads') AS n,
                        current_setting('async_threads') AS io"
            )?,
            format!("spill\tn\tio\n\t{threads}\t{threads}\n")
        );
        assert!(db.preview("SET temp_directory='.tmp'").is_err());
        assert!(db.preview("SET memory_limit='1GB'").is_err());
    }
    Ok(())
}

#[test]
fn aborted_transaction_keeps_catalog_until_refresh_succeeds() -> Result<()> {
    let mut db = Database::open(false)?;
    db.preview("CREATE TABLE keep_me(x INT)")?;
    let before = db.bindings();
    assert!(!before.is_empty());
    assert!(db.preview("BEGIN; SELECT error('abort')").is_err());
    assert!(db.catalog().is_err());
    assert_eq!(db.bindings(), before);
    db.preview("ROLLBACK; DROP TABLE keep_me")?;
    assert!(db.bindings().is_empty());
    Ok(())
}

#[test]
fn catalog_prioritizes_tables_and_distinguishes_attached_databases() -> Result<()> {
    let db = Database::open(false)?;
    db.preview("ATTACH ':memory:' AS second; CREATE TABLE second.t(x INT); CREATE TABLE t(x INT)")?;
    for i in 0..100 {
        db.preview(&format!("CREATE MACRO f{i}() AS 1"))?;
    }
    let items = db.catalog()?;
    assert_eq!(items.len(), 100);
    assert_eq!(items.iter().filter(|(_, name, _)| name == "t").count(), 2);
    assert!(
        items
            .iter()
            .any(|(_, _, detail)| detail.contains("second.main"))
    );
    let (_, table) = db.query("SELECT chr(27)||'[31mabc'||chr(27)||'[0m' AS note", true)?;
    assert_eq!(table.context("ANSI text")?.widths, [3]);
    Ok(())
}

#[cfg(duckdb_batch)]
#[test]
fn only_select_batches_reuse_bindings() -> Result<()> {
    let mut db = Database::open(false)?;
    db.preview("CREATE TEMP MACRO twice(n) AS n*2; SELECT twice(1)")?;
    let before = db.bindings();
    assert!(before.iter().any(|(_, name, _)| name == "twice"));
    db.preview("SELECT '; DROP MACRO twice'; /* SET */ FROM range(2)")?;
    assert!(!db.catalog_dirty.get());
    assert_eq!(db.bindings(), before);

    db.preview("SELECT 1; SET VARIABLE x=42; SELECT 2")?;
    assert!(db.bindings().iter().any(|(_, name, _)| name == "x"));
    assert!(
        db.preview("DROP MACRO twice; SELECT error('late')")
            .is_err()
    );
    assert!(!db.bindings().iter().any(|(_, name, _)| name == "twice"));
    db.preview("RESET VARIABLE x")?;
    assert!(db.bindings().is_empty());
    Ok(())
}
