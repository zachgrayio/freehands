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
use std::sync::{Arc, LazyLock};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Interface {
    Interactive,
    Headless,
    Command,
    AutoInteractive,
    AutoHeadless,
}

fn worker_tools(mode: shell::ToolMode, interface: Interface) -> [Tool; 1] {
    if interface == Interface::Command {
        return [Tool::Function(FunctionTool {
            name: mode.name().into(),
            description: mode.command_description().map(str::to_owned),
            // Leave strict unset so Responses can normalize this simple schema.
            // The host still validates timeout bounds before executing a command.
            parameters: Some(serde_json::json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout_s": {"type": "integer", "description": "seconds before the command is killed"},
                },
                "required": ["command"],
                "additionalProperties": false,
            })),
            ..Default::default()
        })];
    }
    use shell::cell::Action;
    let caps = mode.capabilities();
    let mut params = shell::Cell::json_schema(&mut schemars::SchemaGenerator::default()).to_value();
    let props = &mut params["properties"];
    if matches!(interface, Interface::Headless | Interface::AutoHeadless) {
        props
            .as_object_mut()
            .expect("cell properties")
            .remove("description");
    }
    let actions = [Action::Eval, Action::Inspect, Action::Stack, Action::Pop]
        .into_iter()
        .filter(|a| caps.supports(*a))
        .collect::<Vec<_>>();
    props["action"]["enum"] = serde_json::to_value(actions).expect("Code mode actions");
    let auto = matches!(
        interface,
        Interface::AutoInteractive | Interface::AutoHeadless
    );
    if auto {
        props["action"]["enum"]
            .as_array_mut()
            .expect("actions")
            .push("help".into());
    }
    let mut source = format!("{} source for eval", mode.label());
    if caps.inspect {
        source.push_str(" or inspect");
    }
    source.push('.');
    if !mode.terminator().is_empty() {
        source.push_str(&format!(" End with {}.", mode.terminator()));
    }
    if auto || caps.stack || caps.pop {
        source.push_str(" Use an empty string for other actions.");
    }
    props["code"]["description"] = source.into();
    if caps.persistent {
        props["timeout_s"]["description"] = if caps.inspect {
            "Timeout in seconds. Default: 120. An inspect timeout discards only that worker. Other timeouts reset the notebook."
        } else {
            "Timeout in seconds. Default: 120. A timeout resets the notebook."
        }.into();
    }
    let description = mode
        .description(auto)
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let mut description = format!(
                "Evaluate {} code {}.",
                mode.label(),
                if caps.persistent {
                    "in the persistent notebook"
                } else {
                    "in a fresh worker"
                }
            );
            description.push_str(
                " The host provides rg-compatible search as `freehands rg` (executable path in FREEHANDS_EXE).",
            );
            if caps.inspect {
                description.push_str(
                    " Use inspect for independent read-only evaluations in fresh workers.",
                );
            }
            if caps.stack {
                description.push_str(" Use stack to list cells.");
            }
            if caps.pop {
                description.push_str(" Use pop to restore previous bindings.");
            }
            description
        });
    [Tool::Function(FunctionTool {
        name: mode.name().into(),
        description: Some(description),
        parameters: Some(params),
        ..Default::default()
    })]
}

