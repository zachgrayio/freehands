//! Responses request fields shared by the HTTP and WebSocket transports.
use crate::{
    compaction,
    session::{Mode, ModelInput, Session},
    shell,
};
use async_openai::types::responses::{
    ContextManagementParamType, FunctionTool, ReasoningContext, Tool, Verbosity,
};
use schemars::JsonSchema;
use serde::Serialize;
use std::sync::LazyLock;

// Snapshots use write intent for ignored targets; peers also use it for reservations.
static TOOLS_ADVISORY: LazyLock<[Tool; 1]> = LazyLock::new(|| {
    let parameters = shell::Args::json_schema(&mut schemars::SchemaGenerator::default());
    [Tool::Function(FunctionTool {
        name: "bash".into(),
        description: Some("Run one bash command in the workspace. The tool returns combined stdout and stderr with the exit code. The tool stops the process group after timeout_s seconds.".into()),
        parameters: Some(parameters.to_value()),
        strict: Some(false),
        ..Default::default()
    })]
});

static OCAML_ADVISORY: LazyLock<[Tool; 1]> = LazyLock::new(|| {
    let schema = shell::cell::Cell::json_schema(&mut schemars::SchemaGenerator::default());
    [Tool::Function(FunctionTool {
        name: "ocaml".into(),
        description: Some("Use eval in the live notebook, inspect for independent read-only phrases in fresh workers, stack to list cells, or pop to restore bindings. Batch independent inspections in one response.".into()),
        parameters: Some(schema.to_value()),
        strict: Some(false),
        ..Default::default()
    })]
});
static OCAML_BASE: LazyLock<[Tool; 1]> = LazyLock::new(|| without_editing(OCAML_ADVISORY.clone()));
pub(super) static OCAML_SCHEMA: LazyLock<serde_json::Value> =
    LazyLock::new(|| serde_json::to_value(&*OCAML_BASE).expect("OCaml schema"));

// Derive the non-workspace schema from the same type, preserving legacy call decoding.
static TOOLS_BASE: LazyLock<[Tool; 1]> = LazyLock::new(|| without_editing(TOOLS_ADVISORY.clone()));
fn without_editing(mut tools: [Tool; 1]) -> [Tool; 1] {
    let Tool::Function(tool) = &mut tools[0] else {
        unreachable!()
    };
    let params = tool.parameters.as_mut().expect("Tool parameters");
    let properties = params["properties"]
        .as_object_mut()
        .expect("Tool properties");
    properties.remove("editing");
    tools
}

pub(super) static TOOL_SCHEMA: LazyLock<serde_json::Value> =
    LazyLock::new(|| serde_json::to_value(&*TOOLS_BASE).expect("Bash schema"));

#[derive(Serialize)]
struct Reasoning {
    effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<ReasoningContext>,
}

#[derive(Serialize)]
struct Text {
    verbosity: Verbosity,
}

// The session policy supports thresholds wider than the SDK's u32.
#[derive(Serialize)]
struct ContextManagement {
    r#type: ContextManagementParamType,
    compact_threshold: u64,
}

#[derive(Serialize)]
pub(in crate::agent) struct Request {
    #[serde(flatten)]
    pub(in crate::agent) history: ModelInput,
    model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    reasoning: Reasoning,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<Text>,
    #[serde(skip)]
    mode: shell::ToolMode,
    tools: &'static [Tool],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::agent) max_output_tokens: Option<u64>,
    parallel_tool_calls: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_management: Option<[ContextManagement; 1]>,
}

