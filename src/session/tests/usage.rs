use super::*;

#[tokio::test]
async fn local_usage_survives_restart_but_not_a_changed_prefix_or_request() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    s.meta.compaction.enabled = true;
    let context = LocalContext::new("model", "instructions", "", &json!(["bash"]));
    s.push(message("user", "input"));
    s.meta
        .account(&json!({"input_tokens":90000,"output_tokens":10000}));
    s.checkpoint_usage(context, Some(90000)).await?;
    s.accept("id", &[message("assistant", "done")], true);
    s.save().await?;
    drop(s);
    let mut s = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "".into(),
        "".into(),
        Some(""),
    )?;
    s.push(message("user", "next"));
    assert_eq!(s.meta.context, 90000);
    // 30 characters in the assistant message and 25 in the user message.
    assert_eq!(s.context_size(context).await?, 90014);
    for changed in [
        LocalContext::new("other", "instructions", "", &json!(["bash"])),
        LocalContext::new("model", "changed", "", &json!(["bash"])),
        LocalContext::new("model", "instructions", "changed", &json!(["bash"])),
        LocalContext::new("model", "instructions", "", &json!(["other"])),
    ] {
        assert!(s.context_size(changed).await? < 1000);
    }
    atomic(
        &s.dir.join("transcript.json"),
        &json!([message("user", "edited")]),
    )?;
    s.edits().await?;
    assert!(s.context_size(context).await? < 1000);
    Ok(())
}
#[tokio::test]
async fn missing_usage_does_not_move_the_measured_prefix() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    s.meta.compaction.enabled = true;
    let context = LocalContext::new("model", "", "", &json!([]));
    s.push(message("user", "hello"));
    s.meta.account(&json!({"input_tokens":70000}));
    s.checkpoint_usage(context, Some(70000)).await?;
    s.accept("one", &[message("assistant", "ok")], true);
    s.push(message("user", "next"));
    s.meta.account(&Value::Null);
    s.checkpoint_usage(context, None).await?;
    s.accept("two", &[message("assistant", "reply")], true);
    assert_eq!(s.meta.context, 70000);
    assert_eq!(
        s.context_size(context).await?,
        context.size(s.items(), None)
    );
    Ok(())
}
#[tokio::test]
async fn removing_compaction_from_live_config_resets_policy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("config.json");
    atomic(
        &path,
        &json!({"compaction":{"enabled":true,"reserve_tokens":123}}),
    )?;
    let mut s = local(dir.path());
    assert!(s.meta.compaction.enabled);
    s.save().await?;
    drop(s);
    atomic(&path, &json!({}))?;
    let resumed = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "".into(),
        "".into(),
        Some(""),
    )?;
    assert!(!resumed.meta.compaction.enabled);
    assert_eq!(
        resumed.meta.compaction.reserve_tokens,
        compaction::Policy::default().reserve_tokens
    );
    Ok(())
}

#[tokio::test]
async fn config_pinned_across_restart() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let path = dir.path().join("config.json");
    atomic(
        &path,
        &json!({"compaction":{"enabled":true,"reserve_tokens":123}}),
    )
    .expect("write config.json");
    let mut s = local(dir.path());
    s.save().await.expect("save session");
    drop(s);
    fs::remove_file(path).expect("remove config.json");
    let resumed = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "".into(),
        "".into(),
        Some(""),
    )
    .expect("reopen session");
    assert!(resumed.meta.compaction.enabled);
    assert_eq!(resumed.meta.compaction.reserve_tokens, 123);
}

#[tokio::test]
async fn meter_keeps_wall_time_and_totals_when_resumed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    let started = crate::now() - 1200;
    s.meta.started = started;
    s.meta.model = "gpt-6.2-sol".into();
    s.meta
        .account(&json!({"input_tokens": 272000, "output_tokens": 300}));
    assert!((s.meta.cost - 0.547).abs() < 1e-10);
    s.save().await?;
    drop(s);
    let mut s = Session::open(
        dir.path(),
        dir.path(),
        Mode::Local,
        "other".into(),
        "low".into(),
        Some(""),
    )?;
    assert_eq!(s.meta.started, started);
    s.meta.account(&json!({"input_tokens":272001,"input_tokens_details":{"cached_tokens":2000,"cache_write_tokens":1},"output_tokens":300}));
    assert!((s.meta.cost - (0.547 + 1.08 + 0.0004 + 0.000005 + 0.0045)).abs() < 1e-10);
    let line = s.meta.meter(s.meta.window());
    assert!(line.contains(
        "turn 2 | context 272001 / 1050000 tokens | total in 544001 (cached 2000) out 600"
    ));
    let minutes = line
        .rsplit_once(" | ")
        .expect("meter separator")
        .1
        .split_whitespace()
        .next()
        .expect("elapsed minutes token")
        .parse::<f64>()?;
    assert!(minutes >= 20.);
    Ok(())
}

