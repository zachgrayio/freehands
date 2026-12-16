use super::*;

async fn steer(ws: &mut Socket) {
    let body = recv(ws).await;
    assert_eq!(body["type"], "response.create");
    assert!(body.get("stream").is_none());
    assert_eq!(body["input"][0]["role"], "developer");
    send(
        ws,
        json!({"type":"response.created","response":{"id":"r1"}}),
    )
    .await;
    assert_eq!(
        recv(ws).await,
        json!({"type":"response.steer","previous_response_id":"r1","input":"change"})
    );
    send(
        ws,
        json!({"type":"response.steer.accepted","steer":{"id":"s1","previous_response_id":"r1"}}),
    )
    .await;
}
#[tokio::test]
async fn automatic_successor_commits_once_and_replays_in_order() {
    let (_dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws,json!({"type":"response.incomplete","response":{"id":"r1","output":[],"incomplete_details":{"reason":"steered"}}})).await;
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", say("finished"))).await;
        let next = recv(&mut ws).await;
        assert_eq!(next["input"].as_array().unwrap().len(), 5);
        assert_eq!(next["input"][2]["content"][0]["text"], "change");
        assert!(next["input"][3].get("id").is_none());
        send(&mut ws, done("r3", say("finished"))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    a.turn("next", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(a.session.meta.calls, 3);
    assert!(c.queued().is_empty());
}
#[tokio::test]
async fn pending_steer_fills_only_requested_stubs_and_never_repeats_tool() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws, done("r1", tool())).await;
        send(&mut ws,json!({"type":"response.steer.pending","sequence_number":3,"steer":{"id":"s1","previous_response_id":"r1"},"reason":"waiting_for_required_input","required_input":[{"type":"function_call_output","call_id":"c1","name":"bash"}]})).await;
        let b = recv(&mut ws).await;
        assert_eq!(b["previous_response_id"], "r1");
        assert_eq!(b["input"].as_array().unwrap().len(), 1);
        assert_eq!(b["input"][0]["call_id"], "c1");
        assert!(b["input"][0]["output"].as_str().unwrap().contains("output"));
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", say("finished"))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .unwrap()
            .trim(),
        "hello"
    );
}

#[tokio::test]
async fn rejection_restores_message_for_followup() {
    let (_dir, listener, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        steer(&mut ws).await;
        send(&mut ws, done("r1", say("finished"))).await;
        send(&mut ws,json!({"type":"response.steer.failed","steer":{"id":"s1","previous_response_id":"r1"},"error":{"code":"successor_creation_failed"}})).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.unwrap();
    server.await.unwrap();
    assert_eq!(c.pop().unwrap(), "change");
}

#[tokio::test]
async fn mid_call_steer_survives_empty_successor_exactly_once() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.unwrap().0).await.unwrap();
        steer(&mut ws).await;
        send(&mut ws, done("r1", json!([]))).await;
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", json!([]))).await;
        let req = recv(&mut ws).await;
        assert_eq!(req["input"].to_string().matches("change").count(), 1);
        send(&mut ws, done("r3", say("answer"))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("ask", &c).await.unwrap();
    server.await.unwrap();
    assert!(c.queued().is_empty());
}

#[tokio::test]
async fn interrupted_successor_restores_input_in_order_for_review() {
    for cancel in [false, true] {
        let (_dir, listener, mut a) = setup(Mode::Local).await;
        let (control, mut events) = Control::new();
        control.enqueue("change".into());
        let server = async {
            let mut ws = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            steer(&mut ws).await;
            send(&mut ws, json!({"type":"response.incomplete","response":{"id":"r1","output":[],"incomplete_details":{"reason":"steered"}}})).await;
            send(
                &mut ws,
                json!({"type":"response.created","response":{"id":"r2"}}),
            )
            .await;
            send(
                &mut ws,
                json!({"type":"response.output_text.delta","delta":"partial"}),
            )
            .await;
            while !matches!(events.recv().await, Some(freehand::agent::Event::Text(_))) {}
            if cancel {
                control.cancel.cancel();
            } else {
                ws.close(None).await.unwrap();
            }
            control.enqueue("later".into());
        };
        let (result, _) = timeout(Duration::from_secs(5), async {
            tokio::join!(a.turn("first", &control), server)
        })
        .await
        .unwrap();
        assert!(result.is_err());
        assert_eq!(control.queued(), ["change", "later"]);
    }
}