impl Request {
    // Only compare fields that can vary on this fixed, local tool route.
    pub(in crate::agent) fn signature(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for part in [&self.model, &self.reasoning.effort] {
            h.update(part.len().to_le_bytes());
            h.update(part.as_bytes());
        }
        serde_json::to_writer(&mut h, &self.history.developer_prefix()).expect("SELF prefix");
        // Both tool modes have distinct base and workspace schemas.
        serde_json::to_writer(&mut h, &self.tools).expect("SELF tools");
        h.finalize().into()
    }
    pub(super) fn workspace(&mut self, tail: &str, advertise_editing: bool) {
        if advertise_editing {
            self.tools = match self.mode {
                shell::ToolMode::Bash => &*TOOLS_ADVISORY,
                shell::ToolMode::Ocaml => &*OCAML_ADVISORY,
            };
        }
        self.history.peer_tail(tail);
    }
    pub(super) fn turn(
        session: &Session,
        instructions: String,
        runner_context: &str,
        window: u64,
        mode: shell::ToolMode,
    ) -> Self {
        let m = &session.meta;
        // Keep the stable SELF prompt in the cacheable history. Stored Responses
        // need fresh top-level instructions even when chaining by response ID.
        let (prefix, instructions, threshold) = match m.mode {
            Mode::Local => (Some(instructions), None, None),
            Mode::Api => (None, Some(instructions), m.compaction_budgets(window).0),
        };
        Self {
            history: session.model_input(runner_context, prefix),
            model: m.model.clone(),
            instructions,
            reasoning: Reasoning {
                effort: m.effort.clone(),
                context: m.reasoning_context(),
            },
            text: m.verbosity().map(|verbosity| Text { verbosity }),
            mode,
            tools: match mode {
                shell::ToolMode::Bash => &*TOOLS_BASE,
                shell::ToolMode::Ocaml => &*OCAML_BASE,
            },
            max_output_tokens: None,
            parallel_tool_calls: true,
            context_management: threshold.map(|compact_threshold| {
                [ContextManagement {
                    r#type: ContextManagementParamType::Compaction,
                    compact_threshold,
                }]
            }),
        }
    }

