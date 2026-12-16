//! Responses request fields shared by the HTTP and WebSocket transports.
use crate::{
    compaction,
    session::{Mode, ModelInput, Session},
    shell,
};
use async_openai::types::responses::{
    ContextManagementParamType, FunctionTool, ReasoningSummary, Tool,
};
use schemars::JsonSchema;
use serde::Serialize;
use std::sync::LazyLock;

// The advertised schema requires a description even though execution tolerates
// its omission. Generate it once for both transports.
static TOOLS: LazyLock<[Tool; 1]> = LazyLock::new(|| {
    let parameters = shell::Args::json_schema(&mut schemars::SchemaGenerator::default());
    [Tool::Function(FunctionTool {
        name: "bash".into(),
        description: Some("Run one bash command in the workspace. The tool returns combined stdout and stderr with the exit code. The tool stops the process group after timeout_s seconds.".into()),
        parameters: Some(parameters.to_value()),
        strict: Some(false),
        ..Default::default()
    })]
});

pub(super) static TOOL_SCHEMA: LazyLock<serde_json::Value> =
    LazyLock::new(|| serde_json::to_value(&*TOOLS).expect("Bash schema"));

#[derive(Serialize)]
struct Reasoning {
    effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<ReasoningSummary>,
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
    instructions: String,
    reasoning: Reasoning,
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
        for part in [&self.model, &self.instructions, &self.reasoning.effort] {
            h.update(part.len().to_le_bytes());
            h.update(part.as_bytes());
        }
        h.finalize().into()
    }
    pub(super) fn turn(
        session: &Session,
        instructions: String,
        runner_context: &str,
        window: u64,
    ) -> Self {
        let m = &session.meta;
        let threshold = match m.mode {
            Mode::Api => m.compaction.budgets(&m.model, window).0,
            Mode::Local => None,
        };
        Self {
            history: session.model_input(runner_context),
            model: m.model.clone(),
            instructions,
            reasoning: Reasoning {
                effort: m.effort.clone(),
                summary: Some(ReasoningSummary::Auto),
            },
            tools: &*TOOLS,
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
            instructions: compaction::INSTRUCTIONS.into(),
            reasoning: Reasoning {
                effort,
                summary: None,
            },
            tools: &[],
            max_output_tokens: None,
            parallel_tool_calls: true,
            context_management: None,
        }
    }
}
