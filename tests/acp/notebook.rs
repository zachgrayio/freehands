use super::*;
use anyhow::{Context, Result, ensure};

#[tokio::test]
async fn notebook_config_selects_one_tool_and_records_real_editor_diffs() -> Result<()> {
    let root = tempfile::tempdir()?;
    let home = root.path().join("home");
    let cwd = root.path().join("workspace");
    std::fs::create_dir(&home)?;
    std::fs::create_dir(&cwd)?;
    std::fs::write(home.join("config.json"), r#"{"tool":"ocaml"}"#)?;
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let mut client = Peer::launch(root.path(), &home, &server, &["--self-continuation"]);
    client.init().await;
    let sid = client.new_session(&cwd, json!([])).await;
    client.ask(3, &sid).await;
    let mut ws = accept(&server).await;
    let first = request(&mut ws).await;
    assert_eq!(first["tools"][0]["name"], "ocaml");
    let code = r#"let answer = 42 in write "result.txt" [%string "answer %{answer#Base.Int}"];;"#;
    let args = json!({"action":"eval","code":code,"description":"Calculate answer","editing":["result.txt"]});
    send(&mut ws, json!({"type":"response.completed","response":{"id":"resp","output":[{"type":"function_call","name":"ocaml","call_id":"write","arguments":args.to_string()}]}})).await;
    let next = request(&mut ws).await;
    assert_eq!(next["previous_response_id"], "resp");
    assert_eq!(next["store"], false);
    assert_eq!(next["input"][0]["call_id"], "write");
    let reply = next["input"]
        .as_array()
        .context("input")?
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .context("output")?;
    ensure!(
        reply["output"]
            .as_str()
            .is_some_and(|s| s.contains("unit = ()")),
        "{reply}"
    );
    finish(&mut ws, "Done").await;
    assert!(client.reply(3).await.get("error").is_none());
    let edit = client
        .updates
        .iter()
        .find(|u| u["kind"] == "edit")
        .context("Missing ACP edit")?;
    assert_eq!(edit["content"][1]["newText"], "answer 42");
    assert_eq!(
        std::fs::read_to_string(cwd.join("result.txt"))?,
        "answer 42"
    );
    client.close().await;
    Ok(())
}
