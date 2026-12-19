//! Linux task-container companion for the host-only Harbor agent. The normal
//! Local runner handles timeouts, process groups, previews and notebook resets.
#[cfg(not(target_os = "linux"))]
fn main() {
    panic!("Harbor notebook requires a Linux task container");
}

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    use anyhow::{Context, ensure};
    use freehands::shell::{Cell, Local, Runner};
    use serde_json::{Value, json};
    use std::{
        env,
        io::{self, Read, Write},
        net::Shutdown,
        os::unix::{
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
        path::Path,
        process::Command,
    };
    use tokio_util::sync::CancellationToken;

    let exe = env::current_exe()?;
    let dir = exe.parent().context("Missing notebook directory")?;
    let socket = dir.join("notebook.sock");
    match env::args().nth(1).as_deref() {
        // Local starts the current executable in child mode. Only the adjacent
        // Freehands CLI embeds OCaml, so replace this child with the real CLI.
        Some("--internal-ocaml") => {
            return Err(Command::new(dir.join("freehands"))
                .arg("--internal-ocaml")
                .exec()
                .into());
        }
        Some("submit") => {
            let mut stream = UnixStream::connect(socket)?;
            io::copy(&mut io::stdin().lock(), &mut stream)?;
            stream.shutdown(Shutdown::Write)?;
            io::copy(&mut stream, &mut io::stdout().lock())?;
            return Ok(());
        }
        Some("serve") => (),
        _ => anyhow::bail!("Expected serve or submit"),
    }
    let cwd = env::current_dir()?;
    let session = dir.parent().context("Missing session directory")?;
    let server = UnixListener::bind(socket)?;
    let runner = Local::default();
    let cancel = CancellationToken::new();
    freehands::run(async {
        for conn in server.incoming() {
            let mut stream = conn?;
            let mut body = String::new();
            Read::by_ref(&mut stream)
                .take(4 << 20)
                .read_to_string(&mut body)?;
            if body.is_empty() {
                break;
            }
            let req: Value = serde_json::from_str(&body)?;
            let args = Cell::decode(&req["cell"].to_string())?;
            let file = req["output"].as_str().context("Missing output")?;
            ensure!(
                Path::new(file).file_name() == Some(file.as_ref()),
                "Invalid output"
            );
            let output = session.join("outputs").join(file);
            let (text, code) = runner
                .execute(&args, &cwd, session, &output, &cancel)
                .await?;
            let reply = json!({"text":text,"code":code,"reset":runner.take_notebook_reset()});
            stream.write_all(reply.to_string().as_bytes())?;
        }
        Ok(())
    })
}
