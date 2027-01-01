//! Compose schemas from the same deserializers as startup and session open.
use super::super::shared::theme::{Appearance, Theme};
use crate::preferences::{self, Launch};
use anyhow::{Context, Result, ensure};
use freehands::{compaction::Policy, mcp::Server, session::Models, workspace::Trust};
use schemars::{JsonSchema, generate::SchemaSettings};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, sync::LazyLock};

#[derive(Deserialize, JsonSchema)]
struct Global {
    #[serde(flatten)]
    launch: Launch,
    /// Color palette shared by all sessions.
    theme: Option<Theme>,
    /// Show the estimated session cost beside the chat context meter.
    #[serde(default)]
    show_cost: bool,
    /// Allow local, in-memory previews of explicitly edited ignored text files. May reveal secrets.
    #[serde(default, rename = "preview_ignored_edits")]
    _preview_ignored_edits: bool,
    /// Workspace trust by absolute root path.
    #[serde(rename = "projects")]
    _projects: Option<HashMap<String, Trust>>,
    /// Named MCP servers. Set either command or url.
    mcp_servers: Option<HashMap<String, Server>>,
}

// These sections have their own semantic validators. Keep their existing
// deserialization paths instead of round-tripping the document through structs.
#[derive(JsonSchema)]
struct File {
    #[schemars(flatten)]
    _global: Global,
    #[schemars(flatten)]
    _models: Models,
    #[schemars(rename = "compaction", default)]
    _compaction: Policy,
}

pub(super) static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    SchemaSettings::default()
        .with(|s| s.inline_subschemas = true)
        .into_generator()
        .into_root_schema_for::<File>()
        .to_value()
});

pub(super) fn validate(
    value: &Value,
    plugins: &[freehands::shell::ToolMode],
) -> Result<Appearance> {
    ensure!(value.is_object(), "Expected a config object");
    let cfg = Global::deserialize(value)?;
    cfg.launch.check_retries()?;
    if let Some(mode) = cfg.launch.tool {
        ensure!(
            mode.is_auto() || plugins.contains(&mode),
            "Unknown code mode: {}",
            mode.name()
        );
    }
    if let Some(providers) = cfg.launch.auto_providers {
        ensure!(
            !providers.is_empty(),
            "auto_providers must include at least one provider"
        );
        let mut seen = std::collections::HashSet::new();
        for mode in providers {
            ensure!(
                seen.insert(mode),
                "Duplicate auto_providers entry: {}",
                mode.name()
            );
            ensure!(
                !mode.is_auto() && plugins.contains(&mode),
                "Invalid auto_providers entry: {}",
                mode.name()
            );
        }
    }
    if let Some(wait) = cfg.launch.peer_claim_wait_ms {
        preferences::check_wait(wait)?;
    }
    if let Some(model) = cfg.launch.openai_model {
        ensure!(!model.trim().is_empty(), "Missing openai_model");
    }
    if let Some(effort) = cfg.launch.reasoning_effort {
        ensure!(
            preferences::EFFORTS.contains(&effort.as_str()),
            "Invalid reasoning_effort"
        );
    }
    for (name, server) in cfg.mcp_servers.unwrap_or_default() {
        server
            .validate()
            .with_context(|| format!("mcp_servers.{name}"))?;
    }
    Models::load(value)?;
    Policy::load(value)?;
    Ok(Appearance {
        theme: cfg.theme.unwrap_or_default(),
        show_cost: cfg.show_cost,
    })
}

#[test]
fn theme_defaults_to_midnight_without_overriding_preferences() {
    use serde_json::json;
    assert_eq!(
        validate(&json!({}), &[]).expect("defaults"),
        Appearance {
            theme: Theme::Midnight,
            show_cost: false
        }
    );
    assert_eq!(
        validate(&json!({"theme":"phosphor","show_cost":true}), &[]).expect("override"),
        Appearance {
            theme: Theme::Phosphor,
            show_cost: true
        }
    );
}

#[test]
fn validate_auto_providers() {
    use serde_json::json;
    let plugins = ["bash".parse().expect("mode")];
    for ids in [
        json!([]),
        json!(["bash", "bash"]),
        json!(["auto"]),
        json!(["bash", "unknown"]),
    ] {
        assert!(validate(&json!({"auto_providers":ids}), &plugins).is_err());
    }
    for ids in [Value::Null, json!(["bash"])] {
        assert!(validate(&json!({"auto_providers":ids}), &plugins).is_ok());
    }
}

