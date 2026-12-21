use super::{
    ops,
    runtime::{self, Notebook},
};
use anyhow::{Result, ensure};
use freehands_code_mode::Action;
use std::io::{Read, Seek};

fn cell(book: &mut Notebook, code: &str) -> Result<String> {
    let mut file = tempfile::tempfile()?;
    let io = ops::Io {
        out: file.try_clone()?,
        env: vec![],
        written: 0,
    };
    let action = if code == "pop" {
        Action::Pop
    } else {
        Action::Eval
    };
    book.execute(action, code, code, io)?;
    file.rewind()?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text.trim_end().into())
}

#[test]
fn closures_observe_live_slots_across_shadowing_failure_and_pop() -> Result<()> {
    let mut b = Notebook::new()?;
    cell(
        &mut b,
        "let n=0; const inc=()=>++n; const get=()=>n // saved",
    )?;
    assert_eq!(cell(&mut b, "let n=10; [inc(),get(),n]")?, "[1,1,10]");
    assert_eq!(cell(&mut b, "n+=1; [inc(),n]")?, "[2,11]");
    cell(&mut b, "pop")?;
    ensure!(cell(&mut b, "inc(); n++; throw Error('rollback')").is_err());
    assert_eq!(cell(&mut b, "[get(),n]")?, "[1,10]");
    cell(&mut b, "pop")?;
    cell(&mut b, "pop")?;
    assert_eq!(cell(&mut b, "[get(),n]")?, "[0,0]");
    ensure!(cell(&mut b, "inc=4").is_err());
    Ok(())
}

#[test]
fn hoisted_vars_destructuring_and_inspector_types() -> Result<()> {
    let mut b = Notebook::new()?;
    cell(
        &mut b,
        "if(true){ var {x:y}={x:3} } const [a, ...rest]=[4,5]; class C {static {var hidden=0}}",
    )?;
    assert_eq!(
        cell(&mut b, "[y,a,rest,typeof hidden];;")?,
        r#"[3,4,[5],"undefined"]"#
    );
    let rows = b.bindings()?;
    ensure!(
        rows.len() == 4 && rows.iter().any(|(_, n, t)| n == "y" && t == "number = 3"),
        "{rows:?}"
    );
    assert_eq!(cell(&mut b, "'string result';;")?, "string result");
    Ok(())
}

#[test]
fn display_cycles_collections_and_accessors_without_reading_getters() -> Result<()> {
    let mut b = Notebook::new()?;
    cell(
        &mut b,
        "let calls=0; const v={ get x(){calls++;return 7} };v.self=v;",
    )?;
    let result = cell(
        &mut b,
        "print(v, new Map([['x',1n]]), new Set([2]), NaN, Infinity, -0, /hi/g)",
    )?;
    for expected in [
        "[Accessor]",
        "[Circular]",
        r#"Map {"x" => 1n}"#,
        "Set {2}",
        "NaN Infinity -0 /hi/g",
    ] {
        ensure!(result.contains(expected), "{result}");
    }
    assert_eq!(cell(&mut b, "calls")?, "0");
    Ok(())
}

#[test]
fn draft_offsets_and_cell_stack_use_original_source() -> Result<()> {
    let draft = "const emoji='😀'; let π=1; let π=2;";
    let Err(error) = runtime::draft(draft) else {
        anyhow::bail!("Duplicate declaration accepted")
    };
    assert_eq!(draft.get(error.start..error.end), Some("π"));
    let mut b = Notebook::new()?;
    cell(&mut b, "function bad(){\n throw new Error('boom')\n}")?;
    let msg = cell(&mut b, "let x=42; bad()")
        .expect_err("exception")
        .to_string();
    ensure!(
        msg.contains("cell-1.js:2:8") && msg.contains("cell-2.js:1:11"),
        "{msg}"
    );
    ensure!(!msg.contains("cell-1.js:4"), "wrapper leaked: {msg}");
    Ok(())
}

