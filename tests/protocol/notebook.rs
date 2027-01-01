//! Exercise the real CLI, peer guard, model request and standalone providers.
use super::*;
use anyhow::{Context, Result, ensure};

#[tokio::test]
async fn sql_cells_share_tables_and_publish_grid_and_bindings() -> Result<()> {
    let (_root, _listener, mut agent) = setup(Mode::Api).await;
    agent.settings.tool = "sql".parse().expect("SQL provider");
    let view = agent.notebook_view();
    for statement in [
        "SET VARIABLE factor=2; CREATE TEMP TABLE payments AS SELECT 21 AS amount",
        "SELECT amount * getvariable('factor') AS total, NULL AS note FROM payments",
    ] {
        assert_eq!(agent.user_cell(statement, Default::default()).await?, 0);
    }
    let state = view.shared_snapshot();
    assert_eq!(state.depth, 2);
    let cell = &state.cells[1];
    assert!(cell.user && cell.output.contains("42\tNULL"));
    let grid = cell.table.as_ref().context("expected live table")?;
    assert_eq!(grid.columns, ["total", "note"]);
    assert_eq!(grid.rows[0], [Some("42".into()), None]);
    assert!(
        state
            .bindings
            .iter()
            .any(|(_, name, detail)| name == "payments" && detail.contains("amount INTEGER"))
    );
    assert!(
        state
            .bindings
            .iter()
            .any(|(_, name, detail)| name == "factor" && detail.ends_with(" = 2"))
    );
    Ok(())
}