#[derive(Debug)]
pub(super) enum Kind {
    Group,
    Map,
    Choice(Vec<Value>),
    Providers,
    Text,
    Integer,
    Number,
    Json,
}

pub(super) struct Field {
    pub path: Vec<String>,
    pub spec: &'static Value,
    pub kind: Kind,
    pub required: bool,
}

impl Field {
    pub fn value<'a>(&self, data: &'a Value) -> Option<&'a Value> {
        self.path.iter().try_fold(data, |v, k| v.get(k))
    }
    pub fn name(&self) -> &str {
        &self.path[self.path.len() - 1]
    }
    pub fn parse(&self, text: &str) -> Result<Value> {
        if matches!(self.kind, Kind::Text) {
            return Ok(text.into());
        }
        let value: Value = serde_json::from_str(text)?;
        match self.kind {
            Kind::Integer => ensure!(value.is_u64(), "Expected a nonnegative integer"),
            Kind::Number => ensure!(value.is_number(), "Expected a number"),
            Kind::Json if self.spec["items"]["type"] == "string" => ensure!(
                value
                    .as_array()
                    .is_some_and(|a| a.iter().all(Value::is_string)),
                "Expected a JSON array of strings"
            ),
            _ => (),
        }
        if let Some(n) = value.as_f64() {
            if let Some(min) = self.spec["minimum"].as_f64() {
                ensure!(n >= min, "Minimum: {min}");
            }
            if let Some(max) = self.spec["maximum"].as_f64() {
                ensure!(n <= max, "Maximum: {max}");
            }
        }
        Ok(value)
    }
}

fn kind(spec: &Value) -> Kind {
    if let Some(alts) = spec["anyOf"].as_array()
        && let Some(s) = alts.iter().find(|s| s["type"] != "null")
    {
        return kind(s);
    }
    if let Some(choices) = spec["enum"].as_array() {
        return Kind::Choice(choices.iter().filter(|v| !v.is_null()).cloned().collect());
    }
    if let Some(choices) = spec["oneOf"].as_array()
        && choices.iter().all(|v| v.get("const").is_some())
    {
        return Kind::Choice(choices.iter().map(|v| v["const"].clone()).collect());
    }
    let ty = &spec["type"];
    match ty.as_str().or_else(|| ty[0].as_str()) {
        Some("boolean") => Kind::Choice(vec![true.into(), false.into()]),
        Some("string") => Kind::Text,
        Some("integer") => Kind::Integer,
        Some("number") => Kind::Number,
        Some("object") if spec["additionalProperties"].is_object() => Kind::Map,
        Some("object") if spec["properties"].is_object() => Kind::Group,
        _ => Kind::Json,
    }
}

pub(super) fn fields(data: &Value) -> Vec<Field> {
    fn visit(rows: &mut Vec<Field>, path: &[String], spec: &'static Value, data: &Value) {
        let mut add = |key: &String, child: &'static Value| {
            let mut path = path.to_vec();
            path.push(key.clone());
            let kind = if path == ["auto_providers"] {
                Kind::Providers
            } else {
                kind(child)
            };
            let nested = matches!(kind, Kind::Group | Kind::Map);
            let required = spec["required"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == key));
            rows.push(Field {
                path: path.clone(),
                spec: child,
                kind,
                required,
            });
            if nested {
                visit(rows, &path, child, &data[key]);
            }
        };
        if let Some(props) = spec["properties"].as_object() {
            for (key, child) in props {
                add(key, child);
            }
        } else if let Some(map) = data.as_object() {
            for key in map.keys() {
                add(key, &spec["additionalProperties"]);
            }
        }
    }
    let mut rows = Vec::new();
    visit(&mut rows, &[], &SCHEMA, data);
    rows
}

#[test]
fn settings_schema_contract() {
    let shared: Value = serde_json::from_str(include_str!("../../../../../blood/settings.json"))
        .expect("Blood settings schema");
    assert_eq!(shared, *SCHEMA, "refresh blood/settings.json from SCHEMA");
}
