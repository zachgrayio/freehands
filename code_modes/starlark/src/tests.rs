use super::*;
use std::fs;

fn prompt() -> Result<std::path::PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "fh_prompt_{}_{:?}.txt",
        std::process::id(),
        std::thread::current().id()
    ));
    fs::write(&path, include_str!("../prompt.txt"))?;
    Ok(path)
}

#[test]
fn foreground_helpers_use_the_cell_environment_and_output() -> Result<()> {
    let path = std::env::temp_dir().join(format!("fh_batch_{}.log", std::process::id()));
    let env = Environment {
        out: Output::new(File::create_new(&path)?),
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
    let prompt = prompt()?;
    let code = code.replace("\"prompt.txt\"", &serde_json::to_string(&prompt)?);
    let result = notebook.execute(&globals, Action::Eval, "batch", code, &env);
    fs::remove_file(&prompt)?;
    drop(env);
    let text = fs::read_to_string(&path)?;
    fs::remove_file(path)?;
    result?;
    assert!(text.starts_with("--- missing-file-for-batch-test ---\n"));
    assert!(text.contains(" ---\n## Starlark notebook"));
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
    let prompt = prompt()?;
    let name = prompt.to_str().context("test path")?;
    assert!(worker::read_lines(name, 0, 2).is_err());
    assert!(worker::read_lines(name, 1, -1).is_err());
    assert_eq!(worker::read_lines(name, 2, 0)?, "");
    assert_eq!(worker::read_lines(name, 10000, 1)?, "");
    assert_eq!(
        worker::read_lines(name, 1, 1)?.trim_end(),
        "## Starlark notebook"
    );
    fs::remove_file(prompt)?;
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
    let prompt = prompt()?;
    let many = worker::read_many(
        &[path.into(), prompt.to_string_lossy().into_owned()],
        &mut output,
    );
    fs::remove_file(prompt)?;
    let lines = worker::read_lines(path, 10001, 3);
    fs::remove_file(file)?;
    many?;
    let output = String::from_utf8(output)?;
    assert!(!output.contains("incomplete"));
    assert!(output.contains("valid UTF-8") && output.contains("## Starlark notebook"));
    assert_eq!(lines?, "π\nlast\n");
    Ok(())
}

#[test]
fn expression_cells_share_bindings_but_pop_independently() -> Result<()> {
    let path = prompt()?;
    let env = Environment {
        out: Output::new(File::create(&path)?),
        vars: Vec::new(),
    };
    let globals = globals();
    let mut book = Notebook::default();
    let eval = |book: &mut Notebook, code: &str| {
        book.execute(&globals, Action::Eval, code, code.into(), &env)
    };
    eval(&mut book, "_x = 21\ndef twice(): return 2 * _x")?;
    eval(&mut book, "twice()\n[i + _x for i in range(2)]")?;
    assert_eq!(book.0.len(), 2);
    assert_eq!(
        book.0[0].module.frozen_heap(),
        book.0[1].module.frozen_heap()
    );
    assert!(Rc::ptr_eq(&book.0[0].names, &book.0[1].names));
    assert!(eval(&mut book, "fail('reject')").is_err());
    assert_eq!(book.0.len(), 2);
    eval(&mut book, "if True:\n    _x = 42\n_x")?;
    assert_ne!(
        book.0[1].module.frozen_heap(),
        book.0[2].module.frozen_heap()
    );
    for depth in [2, 1] {
        book.execute(&globals, Action::Pop, "", String::new(), &env)?;
        assert_eq!(book.0.len(), depth);
        eval(&mut book, "_x == 21 and twice() == 42 or fail('bad pop')")?;
        book.execute(&globals, Action::Pop, "", String::new(), &env)?;
    }
    drop(env);
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn print_and_expression_share_the_cell_output_limit() -> Result<()> {
    let path = prompt()?;
    let env = Environment {
        out: Output::new(File::create(&path)?),
        vars: vec![],
    };
    env.out.remaining.set(4);
    let mut book = Notebook::default();
    let result = book.execute(
        &globals(),
        Action::Eval,
        "limit",
        "print('ab')\n42".into(),
        &env,
    );
    drop(env);
    let size = fs::metadata(&path)?.len();
    fs::remove_file(path)?;
    assert!(
        result
            .expect_err("shared output limit")
            .to_string()
            .contains("4 MiB")
    );
    assert!(size <= 4 && book.0.is_empty());
    Ok(())
}
