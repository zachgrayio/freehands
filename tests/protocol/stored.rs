//! API memory only. No local transcript, estimates, summaries, or recovery requests.
use super::*;

#[tokio::test]
async fn stored_mode_sends_deltas_and_cancellation_restores_clean_id() {
    let (_dir, listener, mut a) = setup(Mode::Api).await;
    let (c, _) = Control::new();
    let stop = c.cancel.clone();
    let server = tokio::spawn(async move {
        let mut ws = accept_async(
            listener
                .accept()
                .await
                .expect("failed to accept TCP connection")
                .0,
        )
        .await
        .expect("failed to complete websocket handshake");
        assert_eq!(recv(&mut ws).await["store"], true);
        send(&mut ws, done("clean", say("finished"))).await;
        let second = recv(&mut ws).await;
        assert_eq!(
            second["input"]
                .as_array()
                .expect("second input should be an array")
                .len(),
            1
        );
        assert_eq!(second["previous_response_id"], "clean");
        let mut partial = done("partial", tool());
        partial["response"]["usage"]["input_tokens"] = json!(9000);
        send(&mut ws, partial).await;
        assert_eq!(recv(&mut ws).await["previous_response_id"], "partial");
        stop.cancel();
    });
    a.turn("first", &c)
        .await
        .expect("first turn should succeed");
    assert!(a.turn("next", &c).await.is_err());
    server.await.expect("mock server task panicked");
    assert_eq!(a.session.meta.context, 8);
    assert_eq!(a.session.input()["previous_response_id"], "clean");
    assert_eq!(a.session.input()["input"], json!([]));
}

#[tokio::test]
async fn compaction_never_replaces_remote_memory() {
    let (_temp, l, mut a) = setup(Mode::Api).await;
    a.settings.context_window = Some(10);
    a.session.meta.compaction.keep_recent_tokens = 1;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.expect("failed to accept TCP connection").0)
            .await
            .expect("failed to complete websocket handshake");
        let body = recv(&mut ws).await;
        assert_eq!(body["store"], true);
        send(
            &mut ws,
            json!({"type":"error","code":"context_length_exceeded"}),
        )
        .await;
    });
    let err = a
        .turn("latest", &Control::new().0)
        .await
        .expect_err("context length exceeded should fail in stored mode");
    assert!(err.to_string().contains("context_length_exceeded"));
    server.await.expect("mock server task panicked");
}

#[tokio::test]
async fn stored_compaction_keeps_only_server_chain_and_uses_fresh_measurements() {
    use freehands::agent::Event;
    let (_temp, l, mut a) = setup(Mode::Api).await;
    a.session.meta.model = "gpt-6.1-sol".into();
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.expect("failed to accept TCP connection").0)
            .await
            .expect("failed to complete websocket handshake");
        for (id, tokens) in [("large", 260000), ("smaller", 4300)] {
            let body = recv(&mut ws).await;
            assert_eq!(
                body["context_management"],
                json!([{"type":"compaction","compact_threshold":483616}])
            );
            let mut response = done(id, say("ok"));
            response["response"]["usage"]["input_tokens"] = json!(tokens);
            if id == "large" {
                response["response"]["output"]
                    .as_array_mut()
                    .expect("response output should be an array")
                    .insert(0, json!({"type":"compaction","encrypted_content":"opaque"}));
            } else {
                assert_eq!(body["previous_response_id"], "large");
                assert_eq!(
                    body["input"]
                        .as_array()
                        .expect("follow-up input should be an array")
                        .len(),
                    1
                );
                assert!(!body.to_string().contains("opaque"));
            }
            send(&mut ws, response).await;
        }
    });
    let (c, mut events) = Control::new();
    a.turn("a", &c).await.expect("first turn should succeed");
    a.turn("b", &c).await.expect("second turn should succeed");
    server.await.expect("mock server task panicked");
    let mut inputs = vec![];
    while let Ok(e) = events.try_recv() {
        if let Event::Usage { context, .. } = e {
            inputs.push(context)
        }
    }
    assert_eq!(inputs, [260000, 4300]);
    assert_eq!(a.session.meta.context, 4300);
    assert_eq!(a.session.meta.input, 264300);
    assert_eq!(a.session.meta.output, 10);
    assert!(!a.session.dir.join("transcript.json").exists());
}

#[tokio::test]
async fn api_compaction_only_response_continues_chain_without_local_estimates() {
    let (temp, listener, mut agent) = setup(Mode::Api).await;
    agent.session.meta.compaction.enabled = true;
    agent.session.meta.compaction.threshold_tokens = std::num::NonZeroU64::new(5000);
    agent.session.meta.compaction.keep_recent_tokens = 1;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(
            listener
                .accept()
                .await
                .expect("failed to accept TCP connection")
                .0,
        )
        .await
        .expect("failed to complete websocket handshake");
        let first = recv(&mut ws).await;
        assert_eq!(first["context_management"][0]["compact_threshold"], 5000);
        assert_eq!(first["store"], true);
        assert_eq!(first["tools"][0]["name"], "bash");
        let mut compacted = done(
            "chain",
            json!([{"type":"compaction","encrypted_content":"opaque"}]),
        );
        compacted["response"]["usage"] = json!({"input_tokens":7800,"output_tokens":42,"total_tokens":7842,"input_tokens_details":{"cached_tokens":7000}});
        send(&mut ws, compacted).await;
        let retry = recv(&mut ws).await;
        assert_eq!(retry["previous_response_id"], "chain");
        assert_eq!(
            retry["input"]
                .as_array()
                .expect("retry input should be an array")
                .len(),
            1
        );
        assert!(!retry.to_string().contains("opaque"));
        assert_eq!(retry["input"][0]["role"], "developer");
        let mut response = done("answer", say("ok"));
        response["response"]
            .as_object_mut()
            .expect("response payload should be a JSON object")
            .remove("usage");
        send(&mut ws, response).await;
    });
    agent
        .turn("input".repeat(12000), &Control::new().0)
        .await
        .expect("turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(agent.session.meta.context, 7800);
    let dir = agent.session.dir.clone();
    drop(agent);
    let resumed = Session::open(
        &temp.path().join("home"),
        temp.path(),
        Mode::Api,
        "".into(),
        "".into(),
        Some(""),
    )
    .expect("failed to reopen session");
    assert_eq!(resumed.meta.context, 7800);
    assert_eq!(resumed.input()["previous_response_id"], "answer");
    assert!(!dir.join("transcript.json").exists());
    assert!(
        !std::fs::read_to_string(dir.join("session.json"))
            .expect("failed to read session.json")
            .contains("compaction_usage")
    );
    assert!(
        !std::fs::read_to_string(dir.join("events.jsonl"))
            .expect("failed to read events.jsonl")
            .contains("compaction_start")
    );
}