#[tokio::test]
async fn sql_result_cache_outlives_text_preview_and_drops_with_cell() -> Result<()> {
    let (_root, _listener, mut agent) = setup(Mode::Api).await;
    agent.settings.tool = "sql".parse().expect("SQL provider");
    let view = agent.notebook_view();
    assert_eq!(
        agent
            .user_cell(
                "SELECT i FROM range(10003) t(i) ORDER BY i",
                Default::default()
            )
            .await?,
        0
    );
    let state = view.shared_snapshot();
    let cell = &state.cells[0];
    let table = cell.table.as_ref().context("table")?;
    assert_eq!(table.rows.len(), 50);
    assert_eq!((table.total_rows, table.cached_rows), (10003, 10003));
    let path = cell
        .table_file
        .as_ref()
        .context("live row cache")?
        .to_path_buf();
    let data = std::fs::read_to_string(&path)?;
    assert_eq!(data.lines().last(), Some(r#"["10002"]"#));
    assert_eq!(
        agent
            .user_cell(
                "SELECT repeat('x', 20000) AS wide FROM range(9)",
                Default::default()
            )
            .await?,
        0
    );
    let wide = view.shared_snapshot();
    assert_eq!(
        wide.cells[1]
            .table
            .as_ref()
            .context("wide table")?
            .rows
            .len(),
        6
    );
    drop(wide);
    drop(state);
    drop(view);
    drop(agent);
    assert!(!path.exists());
    Ok(())
}

fn provider(name: &str) -> std::path::PathBuf {
    std::path::Path::new(crate::host::executable())
        .with_file_name(format!("freehands_{name}{}", std::env::consts::EXE_SUFFIX))
}
#[test]
fn inspector_parser_reports_offsets_without_running_drafts() -> Result<()> {
    use freehands_code_mode::{self as wire, Host, Worker};
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let dir = tempfile::tempdir()?;
    for (mode, source, valid) in [
        (
            "ocaml",
            r#"let () = close_out (open_out "not-run");;"#,
            true,
        ),
        (
            "sql",
            "COPY (SELECT 1) TO 'not-run'; SELECT * FROM missing_table",
            true,
        ),
        ("sql", "CREATE TABLE t(x INT); SELECT '界' WHERE )", false),
        ("bash", "echo hi > not-run", true),
        ("bash", "if echo foo; then", false),
        ("cpp", "int main_answer = ;", false),
        ("cpp", "void incomplete() {", false),
        ("cpp", "std::vector<int> v = {1, 2};", true),
        ("cpp", r#"auto s = "("; // ["#, true),
        ("cpp", "auto f = [] { return 42; }; f()", true),
        ("cpp", "#include <vector>\nlist_project();", true),
        ("cpp", r#"fh::write("not-run", "test");"#, true),
        ("ocaml", "let x = ;;", false),
        ("ocaml", "let π =", false),
        ("ocaml", r"let x = '\π';;", false),
        ("ocaml", "1;; 2;;", false),
        ("ocaml", "let x = 3", false),
        ("blood", r#"write("not-run", "test")"#, true),
        ("blood", r#"shell("echo unexpected > not-run")"#, true),
        ("blood", "let s: String = \"bad\"", false),
        ("blood", r#"let x = "π" + )"#, false),
        (
            "blood",
            "fn twice(x: u64) -> u64 { x * 2 }\nlet n = 21; twice(n)",
            true,
        ),
        ("blood", "let s = \"π\"\nfn incomplete(\n", false),
        ("starlark", r#"write("not-run", "test")"#, true),
        ("starlark", "for i in range(4):\n    print(i)", true),
        ("starlark", "x = 'π' + )", false),
        ("javascript", r#"await write("not-run", "test")"#, true),
        ("javascript", "const π = )", false),
        ("javascript", "let π=1; let π=2", false),
        ("javascript", "import foo from 'foo'", false),
        ("javascript", "import('absent')", false),
        ("javascript", "export const bad = 3", false),
        ("javascript", "#!/bin/node\nprint('bad')", false),
    ] {
        let mut child = Command::new(provider(mode))
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().context("parser input")?;
        for request in [
            Host::Initialize {
                protocol: wire::VERSION,
                check_only: true,
            },
            Host::Check {
                code: source.into(),
            },
        ] {
            input.write_all(&wire::encode(&request, wire::HOST_LIMIT)?)?;
        }
        drop(input);
        let output = child.wait_with_output()?;
        assert!(output.status.success());
        let mut frames = output.stdout.as_slice();
        let mut frame = Vec::new();
        ensure!(wire::receive(&mut frames, &mut frame)?);
        let Worker::Ready { capabilities, .. } = serde_json::from_slice(&frame)? else {
            anyhow::bail!("missing ready")
        };
        assert!(capabilities.diagnostics);
        ensure!(wire::receive(&mut frames, &mut frame)?);
        let Worker::Diagnostics { errors } = serde_json::from_slice(&frame)? else {
            anyhow::bail!("missing diagnostics")
        };
        assert_eq!(errors.is_empty(), valid, "{source}: {errors:?}");
        for e in errors {
            assert!(
                source.get(e.start..e.end).is_some() && !e.message.is_empty(),
                "{source}: {e:?}"
            );
            if mode == "blood" && source.contains("String") {
                assert!(e.message.contains("Use str"));
            }
            if source == "let x = ;;" {
                assert_eq!(e.start, 8);
            }
        }
        assert!(!dir.path().join("not-run").exists());
    }
    Ok(())
}

#[test]
fn inspector_snapshots_follow_the_actual_interpreter_stack() -> Result<()> {
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
    };
    let dir = tempfile::tempdir()?;
    let mut child = Command::new(provider("ocaml"))
        .env("FREEHANDS_SESSION", dir.path())
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().context("worker input")?;
    let output = child.stdout.as_mut().context("worker output")?;
    let mut exchange = |request: Value| -> Result<Value> {
        let bytes = serde_json::to_vec(&request)?;
        input.write_all(&u32::try_from(bytes.len())?.to_be_bytes())?;
        input.write_all(&bytes)?;
        let mut header = [0; 4];
        output.read_exact(&mut header)?;
        let size = u32::from_be_bytes(header) as usize;
        ensure!(size < 65536);
        let mut data = vec![0; size];
        output.read_exact(&mut data)?;
        Ok(serde_json::from_slice(&data)?)
    };
    let greeting = exchange(json!({"type":"initialize","protocol":1}))?;
    assert_eq!(greeting["name"], "ocaml");
    assert_eq!(greeting["capabilities"]["pop"], true);
    for (action, code, status, depth, expected) in [
        ("eval", "let x = 21;;", 0, 1, "int = 21"),
        ("eval", "let x n = n * 2;;", 0, 2, "int -> int"),
        ("stack", "", 0, 2, "int -> int"),
        ("eval", "x true;;", 1, 2, "int -> int"),
        ("pop", "", 0, 1, "int = 21"),
    ] {
        let request = json!({"type":"execute","action":action,"code":code,"description":"test","env":[],"output":dir.path().join("output")});
        let response = exchange(request)?;
        assert_eq!(
            response["status"],
            status,
            "{code}: {}",
            std::fs::read_to_string(dir.path().join("output"))?
        );
        assert_eq!(response["depth"], depth);
        let bindings: Vec<(String, String, String)> =
            serde_json::from_value(response["bindings"].clone())?;
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].1, "x");
        assert_eq!(bindings[0].2, expected);
    }
    // Reuse the live interpreter: overflow must not commit the shadowing binding.
    for (code, limit) in [
        (
            "let x = print_string (String.make 4194305 'a'); 0;;",
            "Cell output exceeds 4 MiB",
        ),
        (
            "capture (Sh.print (String.make 4194305 'a'));;",
            "Command output exceeds 4 MiB",
        ),
        (r#"write "lines" (String.make 16777217 'a');;"#, "16 MiB"),
    ] {
        let path = dir.path().join("output");
        let reply = exchange(json!({"type":"execute", "action":"eval", "code":code,
            "description":"limit", "env":[], "output":path}))?;
        assert_eq!(reply["status"], 1);
        assert_eq!(reply["depth"], 1);
        assert_eq!(reply["bindings"][0][2], "int = 21");
        assert!(std::fs::metadata(&path)?.len() <= 4194304);
        assert!(std::fs::read_to_string(path)?.contains(limit));
    }
    assert!(!dir.path().join("lines").exists());
    std::fs::write(dir.path().join("session.ml"), "let answer = 42")?;
    for (action, code, expected) in [
        (
            "eval",
            r#"Unix.putenv "FH_CELL_ONLY" "temporary"; Unix.putenv "FREEHANDS_SESSION" "wrong";;"#,
            "unit",
        ),
        ("eval", r#"Sys.getenv_opt "FH_CELL_ONLY";;"#, "None"),
        (
            "eval",
            r#"let long = String.make 131071 'a' in
            write "lines" (long ^ "\n\r\n\n" ^ long ^ "\000tail");
            let lines start count = read_lines "lines" ~start ~count in
            assert (lines 1 0 = "");
            assert (lines 1 1 = long ^ "\n");
            assert (lines 2 2 = "\r\n\n");
            assert (lines 3 9 = "\n" ^ long ^ "\000tail\n");
            assert (lines 5 1 = "");;"#,
            "unit",
        ),
        (
            "inspect",
            "load_library (* comment *) (); print_int Session.answer;;",
            "42",
        ),
        ("eval", "load_library();;", "module Session"),
        (
            "eval",
            "module Data = struct let s = \"hi\" let n = 1 end;;",
            "module Data",
        ),
        (
            "eval",
            "module Data = struct let s = 42 end;;",
            "module Data",
        ),
        ("pop", "", "Removed"),
        ("eval", "Data.s, Data.n;;", "\"hi\", 1"),
        (
            "eval",
            "include struct module M = struct let n = 7 end end;;",
            "module M",
        ),
        (
            "eval",
            "include struct module M = struct let n = 42 end end;;",
            "module M",
        ),
        ("pop", "", "Removed"),
        ("eval", "M.n;;", "int = 7"),
        ("eval", "let r = ref 1 and a = 10;;", "int = 10"),
        ("eval", "let a = 20;;", "int = 20"),
        ("eval", "incr r;;", "unit"),
        ("eval", "let a = 30 and r = ref 0;;", "int = 30"),
        ("pop", "", "Removed"),
        ("eval", "a, !r;;", "20, 2"),
        ("pop", "", "Removed"),
        ("pop", "", "Removed"),
        ("pop", "", "Removed"),
        ("eval", "a, !r;;", "10, 2"),
    ] {
        let path = dir.path().join("output");
        let request = json!({"type":"execute","action":action,"code":code,"description":"test","env":[],"output":path});
        let reply = exchange(request)?;
        let text = std::fs::read_to_string(path)?;
        ensure!(
            reply["status"] == 0 && text.contains(expected),
            "{code}: {text}"
        );
    }
    drop(input);
    ensure!(child.wait()?.success());
    Ok(())
}

async fn submit(ws: &mut Socket, id: &str, args: Value) -> Result<String> {
    call_mode(ws, "ocaml", id, args).await
}
async fn call_mode(ws: &mut Socket, tool: &str, id: &str, args: Value) -> Result<String> {
    let calls =
        json!([{"type":"function_call", "name":tool, "call_id":id, "arguments":args.to_string()}]);
    send(ws, done(id, calls)).await;
    let next = recv(ws).await;
    assert_eq!(next["previous_response_id"], id);

    let reply = next["input"]
        .as_array()
        .context("No model input")?
        .iter()
        .find(|v| v["type"] == "function_call_output" && v["call_id"] == id)
        .context("No notebook result")?;
    if tool == "ocaml" {
        assert_eq!(resets(&next), usize::from(id == "timeout"), "{id}: {reply}");
    }
    Ok(reply["output"]
        .as_str()
        .context("Missing cell output")?
        .into())
}

async fn eval(ws: &mut Socket, id: &str, code: &str) -> Result<String> {
    submit(
        ws,
        id,
        json!({"action":"eval", "description":id,"code":code}),
    )
    .await
}

async fn check_batch(ws: &mut Socket) -> Result<()> {
    let call = |id: &str, action: &str, code: &str| {
        let mut args = json!({"action":action,"description":id,"code":code});
        if id == "slow-inspect" {
            args["timeout_s"] = json!(1);
        }
        json!({"type":"function_call","name":"ocaml","call_id":id,"arguments":args.to_string()})
    };
    // Both inspections must reach this barrier before either can finish.
    // A third worker deliberately blocks until its product deadline expires.
    let barrier = TcpListener::bind("127.0.0.1:0").await?;
    let probe = format!(
        r#"let x =
      assert (Sys.getenv "GIT_OPTIONAL_LOCKS" = "0");
      let fd = Unix.socket Unix.PF_INET Unix.SOCK_STREAM 0 in
      Unix.connect fd (Unix.ADDR_INET (Unix.inet_addr_loopback, {}));
      let byte = Bytes.create 1 in
      assert (Unix.recv fd byte 0 1 [] = 1 && Bytes.get byte 0 = 'y');
      Unix.close fd; 99;;"#,
        barrier.local_addr()?.port()
    );
    let calls = json!([
        call("define", "eval", "let x = 21;;"),
        call("a", "inspect", &probe),
        call("b", "inspect", &probe),
        call(
            "slow-inspect",
            "inspect",
            "let r,w = Unix.pipe () in let _ = Unix.read r (Bytes.create 1) 0 1 in Unix.close w;;"
        ),
        call("isolated", "inspect", "x;;"),
        call("after", "eval", "x + 1;;")
    ]);
    send(ws, done("batch", calls)).await;
    use tokio::io::AsyncWriteExt;
    let (mut first, _) = barrier.accept().await?;
    let (mut second, _) = barrier.accept().await?;
    first.write_all(b"y").await?;
    second.write_all(b"y").await?;
    let next = recv(ws).await;
    assert_eq!(next["previous_response_id"], "batch");
    let outputs: Vec<_> = next["input"]
        .as_array()
        .context("input")?
        .iter()
        .filter(|v| v["type"] == "function_call_output")
        .collect();
    assert_eq!(
        outputs
            .iter()
            .map(|v| v["call_id"].as_str().expect("call id"))
            .collect::<Vec<_>>(),
        ["define", "a", "b", "slow-inspect", "isolated", "after"]
    );
    let text = |i: usize| outputs[i]["output"].as_str().expect("tool output");
    assert!(text(0).contains("val x : int = 21"));
    assert!(text(3).contains("inspect worker discarded"), "{}", text(3));
    assert!(text(4).contains("Unbound value"), "{}", text(4));
    assert!(text(5).contains("int = 22"));
    assert_eq!(resets(&next), 0);
    for i in [1, 2] {
        ensure!(text(i).contains("int = 99"), "{}", text(i));
    }
    Ok(())
}

#[test]
fn ripgrep_subcommand_respects_gitignore_in_exported_trees() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join(".gitignore"), "target/\n")?;
    std::fs::create_dir(dir.path().join("target"))?;
    std::fs::write(dir.path().join("target/diagnostic"), "generated")?;
    std::fs::write(dir.path().join("source"), "source")?;
    for (flags, expected) in [
        (&[][..], false),
        (&["--no-ignore"][..], true),
        (&["--require-git"][..], true),
    ] {
        let output = std::process::Command::new(crate::host::executable())
            .current_dir(dir.path())
            .env_remove("RIPGREP_CONFIG_PATH")
            .args(["rg", "--files"])
            .args(flags)
            .output()?;
        let files = String::from_utf8(output.stdout)?;
        assert!(output.status.success() && files.contains("source"));
        assert_eq!(files.contains("diagnostic"), expected, "{files}");
    }
    Ok(())
}

#[test]
fn ripgrep_subcommand_preserves_status() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("-file"), "first\nπ needle\n")?;
    for (args, code, expected) in [
        (&["--version"][..], 0, "ripgrep "),
        (&["-nF", "--", "π needle", "-file"], 0, "2:π needle"),
        (&["-P", "(?<=π )needle", "--", "-file"], 0, "π needle"),
        (&["-q", "absent", "--", "-file"], 1, ""),
        (&["(", "--", "-file"], 2, ""),
    ] {
        let output = std::process::Command::new(crate::host::executable())
            .current_dir(dir.path())
            .env("PATH", dir.path())
            .env_remove("RIPGREP_CONFIG_PATH")
            .arg("rg")
            .args(args)
            .output()?;
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        let text = String::from_utf8(output.stdout)?;
        if args == ["--version"] {
            assert!(text.starts_with(expected), "{text}");
        } else {
            assert_eq!(text.trim_end(), expected, "{args:?}");
        }
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn ripgrep_subcommand_preserves_path_bytes() -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let dir = tempfile::tempdir()?;
    // APFS requires valid UTF-8; use a non-ASCII name without a normalization variant.
    #[cfg(target_os = "macos")]
    let file = std::ffi::OsStr::new("raw-π");
    #[cfg(not(target_os = "macos"))]
    let file = std::ffi::OsStr::from_bytes(b"raw-\xff");
    std::fs::write(dir.path().join(file), "needle\n")?;
    let output = std::process::Command::new(crate::host::executable())
        .current_dir(dir.path())
        .args(["rg", "--no-config", "-l", "needle"])
        .arg(file)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, [file.as_bytes(), b"\n"].concat());
    Ok(())
}

#[test]
fn ripgrep_subcommand_owns_flags_and_skips_agent_startup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut rg = std::process::Command::new(crate::host::executable());
    rg.current_dir(dir.path())
        .env("FREEHANDS_TOOL", "not-an-agent-tool")
        .env("FREEHANDS_HOME", dir.path().join("unused"))
        .env("TMPDIR", dir.path().join("absent"))
        .env("RIPGREP_CONFIG_PATH", dir.path().join("config"))
        .arg("rg");
    std::fs::write(dir.path().join("config"), "--ignore-case\n")?;
    std::fs::write(dir.path().join("a file"), "One\nTwo\n")?;
    let output = rg.args(["-n", "--", "two", "a file"]).output()?;
    ensure!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout)?.trim(), "2:Two");
    assert!(!dir.path().join("unused").exists());
    Ok(())
}

#[tokio::test]
async fn bash_ripgrep_fallback_preserves_pipes_and_arguments() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // Force an empty search path *after* shell startup, even on CI with rg installed.
    std::fs::write(dir.path().join("init.bash"), "PATH=$PWD\n")?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut child = tokio::process::Command::new(crate::host::executable())
        .args(["--auth", "api", "--tool", "bash", "exec", "search"])
        .env("OPENAI_API_KEY", "test-key")
        .env(
            "OPENAI_BASE_URL",
            format!("http://{}/v1", server.local_addr()?),
        )
        .env("FREEHANDS_HOME", dir.path().join("home"))
        .env("FREEHANDS_NOTEBOOK_LOGIN", "0")
        .env("BASH_ENV", "./init.bash")
        .env_remove("RIPGREP_CONFIG_PATH")
        .current_dir(dir.path())
        .kill_on_drop(true)
        .spawn()?;
    let (stream, _) = server.accept().await?;
    let mut ws = accept_async(stream).await?;
    let first = recv(&mut ws).await;
    let spec = &first["tools"][0];
    let description = spec["description"]
        .as_str()
        .context("Bash tool description")?;
    assert!(spec.get("strict").is_none(), "{spec}");
    assert!(description.contains("timeout_s") && description.contains("nohup"));
    assert_eq!(
        spec["parameters"],
        json!({
            "type":"object", "additionalProperties":false, "required":["command"],
            "properties":{
                "command":{"type":"string"},
                "timeout_s":{"type":"integer","description":"seconds before the command is killed"}
            }
        })
    );
    let prompt = first["input"][0].to_string();
    assert!(prompt.contains("Tool: bash."));
    assert!(prompt.contains("add it as an input_image part"));
    let env = first["input"][1].to_string();
    assert!(env.contains("cwd:") && !env.contains("On PATH:"));
    assert!(!prompt.contains("Description field") && !prompt.contains("Bias towards action"));
    let args = json!({"command": r#"! shopt -q login_shell && [[ $(type -t rg) == function ]] && printf '%s\n' skip 'a b$' | rg -nF 'a b$' | rg -P '(?<=2:)a'"#});
    let calls = json!([{"type":"function_call", "name":"bash", "call_id":"rg", "arguments":args.to_string()}]);
    send(&mut ws, done("search", calls)).await;
    let next = recv(&mut ws).await;
    let input = next["input"].as_array().context("No model input")?;
    let status = input.last().context("no meter")?["content"][0]["text"]
        .as_str()
        .context("no status text")?;
    assert!(
        status.starts_with("[harness] turn 1 | context ") && status.ends_with("min elapsed"),
        "{status}"
    );
    ensure!(
        input.iter().any(|item| item["call_id"] == "rg"
            && item["output"]
                .as_str()
                .is_some_and(|out| out.contains("2:a b$") && out.contains("[eval 0]"))),
        "{input:?}"
    );
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

mod jobs;

mod plugins;
#[tokio::test]
async fn filesystem_activity_is_opt_in_and_not_tool_output() -> Result<()> {
    for enabled in [false, true] {
        let outside = tempfile::tempdir()?;
        let dir = tempfile::tempdir_in(outside.path())?;
        let (_root, home, mut child, mut ws) =
            start_exec_in("javascript", tempfile::tempdir()?, dir, false, &[], enabled).await?;
        let code = r#"write('../outside-π', 'private-body'); 'done'"#;
        let text = call_mode(
            &mut ws,
            "javascript",
            "write",
            json!({"action":"eval", "code":code}),
        )
        .await?;
        ensure!(
            text.contains("done") && !text.contains("outside-π"),
            "{text}"
        );
        // Simulate an unrelated process between cells. It must only be
        // reported by the native observer, never as an attributed write.
        std::fs::write(outside.path().join("unrelated"), "local only")?;
        let meta = freehands::session::all(home.path())?
            .pop()
            .context("session")?;
        let events = home
            .path()
            .join("sessions")
            .join(meta.id)
            .join("events.jsonl");
        if enabled {
            // Native notifications, particularly FSEvents, can be delayed.
            for _ in 0..30 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                let output = call_mode(
                    &mut ws,
                    "javascript",
                    "tick",
                    json!({"action":"eval","code":"1"}),
                )
                .await?;
                ensure!(!output.contains("unrelated"));
                if std::fs::read_to_string(&events)?.contains("unrelated") {
                    break;
                }
            }
        }
        send(&mut ws, done("finish", say("ok"))).await;
        ensure!(child.wait().await?.success());
        let log = std::fs::read_to_string(events)?;
        let rows = log
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        let helper = rows
            .iter()
            .find(|r| r["kind"] == "filesystem_activity" && r["data"]["source"] == "helper");
        ensure!(
            helper.is_some() == enabled,
            "helper telemetry opt-in: {enabled}"
        );
        ensure!(rows.iter().any(|r| r["kind"] == "filesystem_coverage") == enabled);
        let observed = rows.iter().any(|r| {
            r["kind"] == "filesystem_activity"
                && r["data"]["source"] == "observed"
                && r["data"]["paths"]
                    .as_object()
                    .is_some_and(|paths| paths.keys().any(|p| p.ends_with("unrelated")))
        });
        ensure!(observed == enabled, "native observer opt-in: {enabled}");
        if let Some(row) = helper {
            ensure!(!row.to_string().contains("unrelated"));
            ensure!(
                row["data"]["provider"] == "javascript" && row["data"]["incomplete"] == false,
                "{row}"
            );
            ensure!(
                row["data"]["paths"][0]
                    .as_str()
                    .is_some_and(|p| p.ends_with("outside-π"))
            );
            ensure!(!row.to_string().contains("private-body"));
        }
    }
    Ok(())
}

async fn job_session(
    tool: &str,
) -> Result<(
    tempfile::TempDir,
    tempfile::TempDir,
    tokio::process::Child,
    Socket,
)> {
    start_session(tool, tempfile::tempdir()?).await
}

#[tokio::test]
async fn peered_exec_rejects_stale_write_with_only_the_exact_modified_hunk() -> Result<()> {
    let (dir, home, mut a, mut first) =
        start_exec("starlark", tempfile::tempdir()?, false, &["--peer"]).await?;
    let (dir, _home, mut b, mut second) =
        start_exec_in("starlark", home, dir, false, &["--peer"], false).await?;
    let call = |id: &str, code: &str, paths: &[&str]| {
        let args = json!({"action":"eval", "code":code, "editing":paths});
        json!([{"type":"function_call", "name":"starlark", "call_id":id, "arguments":args.to_string()}])
    };
    std::fs::write(dir.path().join("shared"), "original")?;
    std::fs::write(dir.path().join("other"), "private")?;
    send(
        &mut first,
        done("read", call("read", "read('shared')", &[])),
    )
    .await;
    recv(&mut first).await;
    send(
        &mut second,
        done(
            "update",
            call(
                "update",
                "write('shared', 'changed')\nwrite('other', 'unrelated')",
                &["shared", "other"],
            ),
        ),
    )
    .await;
    recv(&mut second).await;
    send(
        &mut first,
        done(
            "edit",
            call("edit", "write('shared', 'stale')", &["shared"]),
        ),
    )
    .await;
    let next = recv(&mut first).await;
    let text = next["input"].to_string();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("shared"))?,
        "changed"
    );
    ensure!(
        text.contains("[conflict]")
            && text.contains("untrusted snapshot")
            && text.contains("-original")
            && text.contains("+changed"),
        "{text}"
    );
    ensure!(
        !text.contains("+unrelated") && !text.contains("-private"),
        "{text}"
    );
    for (ws, child) in [(&mut first, &mut a), (&mut second, &mut b)] {
        send(ws, done("finish", say("done"))).await;
        ensure!(child.wait().await?.success());
    }
    Ok(())
}