#[test]
fn bounded_output_and_strict_unicode_do_not_break_next_cell() -> Result<()> {
    let mut b = Notebook::new()?;
    ensure!(cell(&mut b, r#"print('\ud800')"#).is_err());
    let error = cell(&mut b, "'a'.repeat(4194305)").expect_err("oversized display");
    ensure!(error.to_string().contains("4 MiB"), "{error}");
    assert_eq!(cell(&mut b, "'π😀'")?, "π😀");
    ensure!(freehands_code_mode::worker::capture_pipe(std::io::repeat(0).take(4194305)).is_err());
    Ok(())
}

#[test]
fn rejected_promises_rollback_but_pending_promises_require_reset() -> Result<()> {
    let mut b = Notebook::new()?;
    cell(&mut b, "let x=1")?;
    ensure!(cell(&mut b, "x=3; (async()=>{await 0;throw Error('lost')})(); 1").is_err());
    ensure!(!b.discard);
    assert_eq!(
        cell(&mut b, "const p=Promise.reject(1); await p.catch(()=>x)")?,
        "1"
    );
    ensure!(cell(&mut b, "const stuck=new Promise(()=>{}); 0").is_err());
    ensure!(b.discard);
    Ok(())
}

#[test]
fn hundreds_of_cells_do_not_replay_or_duplicate_bindings() -> Result<()> {
    let mut b = Notebook::new()?;
    cell(&mut b, "let count=0; const next=()=>++count")?;
    for i in 1..=500 {
        assert_eq!(cell(&mut b, "next()")?, i.to_string());
    }
    assert_eq!(b.depth(), 501);
    assert_eq!(b.bindings()?.len(), 2);
    for _ in 0..500 {
        cell(&mut b, "pop")?;
    }
    assert_eq!(cell(&mut b, "count")?, "0");
    Ok(())
}

#[test]
fn lexical_layers_can_chain_and_pop_without_losing_earlier_names() -> Result<()> {
    let mut b = Notebook::new()?;
    cell(&mut b, "const v0=0")?;
    for i in 1..=500 {
        let code = format!("const v{i} = v{} + 1", i - 1);
        cell(&mut b, &code)?;
    }
    assert_eq!(cell(&mut b, "[v0,v250,v500]")?, "[0,250,500]");
    assert_eq!(b.bindings()?.len(), 501);
    Ok(())
}

#[test]
fn oversized_backing_store_fails_without_resetting_the_worker() -> Result<()> {
    let mut b = Notebook::new()?;
    assert_eq!(
        cell(&mut b, "const bytes = new Uint8Array(4096); bytes[1] = 42")?,
        "42"
    );
    for code in [
        "new ArrayBuffer(2**28)",
        "new ArrayBuffer(0,{maxByteLength:2**28})",
    ] {
        let error = cell(&mut b, code).expect_err("oversize allocation");
        ensure!(error.to_string().contains("RangeError"), "{error}");
    }
    assert_eq!(cell(&mut b, "bytes[1]")?, "42");
    Ok(())
}

#[test]
fn prelude_batches_more_than_eight_commands_in_order() -> Result<()> {
    let mut b = Notebook::new()?;
    cell(
        &mut b,
        "const parallel_capture = null; const git = ['git', '--version']",
    )?;
    let output = cell(
        &mut b,
        r#"
        const commands = Array(9).fill(git)
        commands[7] = ['freehands-missing-program-test']
        const results = prelude.parallel_capture(commands)
        results.map(([code]) => code)
    "#,
    )?;
    assert_eq!(output, "[0,0,0,0,0,0,0,127,0]");
    Ok(())
}

#[test]
fn size_errors_precede_decoding_at_split_utf8_boundaries() -> Result<()> {
    use freehands_code_mode::worker::{read_lines, read_text};
    use std::io::{SeekFrom, Write};
    let mut file = tempfile::NamedTempFile::new()?;
    file.seek(SeekFrom::Start(16 * 1024 * 1024 - 1))?;
    file.write_all("😀".as_bytes())?;
    let path = file.path().to_str().expect("UTF-8 path");
    for result in [read_lines(path, 1, 1), read_text(path)] {
        ensure!(
            result
                .expect_err("expected rejection")
                .to_string()
                .contains("16 MiB")
        );
    }
    Ok(())
}

#[test]
fn top_level_arguments_never_exposes_generated_source() -> Result<()> {
    let mut b = Notebook::new()?;
    cell(
        &mut b,
        "function f(){return arguments[0]} const g=()=>typeof arguments",
    )?;
    assert_eq!(
        cell(&mut b, "print(f(42),g(),typeof arguments)")?,
        "42 undefined undefined"
    );
    ensure!(
        cell(&mut b, "arguments[0]")
            .expect_err("expected rejection")
            .to_string()
            .contains("ReferenceError")
    );
    Ok(())
}

#[test]
fn throwing_command_getters_retain_exception_identity() -> Result<()> {
    let mut b = Notebook::new()?;
    let result = cell(
        &mut b,
        r#"
        const marker = Error('getter'); const bad = []
        Object.defineProperty(bad,0,{get(){throw marker}})
        const caught = f => {try {f()} catch(e) {return marker===e}}
        print(caught(()=>parallel(bad)),caught(()=>run('git',bad)),caught(()=>parallel_capture([bad])))
    "#,
    )?;
    assert_eq!(result, "true true true");
    Ok(())
}

#[test]
fn formatting_survives_invalid_members_and_modified_intrinsics() -> Result<()> {
    let mut b = Notebook::new()?;
    let result = cell(
        &mut b,
        r#"
        const broken=[Map,Set,Date,RegExp].map(c=>Object.create(c.prototype))
        const d=new Date(NaN); const m=new Map([['key',42]])
        globalThis.Set=globalThis.Map=globalThis.Date=globalThis.String=null
        Array.prototype.join=Array.prototype.map=null
        print(new TypeError('bad'),new Error(),[,,1],{d,broken,ok:1})
    "#,
    )?;
    ensure!(
        result.contains("TypeError: bad Error [<empty>,<empty>,1]"),
        "{result}"
    );
    ensure!(
        result.contains("Invalid Date")
            && result.matches("[Unprintable]").count() == 4
            && result.contains("\"ok\":1"),
        "{result}"
    );
    assert_eq!(cell(&mut b, "m")?, r#"Map {"key" => 42}"#);
    Ok(())
}
