use super::*;

fn full_bash_prompt(path: &std::path::Path) -> String {
    include_str!("../../src/agent/request/prompt.txt")
        .replace("{guidance}", include_str!("../../src/agent/request/guidance.txt"))
        .replace("{tool}", include_str!("../../code_modes/bash/prompt.txt").trim())
        .replace("{edit_hint}", " Prefer appending to rewriting earlier items when possible: changing an earlier item can invalidate later reasoning.")
        .replace("{image_instruction}", "append a new user-role message containing an input_image part and an image label (not instructions)")
        .replace("{transcript_path}", &path.to_string_lossy())
}

#[tokio::test]
async fn tool_then_empty_reply_preserves_context_cache_usage_and_reasoning() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    let expected_prompt = full_bash_prompt(&a.session.dir.join("transcript.json"));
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
        assert!(first.get("context_management").is_none());
        assert_eq!(first["reasoning"], json!({"effort":"low"}));
        assert!(first.get("text").is_none());
        let spec = &first["tools"][0];
        assert_eq!(
            first["tools"]
                .as_array()
                .expect("tools should be an array")
                .len(),
            1
        );
        assert_eq!(spec["name"], "bash");
        let parameters = &spec["parameters"];
        assert_eq!(parameters["additionalProperties"], false);
        assert_eq!(parameters["required"], json!(["action"]));
        assert_eq!(parameters["properties"]["description"]["type"], "string");
        assert!(parameters["properties"].get("editing").is_none());
        let timeout = &parameters["properties"]["timeout_s"];
        assert_eq!(timeout["type"], "integer");
        assert_eq!(timeout["minimum"].as_f64(), Some(1.0));
        assert_eq!(timeout["maximum"].as_f64(), Some(86400.0));
        assert_eq!(
            first["input"][0],
            freehands::session::message("developer", expected_prompt)
        );
        let mut output = tool();
        output
            .as_array_mut()
            .expect("tool output should be an array")
            .insert(
                0,
                json!({"type":"reasoning","id":"internal","encrypted_content":"opaque"}),
            );
        send(&mut ws, done("tool", output)).await;
        let second = recv(&mut ws).await;
        assert_eq!(first["prompt_cache_key"], second["prompt_cache_key"]);
        // SELF reports the previous measured input separately from the newly
        // appended tool output, including when no automatic policy is enabled.
        assert_eq!(second["previous_response_id"], "tool");
        send(&mut ws, done("empty", say(" \n\t"))).await;
        // The empty response does not provide a reusable parent. Retry in full.
        let third = recv(&mut ws).await;
        assert_eq!(first["input"][0], third["input"][0]);
        let history = self_history(&third);
        assert_eq!(second["input"], json!(&history[4..]));
        let output = history[4]["output"].as_str().expect("tool output");
        let meter = history[5]["content"][0]["text"]
            .as_str()
            .expect("usage meter");
        assert!(meter.contains("context 8 / 272000 tokens"));
        assert!(meter.contains("fallback window"));
        assert!(meter.contains(&format!(
            "new tool output ~{} tokens",
            output.chars().count().div_ceil(4)
        )));
        assert_eq!(
            history[2],
            json!({"type":"reasoning","encrypted_content":"opaque"})
        );
        send(&mut ws, done("end", say("done"))).await;
    });
    use freehands::agent::Event;
    let (control, mut events) = Control::new();
    a.turn("run", &control).await.expect("turn should succeed");
    let mut progress = Vec::new();
    while let Ok(event) = events.try_recv() {
        match event {
            Event::FirstResponse(_) => progress.push("connected"),
            Event::Response { bytes, .. } => {
                assert!(bytes > 0);
                progress.push("response");
            }
            Event::Tool { title, command, .. } => {
                assert_eq!(title, "write once");
                assert!(command.contains("echo hello"));
                progress.push("start");
            }
            Event::ToolResult {
                summary, output, ..
            } => {
                assert!(summary.contains("exit 0") && output.starts_with("output"));
                progress.push("result");
            }
            _ => (),
        }
    }
    assert_eq!(
        progress,
        [
            "connected",
            "response",
            "start",
            "result",
            "connected",
            "response",
            "connected",
            "response"
        ]
    );
    server.await.expect("mock server task panicked");
    assert_eq!(a.session.meta.calls, 3);
    assert_eq!(a.session.meta.output, 15);
    assert_eq!(a.session.meta.cached, 12);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .expect("failed to read marker file")
            .trim(),
        "hello"
    );
    let journal = std::fs::read_to_string(a.session.dir.join("journal.jsonl"))
        .expect("failed to read journal.jsonl");
    assert_eq!(journal.matches("assistant").count(), 1);
}

