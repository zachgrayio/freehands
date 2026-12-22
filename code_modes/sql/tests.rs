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
    let db = Database::open()?;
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
            .any(|(group, name, _)| group == "Values" && name == "payments")
    );
    assert!(db.preview("SELECT bad FROM payments").is_err());
    assert!(Database::open()?.preview("FROM payments").is_err());
    db.preview(&format!("COPY (SELECT country FROM payments WHERE NOT refund GROUP BY country ORDER BY count(*) DESC LIMIT 1) TO '{path}/answer.txt' (FORMAT CSV, HEADER false)"))?;
    assert_eq!(
        fs::read_to_string(dir.path().join("answer.txt"))?.trim(),
        "NL"
    );
    Ok(())
}

#[test]
fn batch_and_catalog() -> Result<()> {
    let db = Database::open()?;
    let text = db.preview("SET VARIABLE x=21; CREATE TEMP MACRO twice(n) AS n*2; SELECT twice(getvariable('x')) AS answer")?;
    assert_eq!(text, "answer\n42\n");
    let items = db.catalog()?;
    assert!(
        items
            .iter()
            .any(|(group, name, _)| group == "Functions" && name == "twice")
    );
    assert!(
        items
            .iter()
            .any(|(group, name, _)| group == "Values" && name == "x")
    );
    Ok(())
}

#[test]
fn bounded_stream_and_recovery() -> Result<()> {
    let db = Database::open()?;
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
    let db = Database::open()?;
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
