//! Exercise the real connection state machine, overriding only the network origin.
use super::*;
use crate::{
    agent::Agent,
    auth::BASE,
    session::{Mode, Session, message},
};
use tokio::{net::TcpStream, sync::oneshot};
use tokio_tungstenite::{WebSocketStream, accept_async};
type Peer = WebSocketStream<TcpStream>;
async fn frame(ws: &mut Peer) -> Value {
    let msg = ws
        .next()
        .await
        .expect("expected next websocket frame")
        .expect("websocket frame error");
    serde_json::from_str(msg.to_text().expect("websocket frame should be text"))
        .expect("websocket frame should be valid JSON")
}
async fn recv(ws: &mut Peer) -> Value {
    let body = frame(ws).await;
    assert_eq!(body["store"], false);
    assert_eq!(body["stream_id"], "main");
    assert!(body.get("instructions").is_none());
    if body.get("previous_response_id").is_none() {
        assert_eq!(body["input"][0]["role"], "developer");
        assert!(
            body["input"][0]["content"][0]["text"]
                .as_str()
                .is_some_and(|s| s.contains("Tool: bash."))
        );
    }
    body
}
pub(super) async fn send(ws: &mut Peer, event: Value) {
    ws.send(Message::text(event.to_string()))
        .await
        .expect("failed to send websocket event")
}
pub(super) fn done(id: &str) -> Value {
    json!({"type":"response.completed","response":{"id":id,"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]}})
}
fn miss() -> Value {
    json!({"type":"error","status":400,"stream_id":"main","error":{"code":"previous_response_not_found","param":"previous_response_id"}})
}

pub(super) async fn setup(
    incremental: bool,
) -> Result<(tempfile::TempDir, tokio::net::TcpListener, Agent)> {
    setup_mode(incremental, Mode::Local).await
}

async fn setup_mode(
    incremental: bool,
    mode: Mode,
) -> Result<(tempfile::TempDir, tokio::net::TcpListener, Agent)> {
    let dir = tempfile::tempdir()?;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut settings = Settings::new(
        dir.path().into(),
        BASE.into(),
        Auth::Api,
        Some("fake".into()),
    )?;
    settings.loopback(format!("http://{}", l.local_addr()?));
    if !incremental {
        settings.self_continuation = false;
    }
    let s = Session::open(dir.path(), dir.path(), mode, "m".into(), "low".into(), None)?;

    Ok((dir, l, Agent::new(settings, s, "context".into())))
}

#[tokio::test]
async fn chatgpt_delta_can_steer_and_requeues_a_failed_successor_once() -> Result<()> {
    let (dir, listener, mut agent) = setup(true).await?;
    agent.settings.auth = Auth::Chatgpt;
    agent.settings.tool = "ocaml"
        .parse::<crate::shell::ToolMode>()
        .expect("provider ID");
    crate::atomic(
        &dir.path().join("auth.json"),
        &json!({
            "client_id":"test", "access_token":"plan", "refresh_token":"refresh",
            "expires_at":crate::now() + 3600,
        }),
    )?;
    let server = async {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let first = frame(&mut ws).await;
        assert_eq!(first["type"], "response.create");
        assert_eq!(first["store"], false);
        assert!(first.get("stream_id").is_none());
        assert!(first.get("previous_response_id").is_none());
        send(&mut ws, done("parent")).await;
        let delta = frame(&mut ws).await;
        assert_eq!(delta["previous_response_id"], "parent");
        assert!(delta.get("stream_id").is_none());
        send(&mut ws, json!({"type":"response.created","response":{"id":"active","previous_response_id":"parent"}})).await;
        assert_eq!(
            frame(&mut ws).await,
            json!({"type":"response.steer","previous_response_id":"active","input":"change"})
        );
        let steer = json!({"id":"s", "previous_response_id":"active"});
        send(
            &mut ws,
            json!({"type":"response.steer.accepted","steer":steer}),
        )
        .await;
        send(&mut ws, done("active")).await;
        send(&mut ws, json!({"type":"response.steer.failed","steer":steer,"error":{"code":"successor_creation_failed"}})).await;
        let followup = frame(&mut ws).await;
        assert!(followup.get("previous_response_id").is_none());
        assert_eq!(
            followup["input"]
                .as_array()
                .context("history")?
                .iter()
                .filter(|item| item["content"][0]["text"] == "change")
                .count(),
            1
        );
        send(&mut ws, done("last")).await;
        // A live parent is available, but steering alone must not enable deltas.
        let full = frame(&mut ws).await;
        assert!(full.get("previous_response_id").is_none());
        assert!(full.get("stream_id").is_none());
        assert_eq!(full["input"][0]["role"], "developer");
        send(&mut ws, done("full")).await;
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        let (c, _) = Control::new();
        agent.turn("start", &c).await?;
        c.enqueue("change".into());
        agent.turn("next", &c).await?;
        assert_eq!(c.queued(), ["change"]);
        agent.turn(c.pop().context("restored steer")?, &c).await?;
        assert!(agent.settings.chatgpt_websocket);
        agent.settings.self_continuation = false;
        agent.turn("full history", &c).await
    };
    timeout(Duration::from_secs(10), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn self_continuation_respects_edits_and_only_replays_a_definitive_miss() -> Result<()> {
    replay_after_tool(None).await
}

#[tokio::test]
async fn service_restart_replays_history_without_rerunning_the_tool() -> Result<()> {
    replay_after_tool(Some(1012)).await
}

async fn restart(ws: &mut Peer, code: u16) -> Result<()> {
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;
    send(
        ws,
        json!({"type":"response.output_text.delta","delta":"discarded fragment"}),
    )
    .await;
    ws.close(Some(CloseFrame {
        code: code.into(),
        reason: "".into(),
    }))
    .await?;
    Ok(())
}

#[tokio::test]
async fn service_restart_does_not_replay_stored_history() -> Result<()> {
    let (_dir, listener, mut agent) = setup_mode(false, Mode::Api).await?;
    let (control, mut events) = Control::new();
    let server = async {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        assert_eq!(frame(&mut ws).await["store"], true);
        restart(&mut ws, 1012).await
    };
    let (server, result) = timeout(Duration::from_secs(5), async {
        tokio::join!(server, agent.turn("start", &control))
    })
    .await?;
    server?;
    assert!(result.is_err_and(|e| e.is::<WebSocketClosed>()));
    assert!(!std::iter::from_fn(|| events.try_recv().ok()).any(|e| matches!(e, Event::Retry(_))));
    Ok(())
}

#[tokio::test]
async fn service_restart_exhausts_the_connection_budget() -> Result<()> {
    let (_dir, listener, mut agent) = setup(false).await?;
    let (control, mut events) = Control::new();
    let server = async {
        for _ in 0..3 {
            let mut ws = accept_async(listener.accept().await?.0).await?;
            let body = recv(&mut ws).await;
            assert_eq!(body["input"][2], message("user", "start"));
            restart(&mut ws, 1013).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        let error = agent
            .turn("start", &control)
            .await
            .err()
            .context("expected disconnect")?;
        assert!(error.is::<WebSocketClosed>());
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(8), async {
        tokio::try_join!(server, client)
    })
    .await??;
    assert_eq!(
        std::iter::from_fn(|| events.try_recv().ok())
            .filter(|e| matches!(e, Event::Retry(_)))
            .count(),
        2
    );
    Ok(())
}

async fn replay_after_tool(close: Option<u16>) -> Result<()> {
    let (dir, l, mut a) = setup(true).await?;
    let path = a.session.dir.join("transcript.json");
    let (stop, wait) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut ws = accept_async(l.accept().await.expect("failed to accept tcp connection").0)
            .await
            .expect("failed to accept websocket handshake");
        let first = recv(&mut ws).await;
        assert!(first.get("previous_response_id").is_none());
        send(&mut ws,json!({"type":"response.completed","response":{"id":"one","output":[{"type":"function_call","name":"bash","call_id":"c","arguments":json!({"action":"eval","code":"echo once >> marker","description":"count"}).to_string()}]}})).await;
        let delta = recv(&mut ws).await;
        assert_eq!(delta["previous_response_id"], "one");
        assert_eq!(
            delta["input"]
                .as_array()
                .expect("delta input should be an array")
                .len(),
            2
        );
        assert_eq!(delta["input"][0]["call_id"], "c");
        if let Some(code) = close {
            restart(&mut ws, code).await.expect("service restart");
        } else {
            send(&mut ws, miss()).await;
        }
        let mut ws = accept_async(
            l.accept()
                .await
                .expect("failed to accept reconnect tcp connection")
                .0,
        )
        .await
        .expect("failed to accept reconnect websocket handshake");
        let retry = recv(&mut ws).await;
        assert!(retry.get("previous_response_id").is_none());
        assert_eq!(
            &retry["input"]
                .as_array()
                .expect("retry input should be an array")[4..],
            delta["input"]
                .as_array()
                .expect("delta input should be an array")
        );
        send(&mut ws, done("two")).await;
        let user = recv(&mut ws).await;
        assert_eq!(user["previous_response_id"], "two");
        assert_eq!(
            user["input"]
                .as_array()
                .expect("user input should be an array")
                .len(),
            2
        );
        assert!(
            user["input"][0]["content"][0]["text"]
                .as_str()
                .expect("harness note text should be a string")
                .starts_with("[harness] turn 2")
        );
        assert_eq!(user["input"][1], message("user", "next"));
        send(&mut ws, done("three")).await;
        let edit = recv(&mut ws).await;
        assert!(edit.get("previous_response_id").is_none());
        assert_eq!(edit["input"][0], first["input"][0]);
        assert_eq!(edit["input"][1], message("user", "edited"));
        send(&mut ws, done("four")).await;
        assert_eq!(recv(&mut ws).await["previous_response_id"], "four");
        send(
            &mut ws,
            json!({"type":"response.created","response":{"id":"five"}}),
        )
        .await;
        send(&mut ws, miss()).await;
        tokio::select! {_ = wait=>(), _ = l.accept()=>panic!("retried after progress")}
    });
    timeout(Duration::from_secs(10), async {
        let (c, mut events) = Control::new();
        a.turn("run", &c).await?;
        if close.is_some() {
            assert!(
                std::iter::from_fn(|| events.try_recv().ok())
                    .any(|e| matches!(e, Event::Retry(s) if s.contains("Reconnecting")))
            );
            assert!(!std::fs::read_to_string(&path)?.contains("discarded fragment"));
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("marker"))?.trim(),
            "once"
        );
        a.turn("next", &c).await?;
        crate::atomic(&path, &[message("user", "edited")])?;
        a.turn("new", &c).await?;
        assert!(a.turn("after progress", &c).await.is_err());
        let _ = stop.send(());
        server.await?;
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn transient_incremental_error_retries_with_full_input() -> Result<()> {
    let (_dir, l, mut agent) = setup(true).await?;
    let c = Control::new().0;
    let server = async {
        let mut ws = accept_async(l.accept().await?.0).await?;
        recv(&mut ws).await;
        send(&mut ws, done("parent")).await;
        assert_eq!(recv(&mut ws).await["previous_response_id"], "parent");
        send(
            &mut ws,
            json!({"type":"error","status":429,"error":{"message":"busy"}}),
        )
        .await;
        drop(ws);
        let mut ws = accept_async(l.accept().await?.0).await?;
        let replay = recv(&mut ws).await;
        assert!(replay.get("previous_response_id").is_none());
        assert_eq!(
            replay["input"].as_array().and_then(|a| a.last()),
            Some(&message("user", "second"))
        );
        send(&mut ws, done("fresh")).await;
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        agent.turn("first", &c).await?;
        agent.turn("second", &c).await
    };
    timeout(Duration::from_secs(10), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}
#[tokio::test]
async fn ambiguous_failures_do_not_resubmit_or_keep_the_parent() -> Result<()> {
    let mut wrong = done("wrong");
    wrong["response"]["previous_response_id"] = json!("foreign");
    let mut failed = done("failed");
    failed["response"]["status"] = json!("failed");
    let mut other_lane = miss();
    other_lane["stream_id"] = json!("other");
    let mut wrong_field = miss();
    wrong_field["error"]["param"] = json!("model");
    let mut wrong_code = miss();
    wrong_code["status"] = json!(500);
    let mut identified = miss();
    identified["response_id"] = json!("started");
    for events in [
        vec![], // close after submission
        vec![wrong],
        vec![failed],
        vec![other_lane],
        vec![wrong_field],
        vec![wrong_code],
        vec![json!({"type":"error","status":429,"error":{"code":"insufficient_quota"}})],
        vec![json!({"type":"error","status":503,"headers":{"Retry-After":"120"}})],
        vec![
            json!({"type":"response.output_text.delta","delta":"started"}),
            json!({"type":"error","status":503}),
        ],
        vec![identified],
        vec![done("parent")],
        vec![
            json!({"type":"response.created","response":{"id":"new","previous_response_id":"foreign"}}),
        ],
        vec![
            json!({"type":"response.output_text.delta","delta":"started"}),
            miss(),
        ],
        vec![
            json!({"type":"error","status":400,"error":{"message":"previous_response_not_found"}}),
        ],
    ] {
        let (_dir, l, mut agent) = setup(true).await?;
        let c = Control::new().0;
        let server = async {
            let mut ws = accept_async(l.accept().await?.0).await?;
            recv(&mut ws).await;
            send(&mut ws, done("parent")).await;
            assert_eq!(recv(&mut ws).await["previous_response_id"], "parent");
            for event in events {
                send(&mut ws, event).await;
            }
            drop(ws);
            let mut ws = accept_async(l.accept().await?.0).await?;
            let next = recv(&mut ws).await;
            assert!(next.get("previous_response_id").is_none());
            assert_eq!(
                next["input"]
                    .as_array()
                    .expect("next input should be an array")
                    .last(),
                Some(&message("user", "manual"))
            );
            send(&mut ws, done("fresh")).await;
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            agent.turn("first", &c).await?;
            assert!(agent.turn("second", &c).await.is_err());
            assert_eq!(agent.session.meta.calls, 1);
            agent.turn("manual", &c).await
        };
        timeout(Duration::from_secs(6), async {
            tokio::try_join!(server, client)
        })
        .await??;
    }
    Ok(())
}

#[tokio::test]
async fn continuation_requires_the_same_socket_settings_and_replayable_output() -> Result<()> {
    let (_dir, l, mut agent) = setup(true).await?;
    let c = Control::new().0;
    let server = async {
        let mut ws = accept_async(l.accept().await?.0).await?;
        for index in 0..10 {
            let parent = (index == 3).then_some("2");
            if index == 5 {
                // Lose the idle connection before a matching pong. No model
                // request may be sent until the fresh connection is ready.
                let ping = ws.next().await.context("expected idle check")??;
                ensure!(ping.is_ping());
                drop(ws);
                ws = accept_async(l.accept().await?.0).await?;
            } else if index == 6 {
                ws = accept_async(l.accept().await?.0).await?;
            }
            let request = recv(&mut ws).await;
            assert_eq!(
                request["previous_response_id"].as_str(),
                parent,
                "request {index}"
            );
            if parent.is_none() {
                assert_eq!(request["input"][2], message("user", "start"));
            }
            let mut event = done(&index.to_string());
            if index == 3 {
                event["response"]["output"]
                    .as_array_mut()
                    .expect("response output should be an array")
                    .push(json!({"type":"reasoning","summary":[]}));
            }
            send(&mut ws, event).await;
        }
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        agent.turn("start", &c).await?;
        agent.session.meta.effort = "medium".into();
        agent.turn("effort", &c).await?;
        agent.session.meta.model = "other".into();
        agent.turn("model", &c).await?;
        agent.turn("eligible", &c).await?;
        agent.turn("filtered reasoning", &c).await?;
        agent
            .transport
            .socket
            .as_mut()
            .expect("active websocket should be present")
            .1 -= PROBE_AFTER;
        agent.turn("expired", &c).await?;
        agent.settings.key = Some("other-test-key".into());
        agent.turn("rotated", &c).await?;
        agent.settings.self_continuation = false;
        agent.turn("off", &c).await?;
        agent.settings.self_continuation = true;
        agent.turn("on", &c).await?;
        agent.settings.base = "https://custom.example/v1".into();
        agent.turn("custom", &c).await
    };
    timeout(Duration::from_secs(10), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn cancelled_delta_requires_fresh_full_input() -> Result<()> {
    let (_dir, listener, mut agent) = setup(true).await?;
    let c = Control::new().0;
    let server = async {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        recv(&mut ws).await;
        send(&mut ws, done("parent")).await;
        assert_eq!(recv(&mut ws).await["previous_response_id"], "parent");
        c.cancel.cancel();
        let mut fresh = accept_async(listener.accept().await?.0).await?;
        let body = recv(&mut fresh).await;
        assert!(body.get("previous_response_id").is_none());
        let input = body["input"]
            .as_array()
            .expect("resume input should be an array");
        assert_eq!(input[2], message("user", "first"));
        assert_eq!(input[5], message("user", "interrupted"));
        assert_eq!(
            input.last().expect("resume input should be non-empty"),
            &message("user", "resume")
        );
        send(&mut fresh, done("fresh")).await;
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        agent.turn("first", &c).await?;
        assert!(agent.turn("interrupted", &c).await.is_err());
        agent.turn("resume", &Control::new().0).await
    };
    timeout(Duration::from_secs(6), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn live_idle_socket_keeps_its_parent_after_a_long_command() -> Result<()> {
    let (_dir, listener, mut agent) = setup(true).await?;
    let c = Control::new().0;
    let server = async {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        recv(&mut ws).await;
        send(&mut ws, done("parent")).await;
        let ping = ws.next().await.context("idle socket dropped")??;
        ensure!(ping.is_ping(), "expected a control frame before submission");
        ws.flush().await?; // tungstenite queues the matching pong automatically
        let body = recv(&mut ws).await;
        assert_eq!(body["previous_response_id"], "parent");
        let input = body["input"].as_array().context("expected delta")?;
        assert_eq!(input.len(), 2); // harness update, then the next user message
        assert_eq!(input[1], message("user", "next"));
        send(&mut ws, done("final")).await;
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        agent.turn("start", &c).await?;
        agent.transport.socket.as_mut().context("missing socket")?.1 -= Duration::from_secs(102);
        agent.turn("next", &c).await
    };
    timeout(Duration::from_secs(6), async {
        tokio::try_join!(server, client)
    })
    .await??;
    assert_eq!(agent.session.meta.calls, 2);
    Ok(())
}

#[tokio::test]
async fn heartbeat_loss_does_not_interrupt_tools_or_send_a_stale_parent() -> Result<()> {
    let (_dir, listener, mut agent) = setup(true).await?;
    let c = Control::new().0;
    let (finish, tool) = oneshot::channel();
    let server = async {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        recv(&mut ws).await;
        send(&mut ws, done("parent")).await;
        ensure!(ws.next().await.context("missing heartbeat")??.is_ping());
        // Even an unsolicited pong is not proof of life for this probe.
        for _ in 0..8 {
            ws.send(Message::Pong(vec![1].into())).await?;
        }
        // The client must drop the socket while the tool is still running.
        assert!(!matches!(ws.next().await, Some(Ok(_))));
        finish.send("finished").expect("tool still running");
        let mut fresh = accept_async(listener.accept().await?.0).await?;
        let body = recv(&mut fresh).await;
        assert!(body.get("previous_response_id").is_none());
        assert_eq!(body["input"][2], message("user", "start"));
        send(&mut fresh, done("next")).await;
        Ok::<_, anyhow::Error>(())
    };
    let client = async {
        agent.turn("start", &c).await?;
        agent.transport.socket.as_mut().context("missing socket")?.1 -= PROBE_AFTER;
        assert_eq!(agent.transport.during_tools(tool).await?, "finished");
        agent.turn("next", &c).await
    };
    timeout(Duration::from_secs(6), async {
        tokio::try_join!(server, client)
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn queued_close_discards_the_socket_before_selecting_a_delta() -> Result<()> {
    let (_dir, listener, mut agent) = setup(true).await?;
    let c = Control::new().0;
    timeout(Duration::from_secs(10), async {
        let serve = async {
            let mut ws = accept_async(listener.accept().await?.0).await?;
            recv(&mut ws).await;
            send(&mut ws, done("first")).await;
            Ok::<_, anyhow::Error>(ws)
        };
        let (mut ws, _) = tokio::try_join!(serve, agent.turn("start", &c))?;
        ws.close(None).await?;
        // Wait for the close to reach the client without consuming it or relying on sleeps.
        let (socket, _) = agent.transport.socket.as_ref().expect("pooled socket");
        let tokio_tungstenite::MaybeTlsStream::Plain(tcp) = socket.stream.get_ref() else {
            panic!("expected loopback TCP");
        };
        tcp.peek(&mut [0; 2]).await?;
        let resume = async {
            let mut fresh = accept_async(listener.accept().await?.0).await?;
            let body = recv(&mut fresh).await;
            assert!(body.get("previous_response_id").is_none());
            assert_eq!(body["input"][2], message("user", "start"));
            send(&mut fresh, done("next")).await;
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(resume, agent.turn("next", &c))?;
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn interrupted_upgrade_retries_before_the_only_submission() -> Result<()> {
    use tokio::io::AsyncReadExt;
    let (_dir, listener, mut agent) = setup(false).await?;
    let (control, mut events) = Control::new();
    let server = async {
        let (mut stream, _) = listener.accept().await?;
        stream.read_exact(&mut [0; 4]).await?;
        drop(stream);
        let mut ws = accept_async(listener.accept().await?.0).await?;
        recv(&mut ws).await;
        send(&mut ws, done("ok")).await;
        Ok::<_, anyhow::Error>(())
    };
    timeout(Duration::from_secs(8), async {
        tokio::try_join!(server, agent.turn("once", &control))
    })
    .await??;
    assert_eq!(
        std::iter::from_fn(|| events.try_recv().ok())
            .filter(|e| matches!(e, Event::Retry(_)))
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn claude_bridge_keeps_the_request_prefix_stable_across_tool_turns() -> Result<()> {
    let bridge = "http://127.0.0.1:8317/v1";
    for (model, base, rewritten, ttl) in [
        ("claude-opus-5-5", bridge, true, None),
        ("claude-opus-5-5", bridge, true, Some("5m")),
        ("claude-opus-5-5", bridge, true, Some("1h")),
        ("m", bridge, false, Some("1h")),
        ("claude-opus-5-5", BASE, false, Some("1h")),
    ] {
        for incremental in [false, true] {
            let (dir, listener, mut agent) = setup(incremental).await?;
            agent.settings.base = base.into();
            crate::atomic(
                &dir.path().join("config.json"),
                &json!({"model_overrides": {model: {"prompt_cache_ttl": ttl}}}),
            )?;
            let (home, effort) = (dir.path(), "low".into());
            agent.session = Session::open(home, home, Mode::Local, model.into(), effort, None)?;
            let role = if rewritten { "user" } else { "developer" };
            let server = async {
                let mut ws = accept_async(listener.accept().await?.0).await?;
                let first = recv(&mut ws).await;
                send(&mut ws, json!({"type":"response.completed","response":{"id":"one","output":[{"type":"function_call","name":"bash","call_id":"c","arguments":json!({"action":"eval","code":"true","description":"noop"}).to_string()}]}})).await;
                let second = recv(&mut ws).await;
                send(&mut ws, done("two")).await;
                Ok::<_, anyhow::Error>((first, second))
            };
            let (control, _events) = Control::new();
            let ((first, second), ()) = timeout(Duration::from_secs(10), async {
                tokio::try_join!(server, agent.turn("start", &control))
            })
            .await??;
            let input = second["input"].as_array().context("input")?;
            let meter = input.last().context("meter")?;
            assert!(meter.to_string().contains("[harness] turn 1"));
            assert_eq!(meter["role"], role);
            assert_eq!(second.get("previous_response_id").is_some(), incremental);
            if !incremental {
                // Markers move forward. They are not part of the cached content.
                let plain = |items: &[Value]| {
                    let mut items = items.to_vec();
                    for part in items.iter_mut().filter_map(|v| v["content"].get_mut(0)) {
                        part.as_object_mut().expect("part").remove("cache_control");
                    }
                    items
                };
                let before = first["input"].as_array().context("input")?;
                assert_eq!(plain(&input[..before.len()]), plain(before));
                let instructions =
                    |items: &[Value]| items.iter().filter(|v| v["role"] == "developer").count();
                assert_eq!(instructions(input) == instructions(before), rewritten);
            }
            let marks = |items: &[Value]| -> Vec<(usize, Value)> {
                let mark = |v: &Value| v["content"][0].get("cache_control").cloned();
                items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| Some((i, mark(v)?)))
                    .collect()
            };
            let marked = marks(input);
            if let Some(ttl) = ttl.filter(|_| rewritten) {
                let expected = json!({"type":"ephemeral","ttl":ttl});
                assert!(marked.iter().all(|(_, v)| *v == expected));
                assert_eq!(marked.last().context("mark")?.0, input.len() - 1);
                assert_eq!(marked.len(), if incremental { 1 } else { 2 });
            } else {
                assert!(marked.is_empty());
            }
            assert!(!serde_json::to_string(agent.session.items())?.contains("cache_control"));
            // The transcript keeps the original role.
            assert!(agent.session.items().iter().any(|v| {
                v["role"] == "developer" && v.to_string().contains("[harness] turn 1")
            }));
        }
    }
    Ok(())
}

#[tokio::test]
async fn expired_claude_cache_shortens_old_outputs_and_recovers_from_rejection() -> Result<()> {
    // The deadline comes from the lifetime that was sent, not the current one.
    for (expires, enabled, reject, ttl) in [
        (-100, true, false, Some("1h")),
        (-100, true, true, Some("1h")),
        (-100, false, false, Some("1h")),
        // The provider now chooses a lifetime that Freehands cannot know.
        (-100, true, false, None),
        (3000, true, false, Some("5m")),
    ] {
        let (dir, listener, mut agent) = setup(false).await?;
        agent.settings.base = "http://127.0.0.1:8317/v1".into();
        agent.settings.trim_expired_context = enabled;
        let model = "claude-opus-5-5";
        crate::atomic(
            &dir.path().join("config.json"),
            &json!({"model_overrides": {model: {"prompt_cache_ttl": ttl}}}),
        )?;
        let (home, effort) = (dir.path(), "low".into());
        agent.session = Session::open(home, home, Mode::Local, model.into(), effort, None)?;
        let old = "old output\n".repeat(20_000);
        agent.session.push(message("user", "earlier"));
        agent
            .session
            .push(json!({"type":"function_call","name":"bash","call_id":"c","arguments":"{}"}));
        agent
            .session
            .push(crate::session::tool_output("c", old.as_str()));
        agent
            .session
            .push(message("user", "recent ".repeat(20_000)));
        agent.session.save().await?;
        agent.session.meta.cache_expires = crate::now().checked_add_signed(expires);
        let server = async {
            let mut ws = accept_async(listener.accept().await?.0).await?;
            let first = recv(&mut ws).await;
            if !reject {
                send(&mut ws, done("one")).await;
                return Ok::<_, anyhow::Error>((first, None));
            }
            send(&mut ws, json!({"type":"error","status":400,"stream_id":"main","error":{"code":"invalid_request_error","message":"Invalid signature"}})).await;
            // A rejected request reconnects.
            let mut ws = accept_async(listener.accept().await?.0).await?;
            let second = recv(&mut ws).await;
            send(&mut ws, done("two")).await;
            Ok((first, Some(second)))
        };
        let (control, _events) = Control::new();
        let ((first, second), ()) = timeout(Duration::from_secs(10), async {
            tokio::try_join!(server, agent.turn("next", &control))
        })
        .await??;
        let output = |body: &Value| {
            let items = body["input"].as_array().expect("input");
            let item = items.iter().find(|v| v["type"] == "function_call_output");
            item.expect("output")["output"]
                .as_str()
                .expect("text")
                .to_owned()
        };
        let trimmed = enabled && expires < 0 && ttl.is_some();
        assert_eq!(output(&first) == old, !trimmed);
        if trimmed {
            let path = output(&first);
            let path = path
                .split_once("full output: ")
                .and_then(|(_, rest)| rest.split_once(" lines "))
                .context("pointer")?
                .0;
            assert!(std::fs::read_to_string(path)?.contains(&old));
        }
        if let Some(second) = second {
            assert_eq!(output(&second), old);
        }
        let left = agent.session.meta.cache_expires.map(|at| at - crate::now());
        match ttl.map(|ttl| if ttl == "1h" { 3600 } else { 300 }) {
            Some(n) => assert!(left.is_some_and(|left| left <= n && left + 60 > n)),
            None => assert!(left.is_none()),
        }
    }
    Ok(())
}