#[tokio::test]
async fn three_empty_replies_fail_without_advancing_stored_memory() {
    let (_dir, l, mut a) = setup(Mode::Api).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.expect("failed to accept TCP connection").0)
            .await
            .expect("failed to complete websocket handshake");
        let first = recv(&mut ws).await;
        for n in 0..3 {
            if n > 0 {
                assert_eq!(recv(&mut ws).await, first)
            }
            send(&mut ws, done(&format!("empty-{n}"), json!([]))).await;
        }
    });
    let err = a
        .turn("first", &Control::new().0)
        .await
        .expect_err("three consecutive empty replies should fail");
    server.await.expect("mock server task panicked");
    assert!(err.to_string().contains("3 consecutive"));
    assert_eq!(a.session.meta.calls, 3);
    assert!(a.session.input().get("previous_response_id").is_none());
}
#[tokio::test]
async fn invalid_tool_answers_and_resets_empty_budget_then_refusal_ends_turn() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.expect("failed to accept TCP connection").0)
            .await
            .expect("failed to complete websocket handshake");
        for n in 0..6 {
            let b = recv(&mut ws).await;
            if n == 3 {
                assert_eq!(b["previous_response_id"], "2");
                assert!(
                    b["input"][0]["output"]
                        .as_str()
                        .expect("tool output should be a string")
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
    a.turn("test", &Control::new().0)
        .await
        .expect("turn should succeed");
    server.await.expect("mock server task panicked");
    assert_eq!(a.session.meta.calls, 6);
    assert!(
        std::fs::read_to_string(a.session.dir.join("journal.jsonl"))
            .expect("failed to read journal.jsonl")
            .contains("Declined.")
    );
}

#[tokio::test]
async fn service_error_is_not_mistaken_for_completion() {
    let (_dir, l, mut a) = setup(Mode::Local).await;
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.expect("failed to accept TCP connection").0)
            .await
            .expect("failed to complete websocket handshake");
        recv(&mut ws).await;
        send(&mut ws,json!({"type":"response.failed","response":{"error":{"message":"Usage limit reached"}}})).await;
    });
    let err = a
        .turn("ask", &Control::new().0)
        .await
        .expect_err("response.failed should return an error");
    server.await.expect("mock server task panicked");
    assert!(err.to_string().contains("Usage limit reached"));
    assert_eq!(a.session.meta.calls, 0);
}
#[tokio::test]
async fn rejected_edit_retries_the_complete_input_without_repeating_bash() {
    for status in [400, 422] {
        let (dir, listener, mut agent) = setup(Mode::Local).await;
        agent.session.meta.model = "gpt-5-mini".into();
        if status == 422 {
            agent.context = "x".repeat(150_000);
        }
        let path = agent.session.dir.join("transcript.json");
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
            let prompt = full_bash_prompt(&path);
            assert_eq!(
                first["input"][0],
                freehands::session::message("developer", prompt)
            );
            let mut calls = tool();
            let args = json!({
                "action":"eval","code": r#"echo once >> marker
file="$ASSISTANT_SESSION/transcript.json"
if grep -q function_call "$file"; then exit 91; fi
echo '[{"role":"user","content":"bad edit"}]' > "$file"
echo completed"#,
                "description": "Replace the saved history"
            });
            calls[0]["arguments"] = json!(args.to_string());
            calls
                .as_array_mut()
                .expect("tool calls should be an array")
                .insert(
                    0,
                    json!({
                        "type":"reasoning", "encrypted_content":"opaque"
                    }),
                );
            send(&mut ws, done("r1", calls)).await;
            let edited = recv(&mut ws).await;
            assert_eq!(edited["input"][0], first["input"][0]);
            assert_eq!(self_history(&edited)[0]["content"], "bad edit");
            let saved: Value = serde_json::from_slice(
                &std::fs::read(path.with_file_name("last_good.json"))
                    .expect("failed to read last_good.json"),
            )
            .expect("last_good.json should be valid JSON");
            assert_eq!(saved["items"][4]["call_id"], "c1");
            assert_eq!(
                saved["items"]
                    .as_array()
                    .expect("saved items should be an array")
                    .last()
                    .expect("saved items should not be empty")["content"][0]["text"],
                "follow-up"
            );
            send(
                &mut ws,
                json!({"type":"error","status":status,"error":{"message":"Invalid input"}}),
            )
            .await;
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
            let items = self_history(&retry);
            assert_eq!(retry["input"][0], first["input"][0]);
            assert_eq!(&items[..2], self_history(&first));
            assert_eq!(items[2]["encrypted_content"], "opaque");
            assert_eq!(items[3]["type"], "function_call");
            assert_eq!(items[3]["call_id"], "c1");
            assert_eq!(items[4]["type"], "function_call_output");
            assert_eq!(items[4]["call_id"], "c1");
            assert!(
                items[4]["output"]
                    .as_str()
                    .expect("tool output should be a string")
                    .contains("completed")
            );
            assert!(
                items[5]["content"][0]["text"]
                    .as_str()
                    .expect("status text should be a string")
                    .contains("est. $")
            );
            // Only the edited prefix and the final recovery warning differ.
            assert_eq!(&items[2..items.len() - 1], &self_history(&edited)[1..]);
            assert_eq!(items[items.len() - 2]["content"][0]["text"], "follow-up");
            assert!(
                items.last().expect("retry items should not be empty")["content"][0]["text"]
                    .as_str()
                    .expect("recovery warning should be a string")
                    .contains(&format!("HTTP {status}"))
            );
            send(&mut ws, done("r2", say("ok"))).await;
        });
        let (control, _) = Control::new();
        control.enqueue("follow-up".into());
        timeout(Duration::from_secs(12), agent.turn("check", &control))
            .await
            .expect("turn timed out")
            .expect("turn should succeed after edit rollback");
        server.await.expect("mock server task panicked");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("marker"))
                .expect("failed to read marker file")
                .trim(),
            "once"
        );
    }
}

