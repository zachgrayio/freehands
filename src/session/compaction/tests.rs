use super::*;
use crate::session::tool_output;
use serde_json::json;
use std::num::NonZeroU64;

#[test]
fn disabled_means_window_only() {
    let p = Policy {
        threshold_tokens: NonZeroU64::new(100),
        ..Default::default()
    };
    assert_eq!(p.budgets("m", 272000), (Some(255616), 20000));
    assert_eq!(p.budgets("m", 0), (None, 20000));
    assert_eq!(p.budgets("m", 8000).0, Some(1));
}
#[test]
fn sparse_overrides_inherit_after_roundtrip() {
    let p=Policy::load(&json!({"compaction":{"enabled":true,"threshold_tokens":500,"reserve_tokens":100,"model_overrides":{"openai/a":{"keep_recent_tokens":9},"openai/b":{"threshold_tokens":null}}}})).unwrap();
    let p: Policy = serde_json::from_value(json!(p)).unwrap();
    assert_eq!(p.budgets("a", 900), (Some(500), 9));
    assert_eq!(p.budgets("b", 900), (Some(800), 20000));
    assert_eq!(p.budgets("c", 0), (Some(500), 20000));
    assert_eq!(p.budgets("a", 400), (Some(300), 9));
}
#[test]
fn reject_invalid_policy() {
    for cfg in [
        json!(true),
        json!({"threshold_tokens":0}),
        json!({"reserve_tokens":-1}),
        json!({"keep_recent_tokens":1u64 << 53}),
        json!({"enabled":1}),
        json!({"model_overrides":{"m":{}}}),
        json!({"model_overrides":{"openai/m":{"enabled":true}}}),
    ] {
        assert!(Policy::load(&json!({"compaction":cfg})).is_err());
    }
}
#[test]
fn no_cut_for_single_request_or_oversized_tail() {
    let mut items = vec![
        message("developer", "rules"),
        message("user", "x".repeat(5000)),
    ];
    assert!(Plan::build(&items, 0, 0).is_none());
    items.push(message("user", "latest"));
    assert!(Plan::build(&items, 20000, 0).is_none());
}
fn parallel() -> Vec<Value> {
    vec![
        message("user", "previous task"),
        message("user", "current task"),
        json!({"type":"reasoning","encrypted_content":"signature"}),
        json!({"type":"function_call","call_id":"1"}),
        json!({"type":"function_call","call_id":"2"}),
        tool_output("2", "x".repeat(6000)),
        tool_output("1", "ok"),
    ]
}
#[test]
fn split_task_preserves_parallel_group_with_reasoning() {
    let items = parallel();
    let plan = Plan::build(&items, 1, 0).unwrap();
    assert_eq!(plan.cut, 2);
    assert_eq!(plan.prompts.len(), 2);
    assert!(plan.prompts[1].contains("current task"));
    let out = plan
        .finish(items, &["history".into(), "progress".into()])
        .unwrap();
    assert_eq!(out[1..], parallel()[2..]);
}
#[test]
fn invalid_tool_graph_aborts_planning() {
    let mut items = parallel();
    items.pop();
    assert!(Plan::build(&items, 1, 0).is_none());
    items.push(tool_output("unknown", "wrong"));
    assert!(Plan::build(&items, 1, 0).is_none());
}
#[test]
fn older_results_are_limited_and_reasoning_not_forwarded() {
    let mut items = parallel();
    items.push(message("user", "next"));
    let p = Plan::build(&items, 1, 0).unwrap();
    assert!(!p.prompts[0].contains("signature"));
    assert!(p.prompts[0].contains(&"x".repeat(2000)));
    assert!(!p.prompts[0].contains(&"x".repeat(2001)));
}
#[test]
fn rolling_replaces_instead_of_stacking() {
    let mut items = vec![
        message("user", format!("{HEADER}prior")),
        message("user", "recent"),
    ];
    assert!(Plan::build(&items, 1, 0).is_none());
    items.insert(1, message("assistant", "progress".repeat(200)));
    let p = Plan::build(&items, 1, 0).unwrap();
    assert!(p.prompts[0].contains("prior"));
    let new = p.finish(items, &["combined".into()]).unwrap();
    assert_eq!(new.len(), 2);
    assert_eq!(new[1], message("user", "recent"));
}
#[test]
fn growing_summary_rejected() {
    let mut items = parallel();
    items.push(message("user", "next"));
    assert!(
        Plan::build(&items, 1, 0)
            .unwrap()
            .finish(items, &["big".repeat(5000)])
            .is_err()
    );
}
#[test]
fn incomplete_refused_empty_or_tool_responses_rejected() {
    for r in [
        json!({"output":[]}),
        json!({"output":[{"type":"function_call"}]}),
        json!({"status":"incomplete","output":[]}),
        json!({"output":[{"type":"message","content":[{"type":"refusal"}]}]}),
    ] {
        assert!(notes(&r).is_err())
    }
}
#[test]
fn overflow_does_not_swallow_unrelated_limits() {
    assert!(overflow(None, "context_length_exceeded"));
    assert!(overflow(Some(413), ""));
    assert!(overflow(None, "prompt is too long"));
    assert!(overflow(None, "input token count 999 exceeds budget"));
    assert!(!overflow(
        None,
        "rate_limit_exceeded: maximum context length"
    ));
    assert!(overflow(Some(400), "Maximum context length is 123"));
    assert!(!overflow(Some(429), "context_length_exceeded"));
    assert!(!overflow(Some(400), "invalid max_output_tokens"));
}