    pub(in crate::agent) fn summary(
        key: String,
        model: String,
        effort: String,
        prompt: String,
    ) -> Self {
        Self {
            history: ModelInput::standalone(key, prompt),
            model,
            instructions: Some(compaction::INSTRUCTIONS.into()),
            reasoning: Reasoning {
                effort,
                context: None,
            },
            text: None,
            mode: shell::ToolMode::Bash,
            tools: &[],
            max_output_tokens: None,
            parallel_tool_calls: true,
            context_management: None,
        }
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    #[test]
    fn workspace_schema_adds_editing_and_descriptions_are_optional() {
        let mut advisory = serde_json::to_value(&*TOOLS_ADVISORY).expect("advisory schema");
        let parameters = &mut advisory[0]["parameters"];
        let editing = parameters["properties"]
            .as_object_mut()
            .expect("Bash properties")
            .remove("editing")
            .expect("advisory editing field");
        assert_eq!(editing["items"]["type"], "string");
        let description = &parameters["properties"]["description"];
        assert_eq!(description["type"], "string");
        assert_eq!(
            description["description"],
            include_str!("../../shell/description.txt").trim_end()
        );
        assert_eq!(parameters["required"], serde_json::json!(["command"]));
        assert_eq!(
            OCAML_SCHEMA[0]["parameters"]["required"],
            serde_json::json!(["action"])
        );
        assert_eq!(advisory, *TOOL_SCHEMA);
        let properties = TOOL_SCHEMA[0]["parameters"]["properties"]
            .as_object()
            .expect("Bash properties");
        assert_eq!(properties.len(), 3);
        assert!(properties.contains_key("command"));
        assert!(properties.contains_key("timeout_s"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use serde_json::{Value, to_value};

    #[test]
    fn model_preferences_resolve_per_field_and_follow_model_switches() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let config = serde_json::json!({
            "verbosity": "medium",
            "reasoning_context": "all_turns",
            "model_overrides": {
                "gpt-6.3-astra": {"reasoning_context":"auto"},
                "gpt-6.2-astra": {"verbosity":"provider"},
                "custom": {"verbosity":"high", "reasoning_context":"current_turn"}
            }
        });
        std::fs::write(dir.path().join("config.json"), config.to_string())?;
        for mode in [Mode::Local, Mode::Api] {
            let mut s = Session::open(
                dir.path(),
                dir.path(),
                mode,
                "gpt-6.3-astra".into(),
                "high".into(),
                None,
            )?;
            for (model, verbosity, context) in [
                ("gpt-6.3-astra", Some("medium"), None),
                ("gpt-6.2-astra", None, Some("all_turns")),
                ("gpt-6-sol", Some("medium"), Some("all_turns")),
                ("gpt-5.5", Some("medium"), None),
                ("gpt-4.1", None, None),
                ("gpt-6.3-astra-preview", None, None),
                ("custom", Some("high"), Some("current_turn")),
            ] {
                s.meta.model = model.into();
                let body = to_value(Request::turn(
                    &s,
                    String::new(),
                    "",
                    s.meta.window(),
                    shell::ToolMode::Bash,
                ))?;
                assert_eq!(body["reasoning"]["effort"], "high");
                assert!(body["reasoning"].get("summary").is_none());
                assert_eq!(
                    body["reasoning"].get("context"),
                    context.map(Value::from).as_ref()
                );
                assert_eq!(
                    body.get("text"),
                    verbosity
                        .map(|v| serde_json::json!({"verbosity":v}))
                        .as_ref()
                );
                if mode == Mode::Api && model == "gpt-6.3-astra" {
                    assert_eq!(body["context_management"][0]["compact_threshold"], 922_000);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn self_prefix_precedes_editor_bindings_and_invalidates_a_changed_parent() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut session = Session::open(
            dir.path(),
            dir.path(),
            Mode::Local,
            "model".into(),
            "low".into(),
            None,
        )?;
        let user = crate::session::message("user", "task");
        session.push(user.clone());
        let request = |prompt: &str, runner: &str| {
            Request::turn(
                &session,
                prompt.into(),
                runner,
                100000,
                shell::ToolMode::Bash,
            )
        };
        let first = request("rules", "");
        assert_ne!(first.signature(), request("changed", "").signature());
        let bound = request("rules", "editor");
        assert!(!bound.history.can_resume());
        let wire = to_value(bound)?;
        assert!(wire.get("instructions").is_none());
        assert_eq!(
            wire["input"],
            serde_json::json!([
                crate::session::message("developer", "rules"),
                crate::session::message("developer", "editor"),
                user,
            ])
        );
        assert_eq!(session.items(), &[user]);
        Ok(())
    }

    #[tokio::test]
    async fn peer_tail_preserves_wire_prefix_and_never_enters_transcript() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for mode in [Mode::Local, Mode::Api] {
            let mut s = Session::open(
                dir.path(),
                dir.path(),
                mode,
                "model".into(),
                "low".into(),
                None,
            )?;
            s.push(crate::session::message("user", "stable input"));
            let request =
                || Request::turn(&s, "unchanged".into(), "", 100000, shell::ToolMode::Bash);
            let base = to_value(request())?;
            let mut solo = request();
            solo.history.peer_tail("");
            assert_eq!(serde_json::to_vec(&solo)?, serde_json::to_vec(&request())?);
            assert!(base["tools"][0]["parameters"]["properties"]["editing"].is_null());
            let mut vanilla = request();
            vanilla.workspace("peer-only-markdown", false);
            let plain = to_value(vanilla)?;
            assert_eq!(plain["tools"], base["tools"]);
            assert!(plain["input"].to_string().contains("peer-only-markdown"));
            let mut live = request();
            live.workspace("peer-only-markdown", true);
            assert!(!live.history.can_resume());
            let mut wire = to_value(&live)?;
            assert!(wire["tools"][0]["parameters"]["properties"]["editing"].is_object());
            let tail = wire["input"]
                .as_array_mut()
                .and_then(Vec::pop)
                .unwrap_or(Value::Null);
            assert_eq!(tail["role"], "developer");
            assert!(tail.to_string().contains("peer-only-markdown"));
            assert_eq!(wire["input"], base["input"]);
            assert_eq!(wire["instructions"], base["instructions"]);
            assert_eq!(wire["prompt_cache_key"], base["prompt_cache_key"]);
            let mut latched = request();
            latched.workspace("", true);
            assert_eq!(latched.history.can_resume(), mode == Mode::Local);
            assert_eq!(wire, to_value(latched)?);
            s.save().await?;
            if mode == Mode::Local {
                assert!(
                    !std::fs::read_to_string(s.dir.join("transcript.json"))?
                        .contains("peer-only-markdown")
                );
            }
        }
        Ok(())
    }
}