#[tokio::test]
async fn solo_text_exec_does_not_snapshot_the_workspace() -> Result<()> {
    let (_root, home, mut child, mut ws) =
        start_exec("bash", tempfile::tempdir()?, false, &[]).await?;
    send(&mut ws, done("finish", say("no tools"))).await;
    ensure!(child.wait().await?.success());
    ensure!(
        !home.path().join("snapshots").exists(),
        "text-only answer scanned the workspace"
    );
    Ok(())
}

#[tokio::test]
async fn solo_exec_edits_can_be_undone_after_resume() -> Result<()> {
    use freehands::session::{self, undo::Snapshots};
    use std::fs;
    let (root, home, mut child, mut ws) =
        start_exec("bash", tempfile::tempdir()?, false, &[]).await?;
    let file = root.path().join("document");
    // An outside change during the first model request belongs to the baseline.
    fs::write(&file, "before")?;
    for id in ["first", "second"] {
        let args = json!({"command":format!("printf {id} > document")});
        send(&mut ws, done(id, json!([{"type":"function_call","name":"bash","call_id":id,"arguments":args.to_string()}]))).await;
        recv(&mut ws).await;
        assert_eq!(fs::read_to_string(&file)?, id);
    }
    send(&mut ws, done("finish", say("changed"))).await;
    ensure!(child.wait().await?.success());
    let meta = session::all(home.path())?.pop().context("exec session")?;
    let saved = Session::open(
        home.path(),
        &meta.cwd,
        Mode::Local,
        meta.model,
        meta.effort,
        Some(&meta.id),
    )?;
    let db = Snapshots::new(&saved)?;
    let plan = db.preview(None).await?;
    assert_eq!(plan.steps.len(), 1);
    db.undo(&plan, false).await?;
    assert_eq!(fs::read_to_string(file)?, "before");
    Ok(())
}

#[tokio::test]
async fn peered_exec_invalidates_only_observed_paths() -> Result<()> {
    let (dir, home, mut a, mut first) =
        start_exec("starlark", tempfile::tempdir()?, false, &["--peer"]).await?;
    let (dir, _home, mut b, mut second) =
        start_exec_in("starlark", home, dir, false, &["--peer"], false).await?;
    let write = |path: &str, value: &str, editing: &[&str]| {
        let code = format!("write('{path}', '{value}')");
        let args = json!({"action":"eval", "code":code, "editing":editing});
        json!({"type":"function_call", "name":"starlark", "call_id":path, "arguments":args.to_string()})
    };
    // B writes while A's original request is in flight, including one undeclared edit.
    let edits = json!([
        write("shared", "original", &["shared"]),
        write("incidental", "observed", &[]),
    ]);
    send(&mut second, done("b", edits)).await;
    recv(&mut second).await;
    let edits = json!([
        write("other", "independent", &["other"]),
        write("shared", "stale", &["shared"]),
        write("incidental", "stale", &["incidental"]),
    ]);
    send(&mut first, done("a", edits)).await;
    let next = recv(&mut first).await;
    let read = |name| std::fs::read_to_string(dir.path().join(name));
    assert_eq!(read("other")?, "independent");
    assert_eq!(read("shared")?, "original");
    assert_eq!(read("incidental")?, "observed");
    assert!(next["input"].to_string().contains("[conflict]"));
    for (ws, child) in [(&mut first, &mut a), (&mut second, &mut b)] {
        send(ws, done("finish", say("done"))).await;
        ensure!(child.wait().await?.success());
    }
    Ok(())
}

#[tokio::test]
async fn sync_exec_waits_for_a_ticket_and_holds_the_session_until_eof() -> Result<()> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut child = tokio::process::Command::new(crate::host::executable())
        .args([
            "exec", "--peer", "--json", "--sync", "--tool", "bash", "--auth", "api",
        ])
        .env("FREEHANDS_HOME", home.path())
        .env("OPENAI_API_KEY", "test-key")
        .env(
            "OPENAI_BASE_URL",
            format!("http://{}/v1", server.local_addr()?),
        )
        .current_dir(dir.path())
        .env("FREEHANDS_NO_SNAPSHOTS", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().context("stdout")?).lines();
    let ready = lines.next_line().await?.context("ready")?;
    assert_eq!(
        serde_json::from_str::<Value>(&ready)?,
        json!({"ready":true})
    );
    let prompt = "first line\nsecond \"quoted\" line";
    child
        .stdin
        .as_mut()
        .context("stdin")?
        .write_all(format!("{}\n", json!(prompt)).as_bytes())
        .await?;
    let (stream, _) = server.accept().await?;
    let mut ws = accept_async(stream).await?;
    let first = recv(&mut ws).await;
    assert!(
        first["input"]
            .to_string()
            .contains(&json!(prompt).to_string())
    );
    send(&mut ws, done("reply", say("finished"))).await;
    let line = lines.next_line().await?.context("answer")?;
    assert_eq!(serde_json::from_str::<Value>(&line)?["answer"], "finished");
    // Prove the session is still serving peer queries after the result,
    // rather than inferring it from a brief absence of stdout.
    let peers = freehands::peer::run(home.path(), dir.path(), freehands::peer::Command::List)?;
    assert_eq!(serde_json::from_str::<Vec<Value>>(&peers)?.len(), 1);
    assert!(child.try_wait()?.is_none());
    drop(child.stdin.take());
    let output = child.wait_with_output().await?;
    assert!(output.status.success());
    assert!(lines.next_line().await?.is_none());
    let warning = String::from_utf8(output.stderr)?;
    assert!(
        warning.contains("FREEHANDS_NO_SNAPSHOTS") && warning.contains("whole workspace"),
        "{warning}"
    );
    Ok(())
}

async fn start_session(
    tool: &str,
    home: tempfile::TempDir,
) -> Result<(
    tempfile::TempDir,
    tempfile::TempDir,
    tokio::process::Child,
    Socket,
)> {
    start_exec(tool, home, false, &[]).await
}
async fn start_exec(
    tool: &str,
    home: tempfile::TempDir,
    empty_path: bool,
    exec_options: &[&str],
) -> Result<(
    tempfile::TempDir,
    tempfile::TempDir,
    tokio::process::Child,
    Socket,
)> {
    start_exec_in(
        tool,
        home,
        tempfile::tempdir()?,
        empty_path,
        exec_options,
        false,
    )
    .await
}

