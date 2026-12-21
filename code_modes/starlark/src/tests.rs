use super::*;
use std::fs;

#[test]
fn foreground_helpers_use_the_cell_environment_and_output() -> Result<()> {
    let path = std::env::temp_dir().join(format!("fh_batch_{}.log", std::process::id()));
    let env = Environment {
        out: Output(File::create_new(&path)?),
        vars: vec![
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            ("GIT_CONFIG_KEY_0".into(), "fh.batch".into()),
            ("GIT_CONFIG_VALUE_0".into(), "from cell".into()),
        ],
    };
    let globals = globals();
    let mut notebook = Notebook::default();
    let code = r#"
paths = ["missing-file-for-batch-test", "prompt.txt"]
read_many(paths)
first = read_lines(paths[1], start=1, count=1)
cmd = ["git", "config", "--get", "fh.batch"]
results = parallel_capture([cmd for i in range(9)] + [["freehands-no-such-command"]])
parallel([["git", "--invalid-freehands-option"], cmd])
(first, len(results), results[8][0], results[8][1].strip(), results[9][0])
"#;
    let result = notebook.execute(&globals, Action::Eval, "batch", code.into(), &env);
    drop(env);
    let text = fs::read_to_string(&path)?;
    fs::remove_file(path)?;
    result?;
    assert!(text.starts_with("--- missing-file-for-batch-test ---\n"));
    assert!(text.contains("--- prompt.txt ---\n## Starlark notebook"));
    let (first, second) = text
        .split_once("[2: exit 0]\n")
        .context("missing second command")?;
    assert!(first.contains("[1: exit ") && first.contains("--invalid-freehands-option"));
    assert!(second.starts_with("from cell"));
    assert!(second.contains(r#"10, 0, "from cell", 127)"#), "{second}");
    Ok(())
}

#[test]
fn invalid_inputs_and_empty_ranges() -> Result<()> {
    assert!(worker::read_lines("prompt.txt", 0, 2).is_err());
    assert!(worker::read_lines("prompt.txt", 1, -1).is_err());
    assert_eq!(worker::read_lines("prompt.txt", 2, 0)?, "");
    assert_eq!(worker::read_lines("prompt.txt", 10000, 1)?, "");
    assert_eq!(
        worker::read_lines("prompt.txt", 1, 1)?.trim_end(),
        "## Starlark notebook"
    );
    assert!(worker::parallel_capture(vec![vec![]], &[]).is_err());
    assert!(worker::parallel_capture(vec![], &[])?.is_empty());
    Ok(())
}

#[test]
fn file_batches_validate_before_output_and_skip_across_buffers() -> Result<()> {
    let file = std::env::temp_dir().join(format!("fh_lines_{}.txt", std::process::id()));
    let path = file.to_str().context("test path")?;
    let mut data = b"incomplete\xff\n".to_vec();
    data.extend_from_slice("π\n".repeat(10000).as_bytes());
    data.extend_from_slice(b"last");
    File::create_new(&file)?.write_all(&data)?;
    let mut output = Vec::new();
    let many = worker::read_many(&[path.into(), "prompt.txt".into()], &mut output);
    let lines = worker::read_lines(path, 10001, 3);
    fs::remove_file(file)?;
    many?;
    let output = String::from_utf8(output)?;
    assert!(!output.contains("incomplete"));
    assert!(output.contains("valid UTF-8") && output.contains("## Starlark notebook"));
    assert_eq!(lines?, "π\nlast\n");
    Ok(())
}
