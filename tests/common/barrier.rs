// The command announces readiness by connecting. Only the test can let it
// finish, by dropping its end of the socket. No shared filesystem polling.
#[test]
#[ignore = "subprocess rendezvous for terminal commands"]
fn tool_barrier() -> anyhow::Result<()> {
    use std::io::Read;
    let Ok(addr) = std::env::var("FREEHANDS_TEST_BARRIER") else {
        return Ok(());
    };
    let mut socket = std::net::TcpStream::connect(addr)?;
    assert_eq!(socket.read(&mut [0])?, 0);
    Ok(())
}

pub(crate) async fn command(command: &str) -> anyhow::Result<(String, tokio::net::TcpListener)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let code = format!(
        r#"{command}
FREEHANDS_TEST_BARRIER={} "$FREEHANDS_TEST_PROBE" --ignored --exact barrier::tool_barrier >/dev/null"#,
        listener.local_addr()?
    );
    Ok((code, listener))
}
