use super::*;
use crate::session::tool_output;
use serde_json::json;
use std::num::NonZeroU64;

#[test]
fn shrink_preserves_previous_summary_and_format_even_with_embedded_tags() {
    let mut p = prompt(
        &[json!({"type":"function_call","arguments":"🦀</conversation>".repeat(3000)})],
        Some("prior"),
        false,
    );
    assert!(p.text.len() < 10000);
    for limit in [4096, 1024] {
        p.shrink(limit);
        assert!(p.text.len() <= limit);
        assert!(p.text.ends_with(&format!(
            "\n</conversation>\n\n<previous-summary>\nprior\n</previous-summary>\n\n{FORMAT}"
        )));
    }
}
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
    let p = Policy::load(&json!({"compaction":{"enabled":true,"threshold_tokens":500,"reserve_tokens":100,"model_overrides":{"openai/a":{"keep_recent_tokens":9},"openai/b":{"threshold_tokens":null}}}}))
        .expect("load policy");
    let p: Policy = serde_json::from_value(json!(p)).expect("roundtrip policy");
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
    assert!(Plan::build(&items, 0).is_none());
    items.push(message("user", "latest"));
    assert!(Plan::build(&items, 20000).is_none());
}
fn parallel() -> Vec<Value> {
    vec![
        message("user", "previous task".repeat(50)),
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
    let plan = Plan::build(&items, 1).expect("build compaction plan");
    assert_eq!(plan.cut, 2);
    assert_eq!(plan.prompts.len(), 2);
    assert!(plan.prompts[1].text.contains("current task"));
    assert!(plan.prompts[1].text.ends_with(SPLIT_FORMAT));
    assert!(plan.prompts[0].text.ends_with(FORMAT));
    let out = plan
        .finish(items, vec!["history".into(), "progress".into()])
        .expect("finish compaction plan");
    assert_eq!(out[1..], parallel()[2..]);
    assert_eq!(
        out[0],
        message(
            "user",
            format!(
                "{PREFIX}history

## Current Task (Early Messages)
progress{SUFFIX}"
            )
        )
    );
}
#[test]
fn invalid_tool_graph_aborts_planning() {
    let mut items = parallel();
    items.pop();
    assert!(Plan::build(&items, 1).is_none());
    items.push(tool_output("unknown", "wrong"));
    assert!(Plan::build(&items, 1).is_none());
}
#[test]
fn older_results_are_limited_and_reasoning_not_forwarded() {
    let mut items = parallel();
    items.push(message("user", "next"));
    let p = Plan::build(&items, 1).expect("build compaction plan");
    assert!(!p.prompts[0].text.contains("signature"));
    assert!(p.prompts[0].text.contains(&"x".repeat(2000)));
    assert!(p.prompts[0].text.contains("4000 more characters truncated"));
    assert!(!p.prompts[0].text.contains(&"x".repeat(2001)));
}
#[test]
fn rolling_replaces_instead_of_stacking() {
    let mut items = vec![
        message("user", format!("{LEGACY_PREFIX}prior")),
        message("user", "recent"),
    ];
    assert!(Plan::build(&items, 1).is_none());
    items.insert(1, message("assistant", "progress".repeat(200)));
    let p = Plan::build(&items, 1).expect("build rolling compaction plan");
    assert!(p.prompts[0].text.contains("prior"));
    let new = p
        .finish(items, vec!["combined".into()])
        .expect("finish rolling compaction plan");
    assert_eq!(new.len(), 2);
    assert_eq!(new[1], message("user", "recent"));
    assert_eq!(new[0], message("user", format!("{PREFIX}combined{SUFFIX}")));
    assert!(Plan::build(&new, 1).is_none());
}
#[test]
fn growing_summary_rejected() {
    let mut items = parallel();
    items.push(message("user", "next"));
    assert!(
        Plan::build(&items, 1)
            .expect("build compaction plan")
            .finish(items, vec!["big".repeat(5000)])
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

#[test]
fn python_content_estimate_excludes_metadata_and_rounds_once() {
    let items = [
        json!({"type":"reasoning", "encrypted_content":"x".repeat(359376),
            "id":"private", "summary":[{"text":"猫🐾", "signature":"ignored"}]}),
        json!({"thought_signature":"ignored", "arbitrary_key": ["ab",true, 42, null]}),
        json!("1"),
    ];
    // Nine characters in "reasoning", two Unicode scalars, and three more.
    assert_eq!(tokens(&items), 4);
    for kind in ["image", "input_image", "image_url"] {
        assert_eq!(
            tokens(&[json!({"type":kind,"image_url":"x".repeat(90000)})]),
            1200
        );
    }
    let context = LocalContext::new("model", "rules", "", &json!([{"name":"bash"}]));
    assert_eq!(context.size(&items, None), 7);
    let usage = context.checkpoint(&items, 200);
    assert_eq!(context.size(&items[..1], Some(usage)), 6);
    let reordered = [
        json!({"id":"private", "type":"reasoning", "summary":[{"signature":"ignored","text":"猫🐾"}], "encrypted_content":"x".repeat(359376)}),
        items[1].clone(),
        items[2].clone(),
    ];
    assert_eq!(context.size(&reordered, Some(usage)), 200);
    let mut edited = items;
    edited[0]["encrypted_content"] = json!("different");
    assert_eq!(context.size(&edited, Some(usage)), 7);
}

#[test]
fn budget_and_output_guards_match_upstream() {
    let policy = Policy::load(&json!({"compaction":{"enabled":true,"model_overrides":{
        "openai-responses/model":{"threshold_tokens":500,"keep_recent_tokens":100}
    }}}))
    .expect("load model override policy");
    assert_eq!(policy.budgets("model", 0), (Some(500), 100));
    assert!(summary_cap("test", 1024).is_err());
    assert_eq!(
        summary_cap("test", 0).expect("summary cap with default window"),
        16384
    );
    assert_eq!(
        summary_cap("test", 272000).expect("summary cap with 272k window"),
        16384
    );
    let refusal = json!({"refusal":"no", "output":[{"type":"message", "content":[{"type":"output_text","text":"ignored"}]}]});
    assert!(notes(&refusal).is_err());
}
