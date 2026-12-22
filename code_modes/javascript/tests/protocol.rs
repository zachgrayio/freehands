//! Exercise multiple actions on a single worker pipe, unlike host-side inspect.
use anyhow::{Result, ensure};
use freehands_code_mode::{self as wire, Action, Host, Worker};
use std::process::{Command, Stdio};

fn send(out: &mut impl std::io::Write, msg: &Host<'_>) -> Result<()> {
    out.write_all(&wire::encode(msg, wire::HOST_LIMIT)?)?;
    Ok(())
}

#[test]
fn inspect_and_check_do_not_affect_the_live_notebook() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_freehands_javascript"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().expect("piped stdin");
    send(
        &mut input,
        &Host::Initialize {
            protocol: wire::VERSION,
            check_only: false,
        },
    )?;
    let cases = [
        (Action::Inspect, "globalThis.secret=42", 0, "42"),
        (Action::Eval, "const x=7; typeof secret", 0, "undefined"),
        (
            Action::Inspect,
            "new Promise(()=>{})",
            1,
            "Unresolved promise",
        ),
        (Action::Eval, "x", 0, "7"),
    ];
    for (i, (action, code, _, _)) in cases.iter().enumerate() {
        send(
            &mut input,
            &Host::Execute {
                action: *action,
                code: (*code).into(),
                description: "test".into(),
                table_path: None,
                output: dir.path().join(i.to_string()).to_string_lossy(),
                env: vec![],
            },
        )?;
    }
    send(
        &mut input,
        &Host::Check {
            code: "const broken=".into(),
        },
    )?;
    drop(input);
    let result = child.wait_with_output()?;
    ensure!(result.status.success());
    let mut pipe = result.stdout.as_slice();
    let mut frame = vec![];
    let mut next = || -> Result<Worker> {
        ensure!(wire::receive(&mut pipe, &mut frame)?);
        Ok(serde_json::from_slice(&frame)?)
    };
    ensure!(matches!(next()?, Worker::Ready { .. }));
    for (i, (_, _, expected, text)) in cases.into_iter().enumerate() {
        ensure!(
            matches!(next()?,Worker::Completed{status,..} if status==expected),
            "case {i}"
        );
        ensure!(std::fs::read_to_string(dir.path().join(i.to_string()))?.contains(text));
    }
    ensure!(matches!(next()?,Worker::Diagnostics{errors} if !errors.is_empty()));
    Ok(())
}
