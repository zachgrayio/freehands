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
async fn live_steering_window_closes_on_submission_and_cancellation() {
    let (_dir, listener, mut agent) = setup(Mode::Local).await;
    let (c, _) = Control::new();
    assert!(!c.can_steer());
    let server = async {
        let mut ws = accept_async(listener.accept().await.expect("accept").0)
            .await
            .expect("upgrade");
        recv(&mut ws).await;
        assert!(!c.can_steer());
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r1"}}),
        )
        .await;
        while !c.can_steer() {
            tokio::task::yield_now().await;
        }
        c.enqueue("change".into());
        assert_eq!(recv(&mut ws).await["type"], "response.steer");
        assert!(!c.can_steer());
        send(&mut ws, json!({"type":"response.steer.accepted","steer":{"id":"s","previous_response_id":"r1"}})).await;
        send(&mut ws, done("r1", say("original"))).await;
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        while !c.can_steer() {
            tokio::task::yield_now().await;
        }
        c.cancel.cancel();
    };
    let (result, ()) = timeout(Duration::from_secs(6), async {
        tokio::join!(agent.turn("first", &c), server)
    })
    .await
    .expect("steering window");
    assert!(result.is_err());
    assert!(!c.can_steer());
    assert_eq!(c.queued(), ["change"]);
}

#[tokio::test]
async fn automatic_successor_commits_once_and_replays_in_order() {
    let (_dir, listener, mut a) = setup(Mode::Local).await;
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
        steer(&mut ws).await;
        send(&mut ws,json!({"type":"response.incomplete","response":{"id":"r1","output":[],"incomplete_details":{"reason":"steered"}}})).await;
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", say("finished"))).await;
        let next = recv(&mut ws).await;
        let history = self_history(&next);
        assert_eq!(history.len(), 6);
        assert!(
            history[4]["content"][0]["text"]
                .as_str()
                .expect("harness status text should be a string")
                .starts_with("[harness] turn 2 | context 8 / 272000 tokens")
        );
        assert_eq!(history[2]["content"][0]["text"], "change");
        assert!(history[3].get("id").is_none());
        send(&mut ws, done("r3", say("finished"))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c)
        .await
        .expect("first turn should succeed");
    a.turn("next", &c).await.expect("next turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(a.session.meta.calls, 3);
    assert!(c.queued().is_empty());
}
#[tokio::test]
async fn pending_steer_fills_only_requested_stubs_and_never_repeats_tool() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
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
        steer(&mut ws).await;
        send(&mut ws, done("r1", tool())).await;
        send(&mut ws,json!({"type":"response.steer.pending","sequence_number":3,"steer":{"id":"s1","previous_response_id":"r1"},"reason":"waiting_for_required_input","required_input":[{"type":"function_call_output","call_id":"c1","name":"bash"}]})).await;
        let b = recv(&mut ws).await;
        assert!(b["tools"][0]["parameters"]["properties"]["editing"].is_object());
        assert_eq!(b["previous_response_id"], "r1");
        assert_eq!(
            b["input"]
                .as_array()
                .expect("pending steer input should be an array")
                .len(),
            1
        );
        assert_eq!(b["input"][0]["call_id"], "c1");
        assert!(
            b["input"][0]["output"]
                .as_str()
                .expect("tool output should be a string")
                .contains("output")
        );
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", say("finished"))).await;
    });
    let (mut c, _) = Control::new();
    c.workspace = Some(tokio::sync::watch::channel(None).1);
    a.settings.advertise_editing = true;
    c.enqueue("change".into());
    a.turn("first", &c).await.expect("turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .expect("failed to read marker file")
            .trim(),
        "hello"
    );
}

#[tokio::test]
async fn rejection_restores_message_for_followup() {
    let (_dir, listener, mut a) = setup(Mode::Local).await;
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
        steer(&mut ws).await;
        send(&mut ws, done("r1", say("finished"))).await;
        send(&mut ws,json!({"type":"response.steer.failed","steer":{"id":"s1","previous_response_id":"r1"},"error":{"code":"successor_creation_failed"}})).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("first", &c).await.expect("turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(
        c.pop().expect("rejected steer message should be restored"),
        "change"
    );
}

#[tokio::test]
async fn mid_call_steer_survives_empty_successor_exactly_once() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.expect("failed to accept TCP connection").0)
            .await
            .expect("failed to complete websocket handshake");
        steer(&mut ws).await;
        send(&mut ws, done("r1", json!([]))).await;
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"r2"}}),
        )
        .await;
        send(&mut ws, done("r2", json!([]))).await;
        let req = recv(&mut ws).await;
        assert_eq!(
            self_history(&req)
                .iter()
                .filter(|item| item["role"] == "user" && item["content"][0]["text"] == "change")
                .count(),
            1
        );
        send(&mut ws, done("r3", say("answer"))).await;
    });
    let (c, _) = Control::new();
    c.enqueue("change".into());
    a.turn("ask", &c).await.expect("turn should succeed");
    server.await.expect("mock server task panicked");
    assert!(c.queued().is_empty());
}

#[tokio::test]
async fn interrupted_successor_restores_input_in_order_for_review() {
    for cancel in [false, true] {
        let (_dir, listener, mut a) = setup(Mode::Local).await;
        let (control, mut events) = Control::new();
        control.enqueue("change".into());
        let server = async {
            let mut ws = accept_async(
                listener
                    .accept()
                    .await
                    .expect("failed to accept TCP connection")
                    .0,
            )
            .await
            .expect("failed to complete websocket handshake");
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
            while !matches!(events.recv().await, Some(freehands::agent::Event::Text(_))) {}
            if cancel {
                control.cancel.cancel();
            } else {
                ws.close(None).await.expect("failed to close websocket");
            }
            control.enqueue("later".into());
        };
        let (result, _) = timeout(Duration::from_secs(5), async {
            tokio::join!(a.turn("first", &control), server)
        })
        .await
        .expect("interrupted successor test timed out");
        assert!(result.is_err());
        assert_eq!(control.queued(), ["change", "later"]);
    }
}

