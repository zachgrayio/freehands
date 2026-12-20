use super::*;

#[tokio::test]
async fn reactive_refresh_replays_same_input_once_without_counting_failed_call() -> Result<()> {
    for (code, body) in [
        (400, ""),
        (400, r#"{"error":{"message":"Access token expired"}}"#),
        (401, "unauthorized"),
    ] {
        let mut f = Fixture::new(vec![(code, body)]).await?;
        f.agent.turn("test", &Control::new().0).await?;
        let h = f.log.lock().expect("history lock poisoned");
        assert_eq!(h.bearers, ["Bearer access-0", "Bearer access-1"]);
        assert_eq!(h.inputs[0], h.inputs[1]);
        assert_eq!(f.agent.session.meta.calls, 1);
        let events = f.events()?;
        assert!(events.contains(if code == 400 {
            "400_bad_request"
        } else {
            "401_unauthorized"
        }));
        assert!(!events.contains("access-0") && !events.contains("refresh-0"));
    }
    Ok(())
}

#[tokio::test]
async fn mixed_400_and_401_share_a_single_retry_budget() -> Result<()> {
    let mut f = Fixture::new(vec![(400, ""), (401, "expired")]).await?;
    assert!(f.agent.turn("test", &Control::new().0).await.is_err());
    let h = f.log.lock().expect("history lock poisoned");
    assert_eq!(h.refreshes, ["refresh-0"]);
    assert_eq!(h.bearers.len(), 2);
    Ok(())
}

#[tokio::test]
async fn validation_and_token_limit_errors_do_not_rotate() -> Result<()> {
    for message in [
        "unsupported model",
        "too many tokens",
        "invalid max_output_tokens",
    ] {
        let mut f = Fixture::new(vec![(400, message)]).await?;
        let err = f
            .agent
            .turn("test", &Control::new().0)
            .await
            .expect_err("non-auth 400 error should fail without rotating");
        assert!(err.to_string().contains(message));
        assert!(
            f.log
                .lock()
                .expect("history lock poisoned")
                .refreshes
                .is_empty()
        );
    }
    Ok(())
}

#[tokio::test]
async fn explicit_auth_failure_preserves_transcript_edits() -> Result<()> {
    let mut f = Fixture::new(vec![(
        400,
        r#"{"error":{"message":"Access token expired"}}"#,
    )])
    .await?;
    let s = &mut f.agent.session;
    s.push(crate::session::message("user", "original"));
    s.save().await?;
    atomic(
        &s.dir.join("transcript.json"),
        &json!({"items":[crate::session::message("user","edited")]}),
    )?;
    f.agent.turn("continue", &Control::new().0).await?;
    let h = f.log.lock().expect("history lock poisoned");
    assert_eq!(h.bearers, ["Bearer access-0", "Bearer access-1"]);
    assert_eq!(h.inputs[0], h.inputs[1]);
    assert_eq!(h.inputs[1][1]["content"][0]["text"], "edited");
    Ok(())
}

#[tokio::test]
async fn empty_400_retries_auth_before_restoring_edited_transcript() -> Result<()> {
    let mut f = Fixture::new(vec![(400, ""), (400, "")]).await?;
    let s = &mut f.agent.session;
    s.push(crate::session::message("user", "original"));
    s.save().await?;
    atomic(
        &s.dir.join("transcript.json"),
        &json!({"items":[crate::session::message("user","edited")]}),
    )?;
    f.agent.turn("continue", &Control::new().0).await?;
    let h = f.log.lock().expect("history lock poisoned");
    assert_eq!(
        h.bearers,
        ["Bearer access-0", "Bearer access-1", "Bearer access-1"]
    );
    assert_eq!(h.inputs[0], h.inputs[1]);
    assert_eq!(h.inputs[0][0], h.inputs[2][0]);
    assert_eq!(h.inputs[0][0]["role"], "developer");
    assert_eq!(h.inputs[0][1]["content"][0]["text"], "edited");
    assert_eq!(h.inputs[2][1]["content"][0]["text"], "original");
    assert!(
        h.inputs[2]
            .as_array()
            .expect("replayed input should be an array")
            .iter()
            .any(|item| item["role"] == "user" && item["content"][0]["text"] == "continue")
    );
    assert_eq!(h.refreshes, ["refresh-0"]);
    Ok(())
}

#[tokio::test]
async fn model_picker_uses_the_same_rotation_policy() -> Result<()> {
    let f = Fixture::new(vec![]).await?;
    assert_eq!(f.agent.settings.models(Mode::Local).await?, ["test"]);
    assert_eq!(
        f.log.lock().expect("history lock poisoned").refreshes,
        ["refresh-0"]
    );
    Ok(())
}

#[tokio::test]
async fn compaction_on_gateway_overflow_does_not_rotate_or_drain_queue() -> Result<()> {
    let mut fixture = Fixture::new(vec![(
        400,
        r#"{"error":{"code":"context_length_exceeded","message":"input too large"}}"#,
    )])
    .await?;
    let s = &mut fixture.agent.session;
    s.meta.compaction.keep_recent_tokens = 1;
    s.begin("workspace");
    s.push(crate::session::message(
        "user",
        "previous request".repeat(300),
    ));
    let (c, _) = Control::new();
    c.enqueue("later".to_owned());
    fixture.agent.turn("latest", &c).await?;
    let history = fixture.log.lock().expect("history lock poisoned");
    assert!(history.refreshes.is_empty());
    assert_eq!(history.inputs.len(), 3);
    assert!(history.inputs[1].to_string().contains("previous request"));
    assert!(!history.inputs[1].to_string().contains("latest"));
    assert!(history.inputs[2].to_string().contains("latest"));
    assert_eq!(c.queued(), ["later"]);
    Ok(())
}