async fn start_exec_in(
    tool: &str,
    home: tempfile::TempDir,
    dir: tempfile::TempDir,
    empty_path: bool,
    exec_options: &[&str],
    activity: bool,
) -> Result<(
    tempfile::TempDir,
    tempfile::TempDir,
    tokio::process::Child,
    Socket,
)> {
    // Git runs shell aliases at the repository root. A temp directory may
    // itself live under a checkout (for example, a tracked home directory).
    git2::Repository::init(dir.path())?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut command = tokio::process::Command::new(crate::host::executable());
    if activity {
        command
            .env("FREEHANDS_FS_ACTIVITY", "1")
            .env("FREEHANDS_NOTEBOOK_LOGIN", "0")
            .env_remove("FREEHANDS_WATCH_DIRS")
            .env("HOME", home.path())
            .env("USERPROFILE", home.path());
    } else {
        command.env_remove("FREEHANDS_FS_ACTIVITY");
    }
    if empty_path {
        command
            .env("PATH", dir.path())
            .env("FREEHANDS_NOTEBOOK_LOGIN", "0")
            .env_remove("RIPGREP_CONFIG_PATH");
    }
    let mut child = command
        .args([
            "--auth",
            "api",
            "--memory",
            "self",
            "--tool",
            tool,
            "--self-continuation=true",
            "exec",
        ])
        .args(exec_options)
        .arg("run notebook")
        .env("OPENAI_API_KEY", "test-key")
        .env(
            "OPENAI_BASE_URL",
            format!("http://{}/v1", server.local_addr()?),
        )
        .env("FREEHANDS_HOME", home.path())
        .current_dir(dir.path())
        .kill_on_drop(true)
        .spawn()?;
    let (stream, _) = tokio::select! {
        accepted = server.accept() => accepted?,
        status = child.wait() => anyhow::bail!("exec exited before connecting: {}", status?),
    };
    let mut ws = accept_async(stream).await?;
    let first = recv(&mut ws).await;
    if tool == "auto" {
        let names = first["tools"]
            .as_array()
            .context("tools")?
            .iter()
            .map(|t| &t["name"])
            .collect::<Vec<_>>();
        assert_eq!(names, ["sql", "ocaml", "bash"]);
        for (i, actions) in [
            json!(["eval", "inspect", "help"]),
            json!(["eval", "inspect", "stack", "pop", "help"]),
            json!(["eval", "inspect", "help"]),
        ]
        .iter()
        .enumerate()
        {
            let props = &first["tools"][i]["parameters"]["properties"];
            assert_eq!(&props["action"]["enum"], actions);
            assert!(props.get("description").is_none());
            assert!(props.get("editing").is_none());
        }
        let prefix = first["input"][0].to_string();
        assert!(
            prefix.contains("Choose a provider per call") && !prefix.contains("Your only tool")
        );
        assert!(prefix.contains("parallel_capture") && !prefix.contains("21 * 2"));
        assert!(prefix.contains("start with SQL when available"));
        assert!(prefix.contains("managed jobs in ocaml."));
        for (i, example) in ["read_csv", "parallel [[", "rg -nF"].iter().enumerate() {
            let description = first["tools"][i]["description"]
                .as_str()
                .context("description")?;
            assert!(description.contains(*example), "{description}");
        }
    } else {
        ensure!(first["tools"][0]["name"] == tool);
    }
    let spec = &first["tools"][0];
    assert!(spec.get("strict").is_none());
    let params = &spec["parameters"];
    assert!(params["properties"].get("description").is_none());
    let instructions = first["input"][0].to_string();
    assert!(
        !instructions.contains("short description") && !instructions.contains("Description field")
    );
    if exec_options.contains(&"--peer") {
        assert_eq!(params["required"], json!(["action"]));
    } else {
        assert!(!instructions.contains("Bias towards action"));
    }
    if matches!(tool, "babashka" | "nbb") {
        ensure!(
            instructions.contains("freehands rg")
                && instructions.contains("parallel-capture")
                && instructions.contains("replace-once")
                && (instructions.contains("wait-job") != exec_options.contains(&"--peer")),
            "{instructions}"
        );
    }
    if tool == "starlark" {
        let prompt = first["input"][0].to_string();
        ensure!(
            prompt.contains("Starlark notebook")
                && prompt.contains("freehands rg")
                && (prompt.contains("wait(job)") != exec_options.contains(&"--peer"))
                && prompt.contains("replace_once")
                && prompt.contains("line:byte")
                && !prompt.contains("OCaml"),
            "{prompt}"
        );
    }
    if tool == "python" {
        let props = &first["tools"][0]["parameters"]["properties"];
        if instructions.contains("Python notebook") {
            assert_eq!(
                props["action"]["enum"],
                json!(["eval", "inspect", "stack", "pop"])
            );
            assert!(
                instructions.contains("parallel_capture") && instructions.contains("wait(job)")
            );
        } else {
            // Minimal third-party protocol fixture.
            assert_eq!(props["action"]["enum"], json!(["eval"]));
            assert!(instructions.contains("Evaluate Python"));
        }
        assert!(!props.to_string().contains("OCaml"));
    }
    if tool == "ocaml" {
        ensure!(
            first["input"][0].to_string().contains("await job") != exec_options.contains(&"--peer")
        );
        ensure!(
            first["input"]
                .to_string()
                .contains("Available via freehands: rg")
        );
    }
    Ok((dir, home, child, ws))
}

// The host test holds an exclusive lock until the exact point at which a
// command may finish. Process death releases it even if an assertion fails.
fn hold_job(root: &std::path::Path) -> Result<std::fs::File> {
    let file = std::fs::File::create(root.join("hold-job"))?;
    file.lock()?;
    Ok(file)
}

#[test]
#[ignore = "subprocess fixture for managed and foreground jobs"]
fn held_job() -> Result<()> {
    if !std::path::Path::new("hold-job").exists() {
        return Ok(());
    }
    if std::path::Path::new("report-pid").exists() {
        std::fs::write("held.pid.tmp", std::process::id().to_string())?;
        std::fs::rename("held.pid.tmp", "held.pid")?;
    }
    println!("early");
    std::fs::File::open("hold-job")?.lock_shared()?;
    if std::path::Path::new("go").exists() {
        eprintln!("late");
        std::process::exit(7);
    }
    Ok(())
}

fn held_command() -> Result<String> {
    let exe = serde_json::to_string(&std::env::current_exe()?)?;
    Ok(format!(
        r#"{exe} ["--ignored"; "--exact"; "notebook::held_job"; "--nocapture"]"#
    ))
}