// Command-only arguments exercise the runtime fallback, not the advertised schema.
async fn edit_before_successor(ws: &mut Socket) {
    steer(ws).await;
    let command = r#"test "$FREEHANDS_SESSION" = "$ASSISTANT_SESSION" || exit 1
printf '%s' '[{"type":"message","role":"user","content":"unvalidated"}]' > "$FREEHANDS_SESSION/transcript.json"
echo once >> marker; echo edited"#;
    let mut call = tool();
    call[0]["arguments"] = json!(json!({"action":"eval","code": command}).to_string());
    send(ws, done("r1", call)).await;
    send(ws, json!({"type":"response.steer.pending","sequence_number":3,"steer":{"id":"s1","previous_response_id":"r1"},"reason":"waiting_for_required_input","required_input":[{"type":"function_call_output","call_id":"c1","name":"bash"}]})).await;
    let pending = recv(ws).await;
    assert_eq!(pending["previous_response_id"], "r1");
    assert_eq!(
        pending["input"]
            .as_array()
            .expect("pending input should be an array")
            .len(),
        1
    );
    assert!(
        pending["input"][0]["output"]
            .as_str()
            .expect("tool output should be a string")
            .contains("edited")
    );
    send(
        ws,
        json!({"type":"response.created","response":{"id":"r2"}}),
    )
    .await;
}

#[tokio::test]
async fn results_only_steer_does_not_validate_an_edit_or_repeat_bash() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    let (c, _) = Control::new();
    c.enqueue("change".into());
    let server = async {
        let mut ws = accept_async(
            listener
                .accept()
                .await
                .expect("failed to accept TCP connection")
                .0,
        )
        .await
        .expect("failed to complete websocket handshake");
        edit_before_successor(&mut ws).await;
        send(&mut ws, done("r2", say("finished"))).await;
        let full = recv(&mut ws).await;
        assert!(full.get("previous_response_id").is_none());
        let items = self_history(&full);
        assert_eq!(items[0]["content"], "unvalidated");
        assert_eq!(items[1]["call_id"], "c1");
        assert_eq!(items[2]["type"], "function_call_output");
        assert_eq!(items[2]["call_id"], "c1");
        assert_eq!(
            items
                .iter()
                .filter(|v| v["content"][0]["text"] == "change")
                .count(),
            1
        );
        assert_eq!(
            items.last().expect("input items should not be empty")["content"][0]["text"],
            "next"
        );
        send(&mut ws, json!({"type":"error","status":400,"error":{"code":"invalid_request_error","message":"unsupported message"}})).await;
        drop(ws);
        let mut ws = accept_async(
            listener
                .accept()
                .await
                .expect("failed to accept TCP connection")
                .0,
        )
        .await
        .expect("failed to complete websocket handshake");
        let retry = recv(&mut ws).await;
        let restored = self_history(&retry);
        assert_eq!(restored[1]["content"][0]["text"], "first");
        assert_eq!(&restored[2..restored.len() - 1], &items[1..]);
        send(&mut ws, done("r3", say("done"))).await;
    };
    let client = async {
        a.turn("first", &c)
            .await
            .expect("first turn should succeed");
        a.turn("next", &c).await.expect("next turn should succeed");
    };
    timeout(Duration::from_secs(10), async {
        tokio::join!(server, client)
    })
    .await
    .expect("results-only steer test timed out");
    assert!(c.queued().is_empty());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .expect("failed to read marker file")
            .trim(),
        "once"
    );
}

#[tokio::test]
async fn cancelled_steer_preserves_the_unsent_edit_and_recovery_on_resume() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    let (c, mut events) = Control::new();
    c.enqueue("change".into());
    let server = async {
        let mut ws = accept_async(
            listener
                .accept()
                .await
                .expect("failed to accept TCP connection")
                .0,
        )
        .await
        .expect("failed to complete websocket handshake");
        edit_before_successor(&mut ws).await;
        send(
            &mut ws,
            json!({"type":"response.output_text.delta","delta":"partial"}),
        )
        .await;
        while !matches!(events.recv().await, Some(freehands::agent::Event::Text(_))) {}
        c.cancel.cancel();
    };
    let (_, result) = timeout(Duration::from_secs(10), async {
        tokio::join!(server, a.turn("first", &c))
    })
    .await
    .expect("cancelled steer test timed out");
    assert!(result.is_err());
    assert_eq!(c.queued(), ["change"]);
    drop(a);
    let mut s = Session::open(
        &dir.path().join("home"),
        dir.path(),
        Mode::Local,
        "model".into(),
        "low".into(),
        Some(""),
    )
    .expect("failed to reopen session");
    assert_eq!(s.input()["input"][0]["content"], "unvalidated");
    assert!(s.rollback());
    let recovered = s.input();
    assert_eq!(recovered["input"][1]["content"][0]["text"], "first");
    assert_eq!(recovered["input"][2]["call_id"], "c1");
    assert!(
        recovered["input"][3]["output"]
            .as_str()
            .expect("recovered tool output should be a string")
            .contains("edited")
    );
    assert!(!recovered.to_string().contains("partial"));
}
