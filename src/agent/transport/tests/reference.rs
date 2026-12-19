//! Reconstruct model-visible input from actual loopback frames. Compare that
//! state with the same turns sent in full, including images and local edits.
use super::continuation::{done, send, setup};
use super::*;
use crate::session::message;
use tokio_tungstenite::accept_async;

async fn exercise(incremental: bool) -> Result<Vec<Value>> {
    let (_tmp, listener, mut agent) = setup(incremental).await?;
    // Both traces must have the same clock, even on slow runners. Keep the
    // entire status line in the comparison, including its elapsed field.
    agent.session.meta.freeze_elapsed();
    let dir = agent.session.dir.clone();
    const TURNS: usize = 10;
    let server = async {
        let mut ws = accept_async(listener.accept().await?.0).await?;
        let mut history = Vec::new();
        let mut trace = Vec::new();
        for i in 0..TURNS {
            let frame = ws.next().await.expect("expected next websocket frame")?;
            let create: Value = serde_json::from_str(frame.to_text()?)?;
            let delta = create.get("previous_response_id").is_some();
            assert_eq!(delta, incremental && i % 5 != 0);
            let selected = create["input"]
                .as_array()
                .expect("request input should be an array");
            if delta {
                assert_eq!(create["previous_response_id"], format!("resp_{}", i - 1));
                history.extend_from_slice(selected);
            } else {
                history.clone_from(selected);
                // The two traces have different temp directories and session IDs.
                // Normalize only the embedded transcript filename on full requests.
                let path = dir.join("transcript.json");
                let prompt = &mut history[0]["content"][0]["text"];
                let text = prompt.as_str().expect("SELF prompt");
                assert!(text.contains(path.to_string_lossy().as_ref()));
                *prompt =
                    Value::String(text.replace(path.to_string_lossy().as_ref(), "<transcript>"));
            }
            trace.push(Value::Array(history.clone()));
            let mut event = done(&format!("resp_{i}"));
            let output = event["response"]["output"]
                .as_array_mut()
                .expect("response output should be an array");
            output[0]["id"] = json!(format!("msg_{i}"));
            output.insert(
                0,
                json!({"type":"reasoning","id":"opaque","encrypted_content":format!("sealed_{i}")}),
            );
            for mut item in output.clone() {
                item.as_object_mut()
                    .expect("output item should be an object")
                    .shift_remove("id");
                history.push(item);
            }
            send(&mut ws, event).await;
        }
        Ok::<_, anyhow::Error>(trace)
    };
    let client = async {
        for i in 0..TURNS {
            if i > 0 && i % 5 == 0 {
                crate::atomic(
                    &dir.join("transcript.json"),
                    &[message("user", format!("replacement {i}"))],
                )?;
            }
            let images = if i % 3 == 0 {
                vec!["data:image/png;base64,AA==".into()]
            } else {
                vec![]
            };
            agent
                .turn_with_images(
                    format!("private α {i} {}", "\"\n".repeat(3 * i % 11)),
                    images,
                    &Control::new().0,
                )
                .await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let (trace, ()) = tokio::try_join!(server, client)?;
    Ok(trace)
}

#[tokio::test]
async fn opt_in_delta_chain_matches_default_full_requests() -> Result<()> {
    timeout(Duration::from_secs(15), async {
        let baseline = exercise(false).await?;
        assert_eq!(exercise(true).await?, baseline);
        Ok(())
    })
    .await?
}