#[tokio::test]
async fn exec_inspections_overlap_without_resetting_the_live_notebook() -> Result<()> {
    let (_dir, _home, mut child, mut ws) = start_exec(
        "ocaml",
        tempfile::tempdir()?,
        false,
        &["--parallel-reads=2"],
    )
    .await?;
    check_batch(&mut ws).await?;
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn peered_inspections_share_one_workspace_grant() -> Result<()> {
    // Without advertised edit intent even inspections require a reservation.
    // Acquiring it separately per child cannot pass the two-worker barrier.
    let (_dir, _home, mut child, mut ws) = start_exec(
        "ocaml",
        tempfile::tempdir()?,
        false,
        &[
            "--peer",
            "--advertise-editing",
            "false",
            "--parallel-reads=2",
        ],
    )
    .await?;
    check_batch(&mut ws).await?;
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn exec_jobs_span_cells_and_keep_output_separate() -> Result<()> {
    let (dir, _home, mut child, mut ws) = job_session("ocaml").await?;
    let hold = hold_job(dir.path())?;
    let command = held_command()?;
    let code = format!("let build = spawn {command};;");
    let text = submit(&mut ws, "start", json!({"action":"eval", "code":code})).await?;
    ensure!(
        text.contains("val build : int") && !text.contains("early"),
        "{text}"
    );
    let text = submit(&mut ws, "history", json!({"action":"stack"})).await?;
    ensure!(text.contains("#1 let build = spawn"), "{text}");
    let text = eval(
        &mut ws,
        "signal",
        r#"assert (not (poll build)); write "go" "ok";;"#,
    )
    .await?;
    ensure!(
        text.contains("unit = ()") && !text.contains("early"),
        "{text}"
    );
    drop(hold);
    let text = eval(&mut ws, "collect", "await build;;").await?;
    ensure!(
        text.contains("early") && text.contains("late") && text.contains("int = 7"),
        "{text}"
    );
    let text = eval(
        &mut ws,
        "ripgrep",
        r#"
        let path = Sys.getenv "PATH" in
        Fun.protect ~finally:(fun () -> Unix.putenv "PATH" path) (fun () ->
        Unix.putenv "PATH" (Sys.getcwd ());
        assert (Sh.eval (Sh.find_executable "rg") = None);
        assert (run "rg" ["-nF"; "ok"; "go"] = 0);
        assert (run "rg" ["-q"; "missing"; "go"] = 1);
        assert (run "rg" ["-q"; "("; "go"] = 2);
        assert (String.trim (capture (cmd "rg" ["--files"; "-g"; "go"])) = "go");
        parallel [["rg"; "--version"]];
        if not Sys.win32 then
          assert (run "/bin/bash" ["-c"; "printf 'ok\n' | rg -q ok"] = 0);
        await (spawn "rg" ["-l"; "ok"; "go"]));;"#,
    )
    .await?;
    ensure!(
        text.contains("1:ok") && text.contains("ripgrep 16.0.0") && text.contains("int = 0"),
        "{text}"
    );
    // A secondary thread must not be able to read the runner's control pipe.
    let text = eval(
        &mut ws,
        "thread",
        r#"let blocked = ref false in
        Thread.join (Thread.create (fun () ->
          try ignore (poll build) with Invalid_argument _ -> blocked := true) ());
        assert !blocked;;"#,
    )
    .await?;
    ensure!(text.contains("unit = ()"), "{text}");
    let text = eval(&mut ws, "stale", "poll build;;").await?;
    ensure!(text.contains("Unknown or collected job"), "{text}");
    let _hold = hold_job(dir.path())?;
    let text = eval(
        &mut ws,
        "kill",
        &format!("let j = spawn {command} in cancel j;;"),
    )
    .await?;
    ensure!(text.contains("unit = ()"), "{text}");
    let text = eval(
        &mut ws,
        "deadline",
        &format!("let j = spawn ~timeout_s:1 {command} in await j;;"),
    )
    .await?;
    ensure!(text.contains("int = 124"), "{text}");
    let code = r#"spawn "git" ["--version"];;"#;
    for (id, args) in [
        ("isolated", json!({"action":"inspect", "code":code})),
        (
            "editing",
            json!({"action":"eval", "editing":["file"], "code":code}),
        ),
    ] {
        let text = submit(&mut ws, id, args).await?;
        ensure!(text.contains("use run instead"), "{text}");
    }
    // An interrupted await must stop both its own job and unrelated jobs.
    let text = eval(
        &mut ws,
        "waiting",
        &format!("let waiting = spawn {command};;"),
    )
    .await?;
    ensure!(text.contains("val waiting : int"), "{text}");
    #[cfg(target_os = "linux")]
    {
        let text = eval(
            &mut ws,
            "pending",
            r#"let active = spawn "sh" ["-c"; "mkfifo hold; echo $$ > active.pid; read line <hold"];;"#,
        )
        .await?;
        ensure!(text.contains("val active : int"), "{text}");
        wait_for_file(&dir.path().join("active.pid")).await?;
    }
    let text = submit(
        &mut ws,
        "timeout",
        json!({"action":"eval", "timeout_s":1, "code":"await waiting;;"}),
    )
    .await?;
    ensure!(text.contains("notebook reset"), "{text}");
    #[cfg(target_os = "linux")]
    {
        let pid: u32 = std::fs::read_to_string(dir.path().join("active.pid"))?
            .trim()
            .parse()?;
        let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
        ensure!(!proc.exists(), "notebook reset left a job running");
    }
    let text = eval(
        &mut ws,
        "fresh",
        r#"let j = spawn "git" ["--version"] in
        assert (j <> 1); await j;;"#,
    )
    .await?;
    ensure!(
        text.contains("git version") && text.contains("int = 0"),
        "{text}"
    );
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn ocaml_notebook_persists_bindings_and_pops_without_replaying_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let sample = dir.path().join("sample");
    std::fs::create_dir(&sample)?;
    std::fs::write(sample.join(".hidden"), "Retry hidden")?;
    std::fs::write(sample.join("a"), b"\0Retry binary")?;
    std::fs::write(sample.join("b"), "first\nRetry one\nBackoff two")?;
    std::fs::write(sample.join(".gitignore"), "c\n")?;
    std::fs::write(sample.join("c"), "Retry ignored")?;
    let (server, mut term) =
        pty::launch_terminal(dir.path(), home.path(), &["--tool", "ocaml"]).await?;
    term.skip_project().await;
    term.type_keys("Run notebook\r");
    let (stream, _) = server.accept().await?;
    let mut ws = accept_async(stream).await?;
    let request = recv(&mut ws).await;
    let tools = request["tools"].as_array().context("tools")?;
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "ocaml");
    assert_eq!(tools[0]["parameters"]["required"], json!(["action"]));
    assert!(tools[0]["parameters"]["properties"]["editing"].is_object());
    assert_eq!(request["parallel_tool_calls"], true);
    assert!(request.get("instructions").is_none());
    assert_eq!(request["input"][0]["role"], "developer");
    let prompt = request["input"][0]["content"][0]["text"]
        .as_str()
        .context("notebook prompt")?;
    assert!(
        prompt.contains("OCaml notebook")
            && prompt.contains("Prefer native OCaml")
            && prompt.contains("parallel [[")
            && prompt.contains("parallel_capture")
            && prompt.contains("`rg` (ripgrep")
            && prompt.contains("read_many")
            && prompt.contains("module Data = struct")
            && prompt.contains("large intermediate values in notebook modules")
            && prompt.contains("transcript.json")
            && !prompt.contains("Tool: bash")
    );
    let context = request["input"].to_string();
    ensure!(context.contains(".git in cwd or ancestors:") && context.contains("On PATH: git"));
    check_batch(&mut ws).await?;
    #[cfg(windows)]
    {
        let result = eval(
            &mut ws,
            "path_lookup",
            r#"
          Sys.mkdir "first" 0o700; Sys.mkdir "second" 0o700;
          write "first/probe.cmd" ""; write "second/probe.exe" "";
          Unix.putenv "PATH" "first;second"; Unix.putenv "PATHEXT" ".EXE;.CMD";
          assert (run "./missing" [] = 127);
          assert (List.map fst (parallel_capture [["./missing.exe"];[".\\missing"]]) = [127;127]);
          Filename.basename (Option.get (Sh.eval (Sh.find_executable "probe")));;"#,
        )
        .await?;
        ensure!(result.contains("probe.cmd"), "{result}");
    }
    ensure!(!prompt.contains("await job"));
    let text = eval(&mut ws, "reserved", r#"spawn "git" ["--version"];;"#).await?;
    ensure!(text.contains("use run instead"), "{text}");
    let text = submit(
        &mut ws,
        "literal",
        json!({"action":"eval", "description":"  ", "code": r#"
        let edit text = replace_once text ~pattern:"aa" ~with_:"x" in
        assert (count_matches "aaaaa" ~pattern:"aa" = 2);
        assert (count_matches "aaa" ~pattern:"aa" = 1);
        assert (count_matches "πππ" ~pattern:"ππ" = 1);
        assert (count_matches "abababacababac" ~pattern:"ababac" = 2);
        assert (count_matches "" ~pattern:"abc" = 0);
        let dense = String.make 65536 'a' in
        let before = Gc.allocated_bytes () in
        assert (count_matches dense ~pattern:"a" = 65536);
        assert (count_matches dense ~pattern:"aa" = 32768);
        (* Counting must not allocate one list cell per match. *)
        assert (Gc.allocated_bytes () -. before < 65536.);
        assert (replace_once "abc\000def" ~pattern:"c\000d" ~with_:"" = "abef");
        assert (replace_once "abababac" ~pattern:"ababac" ~with_:"X" = "abX");
        assert (replace_once "a" ~pattern:"a" ~with_:"bb" = "bb");
        (match edit "before\naa\r\n  aa" with
        | exception Invalid_argument msg ->
            assert (Base.String.is_substring msg ~substring:"2:1 and 3:3")
        | _ -> assert false);
        List.iter (fun s -> match edit s with
          | exception Invalid_argument _ -> () | _ -> assert false) [""; "aaa"; "aa-aa"];
        edit "baac";;"#}),
    )
    .await?;
    ensure!(text.contains("\"bxc\""), "{text}");
    let text = eval(
        &mut ws,
        "ambiguous",
        r#"let x = 99
           let helper text = replace_once text ~pattern:"aa" ~with_:"x"
           let () = ignore (helper "πaaa\naa");;"#,
    )
    .await?;
    ensure!(
        text.contains("multiple matches")
            && text.contains("aa")
            && text.contains("1:3 and 1:4")
            && text.contains("New bindings were not saved")
            && text.contains("side effects may persist")
            && text.contains(r#"file "cell", line 3"#)
            && !text.contains("unknown location"),
        "{text}"
    );
    let text = eval(&mut ws, "unbound", "helper;;").await?;
    ensure!(text.contains("Unbound value"), "{text}");
    let text = eval(
        &mut ws,
        "missing",
        r#"let pattern = "needle\n" ^ String.make 5000 'Z' ^ "hidden-tail" in
           replace_once "haystack" ~pattern ~with_:"something";;"#,
    )
    .await?;
    ensure!(
        text.contains("no match")
            && text.contains("needle")
            && text.contains("...")
            && !text.contains("hidden-tail")
            && !text.contains("haystack")
            && text.len() < 1024,
        "{text}"
    );
    let text = eval(
        &mut ws,
        "discovery",
        r#"ignore (run "rg" ["--no-require-git"; "-n"; "(?i)^retry|^Backoff"; "sample"]); read_many ["missing"; "sample/c"];;"#,
    )
    .await?;
    ensure!(
        text.contains("b:2:Retry one")
            && text.contains("b:3:Backoff two")
            && !text.contains("c:1:Retry ignored")
            && !text.contains("Retry hidden")
            && !text.contains("Retry binary")
            && text.contains("--- missing ---")
            && text.contains("--- sample/c ---\nRetry ignored\n"),
        "{text}"
    );
    let text = eval(&mut ws, "regex", r#"run "rg" ["("; "sample"];;"#).await?;
    ensure!(text.contains("regex parse error"), "{text}");
    let text = submit(
        &mut ws,
        "invalid-inspect",
        json!({"action":"inspect", "description":"No edits", "editing":["proof"], "code":"();;"}),
    )
    .await?;
    ensure!(text.contains("Use eval for edits"), "{text}");
    let text = submit(&mut ws,"edit",json!({"action":"eval","description":"Shadow x", "code":r#"let x = write "proof" "persist"; 100;;"#, "editing":["proof"]})).await?;
    ensure!(text.contains("100"), "{text}");
    let text = submit(
        &mut ws,
        "pop",
        json!({"action":"pop","description":"Restore binding"}),
    )
    .await?;
    ensure!(text.contains("Removed Shadow x"), "{text}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("proof"))?,
        "persist"
    );
    let text = eval(&mut ws, "multiple", r#"write "unexpected" "bad";; x;;"#).await?;
    ensure!(
        text.contains("one phrase") && !dir.path().join("unexpected").exists(),
        "{text}"
    );
    let text = eval(&mut ws, "bad", "x + true;;").await?;
    ensure!(text.contains("Error:"), "{text}");
    let text = eval(&mut ws, "double", "2 * x;;").await?;
    ensure!(text.contains("int = 42"), "{text}");
    let text = eval(
        &mut ws,
        "bind",
        "let open Base.Option.Let_syntax in let%bind v = Some x in Some (v * 2);;",
    )
    .await?;
    ensure!(text.contains("Some 42"), "{text}");
    let text = eval(
        &mut ws,
        "sexp",
        "type sample = { a : string } [@@deriving sexp];;",
    )
    .await?;
    ensure!(text.contains("sexp_of_sample"), "{text}");
    let text = eval(
        &mut ws,
        "store",
        r#"module Data = struct
            let raw = String.make 65536 'x' ^ "marker 42"
            let number = Re.Perl.compile_pat {|[0-9]+|}
        end;;"#,
    )
    .await?;
    ensure!(
        text.contains("module Data") && !text.contains("xxxxxxxx"),
        "{text}"
    );
    let text = eval(
        &mut ws,
        "extract",
        r#"let n = Re.Group.get (Re.exec Data.number Data.raw) 0 |> int_of_string in
            assert ([%equal: int option] (Some n) (Some 42));
            Sexp.to_string_hum [%sexp { answer = (n : int) }];;"#,
    )
    .await?;
    ensure!(text.contains("(answer 42)"), "{text}");
    let text = eval(
        &mut ws,
        "derive",
        "type point = { x : int } [@@deriving compare, equal];;",
    )
    .await?;
    ensure!(
        text.contains("compare_point") && text.contains("equal_point"),
        "{text}"
    );
    let text = eval(
        &mut ws,
        "message",
        r#"let order = compare_point {x=1} {x=2} in
            Sexp.to_string_hum [%message "result" (order : int)];;"#,
    )
    .await?;
    ensure!(text.contains("(result (order -1))"), "{text}");
    let text = eval(&mut ws, "git", r#"capture (cmd "git" ["--version"]);;"#).await?;
    ensure!(text.contains("git version"), "{text}");
    let text = eval(
        &mut ws,
        "pipeline",
        r#"capture (cmd "git" ["--version"] |- cmd "sort" []);;"#,
    )
    .await?;
    ensure!(text.contains("git version"), "{text}");
    let text = eval(
        &mut ws,
        "parallel",
        r#"let git = ["git"; "--version"] in
            let missing = ["freehands-no-such-command"] in
            let results = parallel_capture (git :: missing :: ["git"; "--invalid"] :: List.init 6 (fun _ -> git)) in
            (match results with
             | (0, a) :: (127, _) :: (code, err) :: rest ->
               assert (a <> "" && code <> 0 && err <> "");
               assert (rest = List.init 6 (fun _ -> (0, a)))
             | _ -> assert false);
            assert (parallel_capture [] = []);
            parallel (missing :: git :: List.init 7 (fun _ -> missing));;"#,
    )
    .await?;
    ensure!(
        text.contains(
            "[1: exit 127]\nfreehands-no-such-command: command not found\n[2: exit 0]\ngit version"
        ) && text.contains("[9: exit 127]"),
        "{text}"
    );
    let text = eval(
        &mut ws,
        "save",
        r#"write library_path {|let answer = 42|};;"#,
    )
    .await?;
    ensure!(text.contains("unit = ()"), "{text}");
    let text = submit(&mut ws, "history", json!({"action":"stack"})).await?;
    ensure!(
        text.contains("#1 define") && !text.contains("Shadow x") && !text.contains("bad"),
        "{text}"
    );
    let text = submit(&mut ws,"timeout",json!({"action":"eval","code":"while true do () done;;","description":"Stop spinning","timeout_s":1})).await?;
    ensure!(text.contains("notebook reset"), "{text}");
    let text = eval(&mut ws, "reset", "x;;").await?;
    ensure!(text.contains("Unbound value"), "{text}");
    let text = eval(&mut ws, "load", "load_library ();;").await?;
    ensure!(text.contains("module Session"), "{text}");
    let text = eval(&mut ws, "json", "Json.to_string (`Int Session.answer);;").await?;
    ensure!(text.contains("42"), "{text}");
    send(&mut ws, done("finish", say("Finished notebook"))).await;
    term.until("Finished notebook").await;
    term.type_keys("/quit\r");
    Ok(())
}

#[tokio::test]
async fn notebook_api_schema_omits_transcript_and_rejects_bash_calls() -> Result<()> {
    let (root, listener, mut agent) = setup(Mode::Api).await;
    agent.settings.tool = "ocaml"
        .parse::<freehands::shell::ToolMode>()
        .expect("provider ID");
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let body = recv(&mut ws).await;
        let prompt = body["instructions"].as_str().context("instructions")?;
        assert!(
            prompt.contains("OCaml notebook")
                && prompt.contains("Prefer native OCaml")
                && prompt.contains("module Data = struct")
                && prompt.contains("large intermediate values in notebook modules")
                && !prompt.contains("transcript.json")
        );
        assert_eq!(body["tools"][0]["name"], "ocaml");
        assert!(body["tools"][0]["parameters"]["properties"]["editing"].is_null());
        send(&mut ws, done("rejected", tool())).await;
        let next = recv(&mut ws).await;
        assert_eq!(next["previous_response_id"], "rejected");
        assert!(
            next["input"]
                .to_string()
                .contains("Unknown tool: use ocaml")
        );
        send(&mut ws, done("finish", say("done"))).await;
        Ok::<_, anyhow::Error>(())
    });
    agent.turn("test", &Control::new().0).await?;
    server.await??;
    assert!(!root.path().join("marker").exists());
    Ok(())
}

fn resets(body: &Value) -> usize {
    body["input"]
        .as_array()
        .expect("input")
        .iter()
        .filter(|item| {
            item["role"] == "developer"
                && item["content"]
                    .to_string()
                    .contains("OCaml notebook was reset")
        })
        .count()
}

#[tokio::test]
async fn api_reset_survives_interruption_after_the_first_tool_request() -> Result<()> {
    let (root, listener, mut agent) = setup(Mode::Api).await;
    agent.settings.tool = "ocaml"
        .parse::<freehands::shell::ToolMode>()
        .expect("provider ID");
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        recv(&mut ws).await;
        send(&mut ws, done("clean", say("first"))).await;
        let mut ws = accept_async(listener.accept().await?.0).await?;
        assert_eq!(resets(&recv(&mut ws).await), 1);
        send(&mut ws, done("tool", tool())).await;
        assert_eq!(recv(&mut ws).await["previous_response_id"], "tool");
        drop(ws);
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let retry = recv(&mut ws).await;
        assert_eq!(retry["previous_response_id"], "clean");
        assert_eq!(resets(&retry), 1);
        send(&mut ws, done("retry", say("accepted"))).await;
        assert_eq!(resets(&recv(&mut ws).await), 0);
        send(&mut ws, done("next", say("done"))).await;
        Ok::<_, anyhow::Error>(())
    });
    agent.turn("start", &Control::new().0).await?;
    let settings = agent.settings.clone();
    let id = agent.session.meta.id.clone();
    drop(agent);
    let session = Session::open(
        &settings.home,
        root.path(),
        Mode::Api,
        "model".into(),
        "low".into(),
        Some(&id),
    )?;
    let mut resumed = Agent::new(settings, session, "test context".into());
    assert!(resumed.turn("resume", &Control::new().0).await.is_err());
    resumed.turn("retry", &Control::new().0).await?;
    resumed.turn("next", &Control::new().0).await?;
    server.await??;
    Ok(())
}

#[tokio::test]
async fn notebook_resume_notifies_once_in_self_and_api_but_not_bash() -> Result<()> {
    use freehands::shell::ToolMode;
    for (mode, tool) in [
        (
            Mode::Local,
            "ocaml".parse::<ToolMode>().expect("provider ID"),
        ),
        (Mode::Api, "ocaml".parse::<ToolMode>().expect("provider ID")),
        (
            Mode::Local,
            "bash".parse::<ToolMode>().expect("provider ID"),
        ),
    ] {
        let (root, listener, mut agent) = setup(mode).await;
        agent.settings.tool = tool;
        let server = tokio::spawn(async move {
            let mut ws = accept_async(listener.accept().await?.0).await?;
            assert_eq!(resets(&recv(&mut ws).await), 0);
            send(&mut ws, done("initial", say("first"))).await;
            let mut ws = accept_async(listener.accept().await?.0).await?;
            let body = recv(&mut ws).await;
            assert_eq!(
                resets(&body),
                usize::from(tool == "ocaml".parse::<ToolMode>().expect("provider ID"))
            );
            send(&mut ws, done("resume", say("second"))).await;
            let body = recv(&mut ws).await;
            assert_eq!(body["previous_response_id"], "resume");
            assert_eq!(resets(&body), 0);
            send(&mut ws, done("again", say("third"))).await;
            Ok::<_, anyhow::Error>(())
        });
        agent.turn("start", &Control::new().0).await?;
        let settings = agent.settings.clone();
        let id = agent.session.meta.id.clone();
        drop(agent);
        let session = Session::open(
            &settings.home,
            root.path(),
            mode,
            "model".into(),
            "low".into(),
            Some(&id),
        )?;
        let mut resumed = Agent::new(settings, session, "test context".into());
        resumed.turn("resume", &Control::new().0).await?;
        resumed.turn("again", &Control::new().0).await?;
        server.await??;
    }
    Ok(())
}

#[tokio::test]
async fn notebook_switch_corrects_environment_and_mcp_without_replaying_history() -> Result<()> {
    use freehands::{shell::ToolMode, workspace::Project};
    for mode in [Mode::Local, Mode::Api] {
        let bash = "bash".parse::<ToolMode>().expect("mode");
        let ocaml = "ocaml".parse::<ToolMode>().expect("mode");
        for (before, after) in [(bash, ocaml), (ocaml, bash)] {
            let (root, listener, mut agent) = setup(mode).await;
            let settings = &mut agent.settings;
            settings.tool = before;
            let project = Project::new(root.path(), &json!({"mcp_servers":{"docs":{}}}));
            std::fs::write(settings.home.join("AGENTS.md"), "saved guidance")?;
            agent.context = project
                .context_for(&settings.home, root.path(), before)?
                .block;
            let server = tokio::spawn(async move {
                let mut ws = accept_async(listener.accept().await?.0).await?;
                let first = recv(&mut ws).await;
                assert_eq!(first["tools"][0]["name"], json!(before));
                send(&mut ws, done("original", say("original answer"))).await;
                let mut ws = accept_async(listener.accept().await?.0).await?;
                let resumed = recv(&mut ws).await;
                send(&mut ws, done("switched", say("second"))).await;
                let next = recv(&mut ws).await;
                send(&mut ws, done("again", say("third"))).await;
                Ok::<_, anyhow::Error>((resumed, next))
            });
            agent.turn("first", &Control::new().0).await?;
            let id = agent.session.meta.id.clone();
            let mut settings = agent.settings.clone();
            drop(agent);
            settings.tool = after;
            std::fs::write(settings.home.join("AGENTS.md"), "new guidance")?;
            let session = Session::open(
                &settings.home,
                root.path(),
                mode,
                "model".into(),
                "low".into(),
                Some(&id),
            )?;
            let context = project
                .context_for(&settings.home, root.path(), after)?
                .block;
            let mut resumed = Agent::new(settings, session, context);
            resumed.turn("resume", &Control::new().0).await?;
            resumed.turn("again", &Control::new().0).await?;
            let (body, next) = server.await??;
            assert_eq!(body["tools"][0]["name"], json!(after));
            let input = body["input"].to_string();
            assert_eq!(input.matches("<environment>").count(), 1);
            assert_eq!(input.matches("<mcp_servers>").count(), 1);
            assert_eq!(input.contains("tool: OCaml notebook"), after == ocaml);
            assert!(input.contains("On PATH:"));
            assert_eq!(input.contains("tool: Bash (stateless)"), after == bash);
            assert_eq!(input.contains("Use Bash to invoke"), after == bash);
            assert_eq!(input.contains("Use OCaml to invoke"), after == ocaml);
            assert!(!input.contains("new guidance"));
            if mode == Mode::Local {
                assert!(input.contains("saved guidance") && input.contains("original answer"));
                assert!(body.get("previous_response_id").is_none());
            } else {
                assert_eq!(body["previous_response_id"], "original");
                assert!(!input.contains("saved guidance") && !input.contains("original answer"));
            }
            assert_eq!(next["previous_response_id"], "switched");
            assert!(!next["input"].to_string().contains("<environment>"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn starlark_ripgrep_fallback_in_foreground_and_managed_job() -> Result<()> {
    let (_dir, _home, mut child, mut ws) =
        start_exec("starlark", tempfile::tempdir()?, true, &[]).await?;
    let code = r#"write("sample file", "x\na b$\n")
args = ["-nF", "a b$", "sample file"]
status, out, err = run("rg", args)
print(status, out.strip())
job = spawn("rg", args)
status, out = wait(job)
print(status, out.strip())"#;
    let text = call_mode(
        &mut ws,
        "starlark",
        "search",
        json!({"action":"eval","code":code}),
    )
    .await?;
    ensure!(text.matches("0 2:a b$").count() == 2, "{text}");
    #[cfg(unix)]
    {
        let code = r#"print(run("/bin/bash", ["-c", "printf 'abc' | rg -n a"]))"#;
        let text = call_mode(
            &mut ws,
            "starlark",
            "shell",
            json!({"action":"eval","code":code}),
        )
        .await?;
        ensure!(text.contains("1:abc"), "{text}");
    }
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn blood_alone_uses_bgrep_when_rg_is_missing() -> Result<()> {
    let (dir, _home, mut child, mut ws) =
        start_exec("blood", tempfile::tempdir()?, true, &[]).await?;
    std::fs::write(dir.path().join("a file"), "first\nπ needle\n")?;
    for (id, code, expected) in [
        ("version", r#"run("rg --version")"#, "bgrep "),
        (
            "argv",
            r#"let path = "a file"; let needle = "π needle"
               let hit = fh.run(["rg", "-nF", needle.clone(), path.clone()])
               hit.output"#,
            "2:π needle",
        ),
        ("status", "hit.code == 0", "true"),
        (
            "batch",
            r#"fh.parallel([["rg", "--version"], ["rg", "-q", "missing", path.clone()]])"#,
            "[2: exit 1]",
        ),
        (
            "results",
            r#"let hits = fh.parallel_capture([["rg", "-q", "missing", path.clone()],
                ["rg", "-nF", needle.clone(), path.clone()], ["rg", "--version"]])
               hits[0].code == 1 && hits[0].output == "" && hits[1].output == hit.output"#,
            "true",
        ),
        ("retained", "hits[2].output", "bgrep "),
        ("empty", "std.buf.len(fh.parallel_capture([])) == 0", "true"),
        ("invalid", "fh.run([])", "empty command"),
        (
            "literal",
            r##"run(r#"["rg","-nF","π needle","a file"]"#)"##,
            "2:π needle",
        ),
        (
            "miss",
            r##"capture(r#"["rg","-q","missing","a file"]"#)"##,
            r#"[1,""]"#,
        ),
        (
            "parallel",
            r##"parallel_capture(r#"[["rg","--version"]]"#)"##,
            "bgrep ",
        ),
        ("managed", r#"wait(spawn("rg --version"))"#, "bgrep "),
        (
            "managed_argv",
            r#"wait(spawn(fh.argv(["rg", "-nF", needle.clone(), path.clone()])))"#,
            "2:π needle",
        ),
        #[cfg(unix)]
        (
            "bash",
            r##"run(r#"["/bin/bash","-c","rg --version"]"#)"##,
            "bgrep ",
        ),
        #[cfg(unix)]
        (
            "host",
            r##"run(r#"["/bin/bash","-c","\"$FREEHANDS_EXE\" rg --version"]"#)"##,
            "ripgrep ",
        ),
    ] {
        let text = call_mode(&mut ws, "blood", id, json!({"action":"eval", "code":code})).await?;
        ensure!(text.contains(expected), "{id}: {text}");
    }
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

// The first import ingests the embedded library. Exercise it via the Code
// view rather than imposing the mock model server's per-message deadline.
#[tokio::test]
async fn blood_embedded_library_and_typed_bindings() -> Result<()> {
    let (_root, _listener, mut agent) = setup(Mode::Api).await;
    agent.settings.tool = "blood".parse().expect("Blood provider");
    let view = agent.notebook_view();
    for code in [
        ":import std.text.split",
        r#"let words = std.text.split("red blue", " ")"#,
        "words[1]",
    ] {
        assert_eq!(
            agent.user_cell(code, Default::default()).await?,
            0,
            "{code}"
        );
    }
    let state = view.shared_snapshot();
    assert!(state.cells[2].output.contains("blue"));
    assert!(
        state
            .bindings
            .iter()
            .any(|(_, name, ty)| name == "words" && ty == "std.Vec<str>")
    );
    Ok(())
}

#[tokio::test]
async fn blood_resident_vm_helpers_and_isolation() -> Result<()> {
    let (dir, _home, mut child, mut ws) = job_session("blood").await?;
    let path = dir.path().join("example.txt");
    std::fs::write(&path, "before")?;
    let edit = r#"fn edit(path: str, old: str, new: str) -> str {
        write(path, replace_once(read(path), old, new))
    }
    let file = "example.txt"
    edit(file, "before", "π")
    read(file)"#;
    call_mode(
        &mut ws,
        "blood",
        "edit",
        json!({"action":"eval", "code":edit, "editing":["example.txt"]}),
    )
    .await?;
    assert_eq!(std::fs::read_to_string(&path)?, "π");
    std::fs::write(&path, "after")?;
    std::fs::write(dir.path().join("a file"), "first\nπ second\nthird")?;
    std::fs::write(dir.path().join("chunk"), vec![b'x'; 2 * 1024 * 1024])?;
    let invalid = r#"let prefix = "π"
fh.run(["rg", "-n", "\bMap\b", "src"])"#;
    let diagnostic = call_mode(
        &mut ws,
        "blood",
        "invalid-regex-escape",
        json!({"action":"eval", "code":invalid}),
    )
    .await?;
    for expected in [
        r"`\b` is not an escape",
        r#"raw string `r"..."`"#,
        "cell:2:22",
        r#"2 | fh.run(["rg", "-n", "\bMap\b", "src"])"#,
        "|                      ^",
    ] {
        ensure!(diagnostic.contains(expected), "{diagnostic}");
    }
    for (i, (action, code, expected)) in [
        ("eval", r#"r"\bMap\b" == "\\bMap\\b""#, "true"),
        (
            "inspect",
            r#"read_lines("a file", 2, 1) == "π second\n""#,
            "true",
        ),
        ("eval", r#"read_lines("a file", 3, 5) == "third\n""#, "true"),
        ("eval", r#"read_lines(file, 1, 0).len == 0"#, "true"),
        ("eval", r#"read_lines(file, 0, 1)"#, "start >= 1"),
        (
            "eval",
            r#"let lost = 1; read_many(["chunk"]); read_many(["chunk"])"#,
            "Cell output exceeds 4 MiB",
        ),
        ("eval", "lost", "unbound_name"),
        (
            "eval",
            r#"let files = ["a file", file.clone()]; read_many(files); print("done")"#,
            "--- a file ---\nfirst\nπ second\nthird\n--- example.txt ---\nafter\ndone",
        ),
        (
            "eval",
            r#"read_many(["missing", file.clone()])"#,
            "--- example.txt ---\nafter",
        ),
        #[cfg(unix)]
        (
            "eval",
            r##"let literal = r#"a b'"$HOME\end"#
                let echoed = fh.run(["printf", r#"%s\0π:"#, literal.clone()])
                echoed.output == "$literal\x00π:""##,
            "true",
        ),
        (
            "eval",
            concat!(
                "let numbers = [10u64, 20u64, 30u64]\n",
                "fn double(x: u64) -> u64 { x * 2 }\n",
                "let answer = double(numbers[1]) + 2\n",
                "answer",
            ),
            "42",
        ),
        ("eval", "double(numbers[0]) + answer", "62"),
        ("eval", "read_lines(file, 1, 1)", "after"),
        ("eval", "read_lines(file, 0, 1)", "start >= 1"),
        (
            "eval",
            r#"read_many(["missing.txt","example.txt"])"#,
            "--- example.txt ---",
        ),
        (
            "eval",
            r#""$file: $answer (${answer > 0})""#,
            "example.txt: 42 (true)",
        ),
        (
            "eval",
            r###"r##"id = "#search-index""##"###,
            r##"id = "#search-index""##,
        ),
        (
            "eval",
            r##"parallel(r#"[["rg","\."]]"#)"##,
            "Expected JSON argv lists",
        ),
        ("eval", r##"run(r#"["oops]"#)"##, "Expected JSON argv"),
        ("eval", r#"shell("exit 17")"#, "exit 17"),
        ("eval", r#"capture("fh-missing-executable-009")"#, "127"),
        (
            "eval",
            r##"parallel(r#"[["git","--version"],["fh-missing-executable-009"]]"#)"##,
            "[2: exit 127]",
        ),
        #[cfg(unix)]
        (
            "eval",
            r##"capture(r#"["/bin/sh","-c","printf a; printf b >&2; printf c"]"#)"##,
            r#"[0,"abc"]"#,
        ),
        #[cfg(unix)]
        (
            "eval",
            r#"shell("head -c 4194305 /dev/zero >&2; printf finished > drained")"#,
            "4 MiB per stream",
        ),
        #[cfg(unix)]
        ("eval", r#"read("drained")"#, "finished"),
        #[cfg(unix)]
        (
            "eval",
            r##"shell(r#"v='a\b'
printf '%s' "$v" | cat"#)"##,
            r"a\b",
        ),
        #[cfg(windows)]
        (
            "eval",
            r##"shell(r#"$v='a\b'
Write-Output $v"#)"##,
            r"a\b",
        ),
        ("inspect", "answer", "unbound_name"),
        (
            "eval",
            "let transient = answer; answer = 0; transient / answer",
            "division_by_zero",
        ),
        ("eval", "transient", "unbound_name"),
        (
            "eval",
            r#"replace_once("aaa", "aa", "z")"#,
            "multiple matches (first two at 1:1 and 1:2, line:byte)",
        ),
        ("eval", r#"count_matches("aaaaa", "aa") + 100u64"#, "102"),
        (
            "eval",
            r#"count_matches("abc", "")"#,
            "count_matches: empty pattern",
        ),
        (
            "eval",
            r#"replace_once("x", "", "z")"#,
            "replace_once: empty pattern",
        ),
        (
            "eval",
            r#"replace_once("x", "y", "z")"#,
            "replace_once: no match",
        ),
        ("eval", r#"replace_once("x\x00y", "\x00", "π")"#, "xπy"),
        ("eval", r#"replace_once("πx\nπx", "x", "z")"#, "1:3 and 2:3"),
        ("eval", "answer + 1", "43"),
        ("eval", r#"read("example.txt")"#, "after"),
        (
            "eval",
            "fn subst(s: str) -> str { replace_once(s, \"old\", \"new\") }",
            "subst",
        ),
        ("eval", r##"subst(r#"$name = "old""#)"##, r#"$name = "new""#),
        ("eval", r#"run("git --version")"#, "git version"),
        (
            "eval",
            r##"parallel_capture(r#"[["git","--version"]]"#)"##,
            "git version",
        ),
        ("eval", r#"let job = spawn_for("git --version", "30")"#, "1"),
        ("eval", "wait(job)", "git version"),
        ("eval", r#"let other = spawn("git --version")"#, "2"),
        ("eval", "poll(other).len >= 4", "true"),
        ("eval", "cancel(other).len", "0"),
    ]
    .into_iter()
    .enumerate()
    {
        let output = call_mode(
            &mut ws,
            "blood",
            &format!("cell{i}"),
            json!({"action":action,"code":code}),
        )
        .await?;
        ensure!(output.contains(expected), "{code}: {output}");
    }
    assert_eq!(std::fs::read_to_string(path)?, "after");
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn starlark_checkpoints_inspect_and_managed_jobs() -> Result<()> {
    let (dir, _home, mut child, mut ws) = job_session("starlark").await?;
    let failed = call_mode(
        &mut ws,
        "starlark",
        "ambiguous",
        json!({"action":"eval", "code": r#"def helper(s):
    return replace_once(s, "aa", "secret-replacement")
print("at unknown location")
helper("πaaa\naa")"#}),
    )
    .await?;
    ensure!(
        failed.contains("multiple matches")
            && failed.contains("1:3 and 1:4")
            && failed.contains("cell.star:2")
            && failed.contains("cell.star:4")
            && failed.contains("New bindings were not saved")
            && failed.contains("side effects may persist")
            && failed.contains("at unknown location")
            && !failed.contains("secret-replacement"),
        "{failed}"
    );
    let code = r#"write("failed-cell", "persisted")
replace_once("haystack", "needle\n" + "π" * 5000 + "hidden-tail", "secret-replacement")"#;
    let missing = call_mode(
        &mut ws,
        "starlark",
        "missing",
        json!({"action":"eval", "code":code}),
    )
    .await?;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("failed-cell"))?,
        "persisted"
    );
    ensure!(
        missing.contains("no match")
            && missing.contains("needle\\n")
            && missing.contains("...")
            && !missing.contains("hidden-tail")
            && !missing.contains("haystack")
            && missing.len() < 1024,
        "{missing}"
    );
    for (i, (action, code, expected)) in [
        (
            "eval",
            "x = 21\ndef twice(v):\n    return 2 * v\nwrite('example', 'hello')\nprint(x)",
            "21",
        ),
        (
            "eval",
            "x = twice(x)\nprint(x, read('example'))",
            "42 hello",
        ),
        ("inspect", "print(x)", "not found"),
        ("eval", "x = 0\nfail('reject')", "reject"),
        ("eval", "helper('aa')", "not found"),
        (
            "eval",
            r#"replace_once("before\naa\r\n  aa", "aa", "x")"#,
            "2:1 and 3:3",
        ),
        ("eval", "replace_once('πππ', 'ππ', 'x')", "1:1 and 1:3"),
        ("eval", "replace_once('abc', '', 'x')", "empty pattern"),
        (
            "eval",
            "print(x, count_matches('aaa', 'aa'), replace_once('baac', 'aa', 'x'))",
            "42 1 bxc",
        ),
        ("stack", "", "3 cells"),
        ("pop", "", "Removed"),
        ("pop", "", "Removed"),
        ("eval", "print(x)", "21"),
        ("eval", "print(run('git', ['--version']))", "git version"),
        (
            "eval",
            "j = spawn('git', ['--version'])\nprint('launched')",
            "launched",
        ),
        ("eval", "print(wait(j))", "git version"),
        (
            "eval",
            "if False:\n    unbound = 1\n_private = [x]\nprint('checkpoint')",
            "checkpoint",
        ),
        ("eval", "_private.append(0)", "Immutable"),
        ("eval", "print(_private)", "[21]"),
        (
            "eval",
            "cancel(spawn('git', ['--version']))\nprint('cancelled')",
            "cancelled",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let text = call_mode(
            &mut ws,
            "starlark",
            &format!("star{i}"),
            json!({"action":action,"code":code}),
        )
        .await?;
        ensure!(text.contains(expected), "{i} {code}: {text}");
        if action == "inspect" {
            ensure!(!text.contains("New bindings were not saved"), "{text}");
        }
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("example"))?,
        "hello"
    );
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn javascript_checkpoints_restore_bindings_without_replaying_effects() -> Result<()> {
    let (_dir, _home, mut child, mut ws) = job_session("javascript").await?;
    for (i, (action, code, expected)) in [
        ("eval", "const x = 21, items = []; const twice = n => n * 2; write('f', 'first'); twice(x)", "42"),
        ("eval", "const x = await Promise.resolve(7); items.push(x); write('f', 'second'); console.log(twice(x))", "14"),
        ("inspect", "typeof x", "undefined"),
        ("eval", "const bad = 1; throw Error('reject')", "New bindings were not saved"),
        ("stack", "", "2 cells"),
        ("pop", "", "Removed"),
        ("eval", "print(x, items, read('f'), typeof bad)", "21 [7] second undefined"),
        ("eval", "const { stdout } = run('git', ['--version']); stdout", "git version"),
        ("eval", "const π = 3; twice(π)", "6"),
        ("eval", "x=42", "constant variable"),
        ("eval", "let n=0; const inc = () => ++n; inc()", "1"),
        ("eval", "print(inc(),n)", "2 2"),
        ("pop", "", "Removed"),
        ("eval", "inc(); Promise.reject(Error('oops')); 0", "Unhandled rejection"),
        ("eval", "print(n,inc(),n)", "1 2 2"),
        ("eval", "Promise.reject(Error('handled')).catch(() => 'caught')", "caught"),
        ("eval", "print(read_lines('f',1,1).trim()); read_many(['f'])", "--- f ---"),
        ("eval", "parallel([['git','--version']])", "[1: exit 0]"),
        ("eval", "parallel_capture([['git','--version']])[0][1]", "git version"),
        ("eval", "const job = spawn('git',['--version']); typeof poll(job)", "boolean"),
        ("eval", "wait(job).output", "git version"),
        ("eval", "cancel(spawn('git',['--version'])); 'cancelled'", "cancelled"),
        ("eval", "print(count_matches('aaa','aa'), replace_once('abc','b','X'))", "1 aXc"),
        ("eval", "replace_once('πaaa','aa','hidden')", "1:3 and 1:4"),
        ("eval", "await new Promise(() => {})", "Unresolved promise"),
        ("eval", "typeof twice", "undefined"),
        ("eval", "'still running'", "still running"),
    ].into_iter().enumerate() {
        let text = call_mode(&mut ws, "javascript", &format!("js{i}"), json!({"action":action, "code":code})).await?;
        ensure!(text.contains(expected), "{i} {code}: {text}");
    }
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn javascript_ripgrep_fallback_and_pending_continuation_reset() -> Result<()> {
    let (dir, _home, mut child, mut ws) =
        start_exec("javascript", tempfile::tempdir()?, true, &[]).await?;
    let code = r#"write('sample file', 'x\na b$\n')
const args = ['-nF', 'a b$', 'sample file']
print(run('rg',args).stdout.trim())
print(wait(spawn('rg',args)).output.trim())"#;
    let text = call_mode(
        &mut ws,
        "javascript",
        "rg",
        json!({"action":"eval","code":code}),
    )
    .await?;
    ensure!(text.matches("2:a b$").count() == 2, "{text}");
    // The outer cell can settle even though a detached continuation is waiting.
    let code = "new Promise(r => globalThis.resume = r).then(() => write('late', 'bad')); 1";
    let text = call_mode(
        &mut ws,
        "javascript",
        "pending",
        json!({"action":"eval","code":code}),
    )
    .await?;
    ensure!(text.contains("notebook reset"), "{text}");
    let text = call_mode(
        &mut ws,
        "javascript",
        "fresh",
        json!({"action":"eval","code":"globalThis.resume?.(); typeof globalThis.resume"}),
    )
    .await?;
    ensure!(
        text.contains("undefined") && !dir.path().join("late").exists(),
        "{text}"
    );
    send(&mut ws, done("finish", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[tokio::test]
async fn auto_provider_overrides_are_ordered_and_process_local() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let config = home.path().join("config.json");
    let original = r#"{"tool":"ocaml","auto_providers":["ocaml"]}"#;
    std::fs::write(&config, original)?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    for (args, names) in [
        (vec![], vec!["bash", "sql"]),
        (
            vec!["--auto-providers", "starlark,bash"],
            vec!["starlark", "bash"],
        ),
        (vec!["--tool", "sql"], vec!["sql"]),
    ] {
        let mut child = tokio::process::Command::new(crate::host::executable())
            .args(["--auth", "api", "exec"])
            .args(args)
            .arg("show providers")
            .env("OPENAI_API_KEY", "test-key")
            .env(
                "OPENAI_BASE_URL",
                format!("http://{}/v1", server.local_addr()?),
            )
            .env("FREEHANDS_HOME", home.path())
            .env_remove("FREEHANDS_TOOL")
            .env("FREEHANDS_AUTO_PROVIDERS", "bash,sql")
            .current_dir(dir.path())
            .kill_on_drop(true)
            .spawn()?;
        let (stream, _) = server.accept().await?;
        let mut ws = accept_async(stream).await?;
        let first = recv(&mut ws).await;
        let tools = first["tools"].as_array().context("tools")?;
        assert_eq!(tools.iter().map(|t| &t["name"]).collect::<Vec<_>>(), names);
        send(&mut ws, done("end", say("done"))).await;
        ensure!(child.wait().await?.success());
        assert_eq!(std::fs::read_to_string(&config)?, original);
    }
    for (args, reason) in [
        (
            vec!["--tool", "sql", "--auto-providers", "bash"],
            "requires Auto",
        ),
        (
            vec!["--auto-providers", "sql,sql"],
            "Duplicate auto provider",
        ),
        (vec!["--auto-providers", "bash,"], "comma-separated"),
        (vec!["--auto-providers", "auto"], "not a provider"),
    ] {
        let output = tokio::process::Command::new(crate::host::executable())
            .arg("acp")
            .args(args)
            .env("FREEHANDS_HOME", home.path())
            .env_remove("FREEHANDS_TOOL")
            .current_dir(dir.path())
            .kill_on_drop(true)
            .output()
            .await?;
        assert!(
            !output.status.success() && String::from_utf8_lossy(&output.stderr).contains(reason),
            "{output:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn auto_cli_preserves_sql_across_other_calls_and_isolated_reset() -> Result<()> {
    let home = tempfile::tempdir()?;
    std::fs::write(
        home.path().join("config.json"),
        r#"{"auto_providers":["sql","ocaml","bash"]}"#,
    )?;
    let (_dir, _home, mut child, mut ws) = start_session("auto", home).await?;
    let result = call_mode(
        &mut ws,
        "sql",
        "table",
        json!({"action":"eval", "code":"CREATE TEMP TABLE t AS SELECT 77 AS n"}),
    )
    .await?;
    ensure!(result.contains("[new notebook 0]"), "{result}");
    let calls = json!([
        {"type":"function_call", "name":"bash", "call_id":"a", "arguments":json!({"action":"inspect","code":"echo mixed"}).to_string()},
        {"type":"function_call", "name":"ocaml", "call_id":"b", "arguments":json!({"action":"inspect","code":"20 + 22;;"}).to_string()},
    ]);
    send(&mut ws, done("mixed", calls)).await;
    let next = recv(&mut ws).await;
    assert_eq!(next["previous_response_id"], "mixed");
    for (i, expected) in ["mixed", "42"].iter().enumerate() {
        assert!(
            next["input"][i]["output"]
                .as_str()
                .is_some_and(|s| s.contains(expected)),
            "{next}"
        );
    }
    let result = call_mode(
        &mut ws,
        "ocaml",
        "timeout",
        json!({"action":"eval","code":"while true do () done;;","timeout_s":1}),
    )
    .await?;
    ensure!(result.contains("124"), "{result}");
    let result = call_mode(
        &mut ws,
        "sql",
        "read",
        json!({"action":"eval","code":"SELECT * FROM t"}),
    )
    .await?;
    ensure!(
        result.contains("77") && result.contains("[cell 0]"),
        "{result}"
    );
    send(&mut ws, done("end", say("done"))).await;
    ensure!(child.wait().await?.success());
    Ok(())
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn notebook_foreground_tree_retains_child_arguments_after_exit() -> Result<()> {
    let (root, _listener, mut agent) = setup(Mode::Api).await;
    agent.settings.tool = "javascript".parse().expect("JS provider");
    let hold = hold_job(root.path())?;
    let exe = serde_json::to_string(&std::env::current_exe()?)?;
    let short = if cfg!(windows) {
        "run('cmd.exe',['/C','echo','short-lived-marker'])"
    } else {
        "run('echo',['short-lived-marker'])"
    };
    let command = format!("run({exe}, ['--ignored', '--exact', 'notebook::held_job']); {short}");
    let expected = "notebook::held_job";
    let mut live = agent.watch_process();
    std::fs::write(root.path().join("report-pid"), [])?;
    let observe = async {
        // Arguments are best effort until the launcher reports at exit. The
        // child itself identifies its PID, even if sampled before exec.
        let path = root.path().join("held.pid");
        wait_for_file(&path).await?;
        let pid: u64 = std::fs::read_to_string(path)?.parse()?;
        live.wait_for(|sample| {
            sample.as_ref().is_some_and(|s| {
                s.ram.is_some() && s.members.iter().any(|m| m.running && m.pid == pid)
            })
        })
        .await?;
        Ok::<_, anyhow::Error>(())
    };
    let result = {
        let cell = agent.user_notebook(Some(&command), Default::default());
        tokio::pin!(cell);
        tokio::select! {
            observed = observe => observed?,
            early = &mut cell => anyhow::bail!("cell exited before sampling: {}", early?.output),
        }
        drop(hold);
        cell.await?
    };
    assert_eq!(result.exit, 0, "{}", result.output);
    assert!(
        live.borrow()
            .as_ref()
            .is_some_and(|s| s.finished && s.ram.is_some())
    );
    let report = result.processes;
    assert!(report.usage.0.is_some() && report.usage.1.is_some());
    assert_eq!(
        report
            .members
            .iter()
            .filter(|m| m
                .command
                .as_deref()
                .is_some_and(|c| c.contains("short-lived-marker")))
            .count(),
        1
    );
    let child = report
        .members
        .iter()
        .find(|p| p.command.as_deref().is_some_and(|s| s.contains(expected)))
        .context("foreground helper arguments")?;
    assert!(
        report
            .members
            .iter()
            .any(|p| Some(p.pid) == child.parent && p.image.contains("javascript"))
    );
    Ok(())
}

/// Solo exec uses the same one-ticket protocol as peer stress, but does not
/// create a roster. Verify the session.lock directly, including failed turns.
#[tokio::test]
async fn solo_sync_exec_binds_the_upgrade_to_the_session_and_waits_even_on_failure() -> Result<()> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    for case in ["answer", "refusal", "limit", "extra", "overflow"] {
        let dir = tempfile::tempdir()?;
        let home = tempfile::tempdir()?;
        let server = TcpListener::bind("127.0.0.1:0").await?;
        let mut child = tokio::process::Command::new(crate::host::executable())
            .args([
                "--base-url",
                &format!("http://{}/custom/v1///", server.local_addr()?),
                "--auth",
                "auto",
                "--tool",
                "bash",
                "exec",
                "--sync",
                "--json",
                "--max-turns",
                "1",
                "--compaction-threshold",
                "90000",
            ])
            .env("FREEHANDS_HOME", home.path())
            .env("OPENAI_BASE_URL", "http://127.0.0.1:1/unused")
            .env("OPENAI_API_KEY", "only-the-local-fixture")
            .current_dir(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        // Child::wait closes attached stdin, even in select. Keep the ticket pipe independent.
        let mut stdin = child.stdin.take().context("stdin")?;
        let mut lines = BufReader::new(child.stdout.take().context("stdout")?).lines();
        let ready = lines.next_line().await?.context("ready")?;
        assert_eq!(
            serde_json::from_str::<Value>(&ready)?,
            json!({"ready":true})
        );
        let input = if case == "extra" {
            "\"task\"\n\"unexpected\"\n"
        } else {
            "\"task\"\n"
        };
        stdin.write_all(input.as_bytes()).await?;
        let (stream, _) = tokio::select! {
            res = server.accept() => res?,
            status = child.wait() => anyhow::bail!("exit before upgrade: {:?}", status?),
        };
        let mut session = String::new();
        let mut ws = tokio_tungstenite::accept_hdr_async(stream, |req: &Request, res: Response| {
            assert_eq!(req.uri().path(), "/custom/v1/responses");
            assert_eq!(
                req.headers()["authorization"],
                "Bearer only-the-local-fixture"
            );
            session = req.headers()["session_id"]
                .to_str()
                .expect("ASCII session UUID")
                .to_owned();
            Ok(res)
        })
        .await?;
        let first = recv(&mut ws).await;
        assert_eq!(first["prompt_cache_key"], session);
        assert!(!first.to_string().contains("only-the-local-fixture"));
        let reply = match case {
            "limit" => {
                json!([{"type":"function_call","name":"bash","call_id":"call","arguments":r#"{"command":"echo ok"}"#}])
            }
            "refusal" => {
                json!([{"type":"message","role":"assistant","content":[{"type":"refusal","refusal":"declined"}]}])
            }
            _ => say("finished"),
        };
        if case == "overflow" {
            send(
                &mut ws,
                json!({"type":"response.created","response":{"id":"reply"}}),
            )
            .await;
            send(
                &mut ws,
                json!({"type":"response.failed","response":{"id":"reply",
                "error":{"message":"private-provider-text exceeds maximum context length"}}}),
            )
            .await;
        } else {
            send(&mut ws, done("reply", reply)).await;
        }
        let result: Value = serde_json::from_str(&lines.next_line().await?.context("result")?)?;
        if matches!(case, "limit" | "overflow") {
            assert_eq!(result, json!({"failed":true}));
        } else {
            assert_eq!(result["session_id"], session);
            assert_eq!(
                result["answer"],
                if case == "refusal" {
                    "declined"
                } else {
                    "finished"
                }
            );
        }
        let meta = freehands::session::resolve(home.path(), &session)?;
        assert!(meta.compaction.enabled);
        assert_eq!(
            meta.compaction.threshold_tokens.map(|v| v.get()),
            Some(90000)
        );
        let lock = std::fs::File::options().read(true).write(true).open(
            home.path()
                .join("sessions")
                .join(&session)
                .join("session.lock"),
        )?;
        if case != "extra" {
            assert!(matches!(
                lock.try_lock(),
                Err(std::fs::TryLockError::WouldBlock)
            ));
        }
        drop(stdin);
        let out = child.wait_with_output().await?;
        assert_eq!(
            out.status.success(),
            matches!(case, "answer" | "refusal"),
            "{case}: {out:?}"
        );
        if case == "extra" {
            assert!(String::from_utf8_lossy(&out.stderr).contains("Expected EOF"));
        } else if case == "overflow" {
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(stderr.contains("context_length_exceeded"), "{stderr}");
            assert!(!stderr.contains("private-provider-text"));
        }
        assert!(lines.next_line().await?.is_none());
        lock.try_lock()?;
    }
    Ok(())
}
