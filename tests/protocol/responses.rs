use super::*;

#[tokio::test]
async fn tool_then_empty_reply_preserves_context_cache_usage_and_reasoning() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let first = recv(&mut ws).await;
        assert!(first.get("context_management").is_none());
        let spec = &first["tools"][0];
        assert_eq!(first["tools"].as_array().unwrap().len(), 1);
        assert_eq!(spec["name"], "bash");
        assert_eq!(
            spec["parameters"]["required"],
            json!(["command", "description"])
        );
        let parameters = &spec["parameters"];
        assert_eq!(parameters["additionalProperties"], false);
        assert_eq!(parameters["required"], json!(["command", "description"]));
        let timeout = &parameters["properties"]["timeout_s"];
        assert_eq!(timeout["type"], "integer");
        assert_eq!(timeout["minimum"].as_f64(), Some(1.0));
        assert_eq!(timeout["maximum"].as_f64(), Some(86400.0));
        assert!(
            first["instructions"]
                .as_str()
                .unwrap()
                .contains("transcript.json")
        );
        let mut output = tool();
        output.as_array_mut().unwrap().insert(
            0,
            json!({"type":"reasoning","id":"internal","encrypted_content":"opaque"}),
        );
        send(&mut ws, done("tool", output)).await;
        let second = recv(&mut ws).await;
        assert_eq!(first["prompt_cache_key"], second["prompt_cache_key"]);
        assert_eq!(
            second["input"][2],
            json!({"type":"reasoning","encrypted_content":"opaque"})
        );
        send(&mut ws, done("empty", say(" \n\t"))).await;
        let third = recv(&mut ws).await;
        assert_eq!(second, third);
        send(&mut ws, done("end", say("done"))).await;
    });
    a.turn("run", &Control::new().0).await.unwrap();
    server.await.unwrap();
    assert_eq!(a.session.meta.calls, 3);
    assert_eq!(a.session.meta.output, 15);
    assert_eq!(a.session.meta.cached, 12);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        "hello"
    );
    let journal = std::fs::read_to_string(a.session.dir.join("journal.jsonl")).unwrap();
    assert_eq!(journal.matches("assistant").count(), 1);
}

#[tokio::test]
async fn three_empty_replies_fail_without_advancing_stored_memory() {
    let (_dir, l, mut a) = setup(Mode::Api).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        let first = recv(&mut ws).await;
        for n in 0..3 {
            if n > 0 {
                assert_eq!(recv(&mut ws).await, first)
            }
            send(&mut ws, done(&format!("empty-{n}"), json!([]))).await;
        }
    });
    let err = a.turn("first", &Control::new().0).await.unwrap_err();
    server.await.unwrap();
    assert!(err.to_string().contains("3 consecutive"));
    assert_eq!(a.session.meta.calls, 3);
    assert!(a.session.input().get("previous_response_id").is_none());
}
#[tokio::test]
async fn invalid_tool_answers_and_resets_empty_budget_then_refusal_ends_turn() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        for n in 0..6 {
            let b = recv(&mut ws).await;
            if n == 3 {
                assert!(
                    b["input"][3]["output"]
                        .as_str()
                        .unwrap()
                        .contains("Invalid bash arguments")
                );
            }
            let output = match n {
                2 => json!([{"type":"function_call","name":"bash","arguments":"{","call_id":"c1"}]),
                5 => {
                    json!([{"type":"message","role":"assistant","content":[{"type":"refusal","refusal":"Declined."}]}])
                }
                _ => json!([]),
            };
            send(&mut ws, done(&n.to_string(), output)).await;
        }
    });
    a.turn("test", &Control::new().0).await.unwrap();
    server.await.unwrap();
    assert_eq!(a.session.meta.calls, 6);
    assert!(
        std::fs::read_to_string(a.session.dir.join("journal.jsonl"))
            .unwrap()
            .contains("Declined.")
    );
}

#[tokio::test]
async fn service_error_is_not_mistaken_for_completion() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        recv(&mut ws).await;
        send(&mut ws,json!({"type":"response.failed","response":{"error":{"message":"Usage limit reached"}}})).await;
    });
    let err = a.turn("ask", &Control::new().0).await.unwrap_err();
    server.await.unwrap();
    assert!(err.to_string().contains("Usage limit reached"));
    assert_eq!(a.session.meta.calls, 0);
}
#[tokio::test]
async fn rejected_transcript_edit_is_rolled_back_without_running_tool_again() {
    let (dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        recv(&mut ws).await;
        let mut call = tool();
        let args = json!({"command":r#"echo once >> marker; echo '[{"role":"user","content":"bad edit"},{"type":"function_call","call_id":"c1"}]' > "$ASSISTANT_SESSION/transcript.json""#,"description":"edit transcript"});
        call[0]["arguments"] = json!(args.to_string());
        send(&mut ws, done("r1", call)).await;
        let edited = recv(&mut ws).await;
        assert_eq!(edited["input"][0]["content"], "bad edit");
        send(
            &mut ws,
            json!({"type":"error","status":400,"error":{"message":"Invalid input"}}),
        )
        .await;
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        let fixed = recv(&mut ws).await;
        assert_eq!(fixed["input"][0]["role"], "developer");
        assert_eq!(fixed["input"][3]["call_id"], "c1");
        send(&mut ws, done("r2", say("ok"))).await;
    });
    timeout(Duration::from_secs(12), a.turn("check", &Control::new().0))
        .await
        .unwrap()
        .unwrap();
    server.await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        "once"
    );
}

#[tokio::test]
async fn wrong_response_never_runs_tools_or_advances_history() {
    for stale in ["previous", "unrelated"] {
        let (dir, listener, mut a) = setup(Mode::Local).await;
        let server = tokio::spawn(async move {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            recv(&mut ws).await;
            send(&mut ws, done("previous", say("ok"))).await;
            recv(&mut ws).await;
            if stale != "previous" {
                send(
                    &mut ws,
                    json!({"type":"response.created","response":{"id":"current"}}),
                )
                .await;
            }
            send(&mut ws, done(stale, tool())).await;
        });
        let (control, _) = Control::new();
        a.turn("first", &control).await.unwrap();
        assert!(a.turn("second", &control).await.is_err());
        server.await.unwrap();
        assert!(!dir.path().join("marker").exists());
        assert_eq!(a.session.meta.calls, 1);
    }
}
