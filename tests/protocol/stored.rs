use super::*;

#[tokio::test]
async fn stored_mode_sends_deltas_and_cancellation_restores_clean_id() {
    let (_dir, listener, mut a) = setup(Mode::Api).await;
    let (c, _) = Control::new();
    let stop = c.cancel.clone();
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        assert_eq!(recv(&mut ws).await["store"], true);
        send(&mut ws, done("clean", say("finished"))).await;
        let second = recv(&mut ws).await;
        assert_eq!(second["input"].as_array().unwrap().len(), 1);
        assert_eq!(second["previous_response_id"], "clean");
        let mut partial = done("partial", tool());
        partial["response"]["usage"]["input_tokens"] = json!(9000);
        send(&mut ws, partial).await;
        assert_eq!(recv(&mut ws).await["previous_response_id"], "partial");
        stop.cancel();
    });
    a.turn("first", &c).await.unwrap();
    assert!(a.turn("next", &c).await.is_err());
    server.await.unwrap();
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
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        let body = recv(&mut ws).await;
        assert_eq!(body["store"], true);
        send(
            &mut ws,
            json!({"type":"error","code":"context_length_exceeded"}),
        )
        .await;
    });
    let err = a.turn("latest", &Control::new().0).await.unwrap_err();
    assert!(err.to_string().contains("context_length_exceeded"));
    server.await.unwrap();
}

#[tokio::test]
async fn stored_compaction_keeps_only_server_chain_and_uses_fresh_measurements() {
    use freehand::agent::Event;
    let (_temp, l, mut a) = setup(Mode::Api).await;
    a.session.meta.model = "gpt-6.1-sol".into();
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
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
                    .unwrap()
                    .insert(0, json!({"type":"compaction","encrypted_content":"opaque"}));
            } else {
                assert_eq!(body["previous_response_id"], "large");
                assert_eq!(body["input"].as_array().unwrap().len(), 1);
                assert!(!body.to_string().contains("opaque"));
            }
            send(&mut ws, response).await;
        }
    });
    let (c, mut events) = Control::new();
    a.turn("a", &c).await.unwrap();
    a.turn("b", &c).await.unwrap();
    server.await.unwrap();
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