#[tokio::test]
async fn wrong_response_never_runs_tools_or_advances_history() {
    for stale in ["previous", "unrelated"] {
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
        a.turn("first", &control)
            .await
            .expect("first turn should succeed");
        assert!(a.turn("second", &control).await.is_err());
        server.await.expect("mock server task panicked");
        assert!(!dir.path().join("marker").exists());
        assert_eq!(a.session.meta.calls, 1);
    }
}

#[tokio::test]
async fn duplicate_or_missing_call_ids_reject_the_whole_batch_before_bash() {
    for id in [json!("c1"), json!(""), Value::Null] {
        let (tmp, listener, mut agent) = setup(Mode::Local).await;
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
            recv(&mut ws).await;
            let mut calls = tool();
            let mut invalid = tool()[0].take();
            invalid["call_id"] = id;
            calls
                .as_array_mut()
                .expect("tool calls should be an array")
                .push(invalid);
            send(&mut ws, done("untrusted", calls)).await;
        });
        let err = agent
            .turn("run", &Control::new().0)
            .await
            .expect_err("duplicate or missing call_id should fail");
        server.await.expect("mock server task panicked");
        assert!(matches!(
            err.to_string().as_str(),
            "Duplicate tool call" | "Missing call_id"
        ));
        assert!(!tmp.path().join("marker").exists());
        assert!(!agent.session.input().to_string().contains("function_call"));
    }
}

#[tokio::test]
async fn late_error_cannot_trigger_edit_rollback_and_resubmission() {
    let (_tmp, listener, mut agent) = setup(Mode::Local).await;
    agent
        .session
        .push(freehands::session::message("user", "original"));
    agent.session.save().await.expect("failed to save session");
    freehands::atomic(
        &agent.session.dir.join("transcript.json"),
        &[freehands::session::message("user", "edit")],
    )
    .expect("failed to write transcript edit");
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
        let body = recv(&mut ws).await;
        assert_eq!(self_history(&body)[0]["content"][0]["text"], "edit");
        send(
            &mut ws,
            json!({"type":"response.output_text.delta","delta":"started"}),
        )
        .await;
        send(
            &mut ws,
            json!({"type":"error","status":422,"error":{"message":"rejected"}}),
        )
        .await;
    };
    let client = async {
        assert!(agent.turn("ask", &Control::new().0).await.is_err());
        assert_eq!(
            agent.session.input()["input"][0]["content"][0]["text"],
            "edit"
        );
    };
    timeout(Duration::from_secs(6), async {
        tokio::join!(server, client)
    })
    .await
    .expect("late error test timed out");
}