// Reuse the schema and compaction input on each request. A plugin is pinned
// for a launch; historical IDs never enter the active model route.
struct WorkerTools {
    advisory: [Tool; 1],
    base: [Tool; 1],
    schema: serde_json::Value,
}
fn worker(mode: shell::ToolMode, interface: Interface) -> Arc<WorkerTools> {
    use std::{collections::HashMap, sync::Mutex};
    type Cache = HashMap<(shell::ToolMode, Interface), Arc<WorkerTools>>;
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);
    let build = || {
        let advisory = worker_tools(mode, interface);
        let base = without_editing(advisory.clone());
        let schema = serde_json::to_value(&base).expect("Worker schema");
        Arc::new(WorkerTools {
            advisory,
            base,
            schema,
        })
    };
    if !mode.registered() {
        return build();
    }
    CACHE
        .lock()
        .expect("Code mode schema cache")
        .entry((mode, interface))
        .or_insert_with(build)
        .clone()
}
pub(super) fn schemas(modes: &[shell::ToolMode], interface: Interface) -> serde_json::Value {
    serde_json::Value::Array(
        modes
            .iter()
            .map(|&m| worker(m, interface).schema[0].clone())
            .collect(),
    )
}
#[cfg(test)]
fn schema(mode: shell::ToolMode, interface: Interface) -> serde_json::Value {
    schemas(&[mode], interface)
}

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
    workers: Vec<Arc<WorkerTools>>,
    tools: Vec<Tool>,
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
        serde_json::to_writer(&mut h, &self.history.continuation_prefix()).expect("SELF prefix");
        // Code modes have distinct base and workspace schemas.
        serde_json::to_writer(&mut h, &self.tools).expect("SELF tools");
        h.finalize().into()
    }
    pub(super) fn workspace(&mut self, tail: &str, advertise_editing: bool) {
        if advertise_editing {
            self.tools = self
                .workers
                .iter()
                .flat_map(|w| w.advisory.iter().cloned())
                .collect();
        }
        self.history.peer_tail(tail);
    }
    pub(super) fn turn(
        session: &Session,
        instructions: String,
        runner_context: &str,
        window: u64,
        modes: &[shell::ToolMode],
        interface: Interface,
    ) -> Self {
        let m = &session.meta;
        let workers: Vec<_> = modes.iter().map(|&mode| worker(mode, interface)).collect();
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
            tools: workers
                .iter()
                .flat_map(|w| w.base.iter().cloned())
                .collect(),
            workers,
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
            workers: vec![],
            tools: vec![],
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
    fn missing_provider_does_not_pin_a_placeholder_schema() {
        let mode = "not_installed".parse().expect("valid mode");
        let params = &schema(mode, Interface::Interactive)[0]["parameters"];
        assert_eq!(
            params["properties"]["action"]["enum"],
            serde_json::json!(["eval"])
        );
        assert!(!params.to_string().contains("inspect"));
        assert!(!params.to_string().contains("reset the notebook"));
        assert!(!std::sync::Arc::ptr_eq(
            &worker(mode, Interface::Interactive),
            &worker(mode, Interface::Interactive)
        ));
    }
    #[test]
    fn headless_schemas_keep_peer_edits_without_description_or_strict_override() {
        for name in ["bash", "ocaml", "javascript", "starlark"] {
            let mode = name.parse().expect("provider ID");
            for interface in [Interface::Interactive, Interface::Headless] {
                let w = worker(mode, interface);
                for (tools, peered) in [(&w.base, false), (&w.advisory, true)] {
                    let tool = serde_json::to_value(&tools[0]).expect("tool schema");
                    assert!(tool.get("strict").is_none());
                    let props = &tool["parameters"]["properties"];
                    assert_eq!(
                        props.get("description").is_some(),
                        interface == Interface::Interactive
                    );
                    assert_eq!(props.get("editing").is_some(), peered);
                    assert_eq!(props["timeout_s"]["type"], "integer");
                    assert_eq!(props["code"]["type"], "string");
                }
            }
        }
    }
    #[test]
    fn workspace_schema_adds_editing_and_descriptions_are_optional() {
        let mode = shell::ToolMode::command_mode();
        let base = schema(mode, Interface::Interactive);
        let mut advisory = serde_json::to_value(&worker(mode, Interface::Interactive).advisory)
            .expect("advisory schema");
        let parameters = &mut advisory[0]["parameters"];
        let editing = parameters["properties"]
            .as_object_mut()
            .expect("Bash properties")
            .remove("editing")
            .expect("advisory editing field");
        assert_eq!(editing["items"]["type"], "string");
        let description = &parameters["properties"]["description"];
        assert_eq!(description["type"], "string");
        assert_eq!(parameters["required"], serde_json::json!(["action"]));
        assert_eq!(
            parameters["properties"]["action"]["enum"],
            serde_json::json!(["eval", "inspect"])
        );
        assert_eq!(
            schema(
                "ocaml".parse::<shell::ToolMode>().expect("provider ID"),
                Interface::Interactive
            )[0]["parameters"]["required"],
            serde_json::json!(["action"])
        );
        assert_eq!(advisory, base);
        let properties = base[0]["parameters"]["properties"]
            .as_object()
            .expect("Bash properties");
        assert_eq!(properties.len(), 4);
        assert!(properties.contains_key("code"));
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
                    &["bash".parse::<shell::ToolMode>().expect("provider ID")],
                    Interface::Interactive,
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
                &["bash".parse::<shell::ToolMode>().expect("provider ID")],
                Interface::Interactive,
            )
        };
        let first = request("rules", "");
        assert_ne!(first.signature(), request("changed", "").signature());
        let bound = request("rules", "editor");
        assert!(bound.history.can_resume());
        assert_ne!(first.signature(), bound.signature());
        assert_ne!(bound.signature(), request("rules", "changed").signature());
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
            let request = |session: &Session| {
                Request::turn(
                    session,
                    "unchanged".into(),
                    "",
                    100000,
                    &["bash".parse::<shell::ToolMode>().expect("provider ID")],
                    Interface::Interactive,
                )
            };
            let base = to_value(request(&s))?;
            let mut solo = request(&s);
            solo.history.peer_tail("");
            assert_eq!(
                serde_json::to_vec(&solo)?,
                serde_json::to_vec(&request(&s))?
            );
            assert!(base["tools"][0]["parameters"]["properties"]["editing"].is_null());
            let mut vanilla = request(&s);
            vanilla.workspace("peer-only-markdown", false);
            let plain = to_value(vanilla)?;
            assert_eq!(plain["tools"], base["tools"]);
            assert!(plain["input"].to_string().contains("peer-only-markdown"));
            let mut live = request(&s);
            live.workspace("peer-only-markdown", true);
            assert_eq!(live.history.can_resume(), mode == Mode::Local);
            assert_eq!(live.history.full_len().is_some(), mode == Mode::Local);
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
            let mut latched = request(&s);
            latched.workspace("", true);
            assert_eq!(latched.history.can_resume(), mode == Mode::Local);
            assert_eq!(wire, to_value(latched)?);
            if mode == Mode::Local {
                let anchor = s.mark_prefix();
                let through = s.items().len();
                let delta = crate::session::message("user", "next step");
                s.push(delta.clone());
                let mut next = request(&s);
                next.workspace("new digest", true);
                assert_eq!(live.signature(), next.signature());
                assert!(next.history.can_resume());
                assert!(next.history.resume(anchor, through, "parent".into()));
                let wire = to_value(next)?;
                assert_eq!(wire["previous_response_id"], "parent");
                assert_eq!(
                    wire["input"],
                    serde_json::json!([delta, crate::session::message("developer", "new digest")])
                );
                s.save().await?;
                let transcript = std::fs::read_to_string(s.dir.join("transcript.json"))?;
                assert!(!transcript.contains("peer-only-markdown"));
                assert!(!transcript.contains("new digest"));
            }
        }
        Ok(())
    }
}