#[test]
fn model_settings_use_exact_ids_and_validate_custom_rates() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let cfg = dir.path().join("config.json");
    atomic(
        &cfg,
        &json!({"context_window": 400000, "model_overrides": {
            "custom": {"context_window": 350000,"pricing_per_token": {"input":1e-6,"cached_input":0.5e-6,"output":2e-6}}
        }}),
    )?;
    let mut s = local(dir.path());
    s.meta.model = "custom".into();
    assert_eq!(s.meta.window(), 350000);
    let usage = json!({"input_tokens": 1000,"input_tokens_details":{"cached_tokens": 100},"output_tokens":25});
    s.meta.account(&usage);
    assert!((s.meta.cost - 0.001).abs() < 1e-10);
    s.meta.model = "custom-2".into();
    assert_eq!(s.meta.window(), 400000);
    s.meta.account(&usage);
    assert!(s.meta.cost_unknown);
    atomic(
        &cfg,
        &json!({"pricing_per_token":{"input":1e-6,"cached_input":-1,"output":0}}),
    )?;
    assert!(
        Session::open(
            dir.path(),
            dir.path(),
            Mode::Local,
            "m".into(),
            "low".into(),
            None
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn astra_63_shows_cost_feedback_and_prices_cache_writes_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    s.meta.model = "gpt-6.3-astra".into();
    assert_eq!(s.meta.known_window(), Some(1_050_000));
    assert_eq!(s.meta.compaction_budgets(s.meta.window()).0, Some(922_000));
    assert_eq!(s.meta.compaction_budgets(100_000).0, Some(83_616));
    for (input, expected) in [(272_000, 0.992), (272_001, 1.944016)] {
        let price = s
            .meta
            .account(&json!({
                "input_tokens": input,
                "input_tokens_details": {"cached_tokens": 172000, "cache_write_tokens": 21600},
                "output_tokens": 2000,
            }))
            .expect("Astra 6.3 has standard rates");
        assert!((price - expected).abs() < 1e-10);
    }
    assert!(s.meta.meter(s.meta.window()).contains("est. $2.9360"));
    Ok(())
}

#[test]
fn model_defaults_allow_provider_opt_out_and_reject_invalid_options() -> Result<()> {
    use async_openai::types::responses::{ReasoningContext, Verbosity};
    let dir = tempfile::tempdir()?;
    let mut s = local(dir.path());
    s.meta.model = "gpt-6.3-astra".into();
    assert_eq!(s.meta.verbosity(), Some(Verbosity::Low));
    assert_eq!(s.meta.reasoning_context(), Some(ReasoningContext::AllTurns));
    for id in [
        "gpt-6.2-astra",
        "gpt-6.2-sol",
        "gpt-6-astra",
        "gpt-5.6-luna",
        "gpt-5.5",
    ] {
        s.meta.model = id.into();
        assert_eq!(s.meta.verbosity(), Some(Verbosity::Low));
        assert!(s.meta.reasoning_context().is_none());
    }
    s.meta.model = "gpt-daybreak-red-latest".into();
    assert_eq!(s.meta.verbosity(), Some(Verbosity::High));
    let path = dir.path().join("config.json");
    atomic(
        &path,
        &json!({"verbosity":"provider", "reasoning_context":"auto"}),
    )?;
    let mut s = local(dir.path());
    s.meta.model = "gpt-6.3-astra".into();
    assert_eq!(s.meta.verbosity(), None);
    assert!(s.meta.reasoning_context().is_none());
    for invalid in [
        json!({"verbosity":"very"}),
        json!({"model_overrides":{"x":{"reasoning_context":"none"}}}),
    ] {
        atomic(&path, &invalid)?;
        assert!(
            Session::open(
                dir.path(),
                dir.path(),
                Mode::Local,
                "x".into(),
                "low".into(),
                None
            )
            .is_err()
        );
    }
    Ok(())
}

#[test]
fn model_context_limits_preserve_siblings_reset_and_apply_on_resume() -> Result<()> {
    let home = tempfile::tempdir()?;
    let file = home.path().join("config.json");
    let old = json!({"theme":"grove", "model_overrides":{
        "gpt-6.3-astra":{"verbosity":"medium"}, "other":{"context_window": 65536}
    }});
    atomic(&file, &old)?;
    let mut s = local(home.path());
    s.meta.model = "gpt-6.3-astra".into();
    let w = s.meta.window();
    let limits = s.meta.context_limits(w);
    assert_eq!(limits.working_budget(), Some(250_000));
    assert_eq!(limits.price_break, Some(272_000));
    assert_eq!(limits.max_input, Some(922_000));
    for context in [245_000, 250_000, 260_000] {
        s.meta.context = context;
        assert!(
            s.meta
                .meter(w)
                .contains(&format!("context {context} / 250000 working tokens"))
        );
    }
    s.meta.mode = Mode::Api;
    assert!(s.meta.meter(w).contains("context 260000 / 1050000 tokens"));
    s.meta.mode = Mode::Local;
    assert_eq!(limits.limit, 922_000);
    assert!(!s.meta.proactive());
    for (soft, hard) in [
        (Some(200_000), Some(190_000)),
        (None, Some(1)),
        (None, Some(922_001)),
    ] {
        assert!(
            s.meta
                .save_context_limits(home.path(), w, soft, hard)
                .is_err()
        );
    }
    assert_eq!(crate::config(home.path())?, old);
    s.meta
        .save_context_limits(home.path(), w, Some(210_000), Some(260_000))?;
    assert!(s.meta.proactive());
    assert_eq!(s.meta.compaction_budgets(w).0, Some(260_000));
    assert_eq!(s.meta.window(), w);
    let mut next = local(home.path());
    next.meta.model = s.meta.model.clone();
    assert_eq!(next.meta.context_limits(w).working_budget(), Some(210_000));
    assert!(next.meta.meter(w).contains("/ 210000 working tokens"));
    assert_eq!(next.meta.compaction_budgets(w).0, Some(260_000));
    next.meta
        .save_context_limits(home.path(), w, Some(0), None)?;
    assert!(!next.meta.proactive());
    assert_eq!(next.meta.context_limits(w).working_budget(), None);
    assert!(next.meta.meter(w).contains("/ 1050000 tokens"));
    next.meta.save_context_limits(home.path(), w, None, None)?;
    assert_eq!(crate::config(home.path())?, old);
    assert_eq!(next.meta.context_limits(w).working_budget(), Some(250_000));
    Ok(())
}