#[tokio::test]
async fn headless_budget_stops_after_checkpointing_the_last_batch() {
    let (dir, listener, mut a) = setup(Mode::Local).await;
    assert_eq!(
        a.settings
            .max_turns
            .expect("default max_turns should be set")
            .get(),
        1000
    );
    a.settings.max_turns = std::num::NonZeroU64::new(1);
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
        recv(&mut ws).await;
        send(&mut ws, done("tool", tool())).await;
    };
    let c = Control::new().0;
    let (_, result) = tokio::join!(server, a.turn("start", &c));
    assert!(
        result
            .expect_err("turn exceeding max_turns should fail")
            .to_string()
            .contains("Reached the model step limit (1)")
    );
    assert_eq!(
        a.session.input()["input"][3]["type"],
        "function_call_output"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))
            .expect("failed to read marker file")
            .trim(),
        "hello"
    );
}

#[tokio::test]
async fn unavailable_after_tool_preserves_the_result_without_replaying_bash() -> anyhow::Result<()>
{
    let (dir, listener, mut agent) = setup(Mode::Local).await;
    let server = async {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let _ = recv(&mut ws).await;
        send(&mut ws, done("write", tool())).await;
        let followup = recv(&mut ws).await;
        assert!(followup["input"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["type"] == "function_call_output" && row["call_id"] == "c1")
        }));
        send(&mut ws, json!({"type":"error", "status":503, "error":{"message":"Service temporarily unavailable"}})).await;
        drop(ws);
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let retry = recv(&mut ws).await;
        assert!(retry.get("previous_response_id").is_none());
        assert_eq!(
            retry["input"]
                .as_array()
                .expect("full input")
                .iter()
                .filter(|row| row["type"] == "function_call_output" && row["call_id"] == "c1")
                .count(),
            1
        );
        send(&mut ws, done("recovered", say("done"))).await;
        Ok::<_, anyhow::Error>(())
    };
    let (control, mut events) = Control::new();
    timeout(Duration::from_secs(12), async {
        tokio::try_join!(server, agent.turn("write once", &control))
    })
    .await??;
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|e| matches!(e, freehands::agent::Event::Retry(_)))
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("marker"))?.trim(),
        "hello"
    );
    let saved: Value =
        serde_json::from_slice(&std::fs::read(agent.session.dir.join("transcript.json"))?)?;
    assert_eq!(
        saved["items"]
            .as_array()
            .expect("saved transcript must include items")
            .iter()
            .filter(|v| v["type"] == "function_call_output" && v["call_id"] == "c1")
            .count(),
        1
    );
    let log = std::fs::read_to_string(agent.session.dir.join("events.jsonl"))?;
    assert!(log.lines().any(|line| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|e| e["kind"] == "api_error" && e["data"]["status"] == 503)
    }));
    Ok(())
}

#[tokio::test]
async fn astra_uses_low_verbosity_and_all_turns_without_changing_effort() {
    let (_dir, listener, mut agent) = setup(Mode::Local).await;
    agent.session.meta.model = "gpt-6.3-astra".into();
    agent.session.meta.effort = "high".into();
    let server = tokio::spawn(async move {
        let mut ws = accept_async(listener.accept().await.expect("accept").0)
            .await
            .expect("websocket handshake");
        let mut command_only = tool();
        command_only[0]["arguments"] =
            json!(json!({"action":"eval","code":"echo hello"}).to_string());
        for (id, output) in [("tool", command_only), ("end", say("done"))] {
            let body = recv(&mut ws).await;
            assert_eq!(
                body["reasoning"],
                json!({"effort":"high","context":"all_turns"})
            );
            assert_eq!(body["text"], json!({"verbosity":"low"}));
            if id == "end" {
                let meter = body["input"]
                    .as_array()
                    .expect("input")
                    .last()
                    .expect("meter");
                let text = meter["content"][0]["text"].as_str().expect("meter text");
                assert!(text.contains("250000 / 250000 working tokens"));
                assert!(text.contains("est. $"));
                assert!(!text.contains("trim stale") && !text.contains("higher rates"));
            }
            assert_eq!(body["tools"][0]["name"], "bash");
            let mut response = done(id, output);
            if id == "tool" {
                response["response"]["usage"]["input_tokens"] = json!(250_000);
            }
            send(&mut ws, response).await;
        }
    });
    agent.turn("run", &Control::new().0).await.expect("turn");
    server.await.expect("server");
}
