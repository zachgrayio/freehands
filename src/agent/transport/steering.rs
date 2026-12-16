//! Responses transport. Only one steer may be outstanding per lane: failures before
//! acceptance have no submission ID, so pipelining them would make recovery ambiguous.
use super::{Control, Event, Segment, Transport};
use anyhow::{Context, Result, bail, ensure};
use async_openai::types::responses::websocket::{
    ResponseSteerEvent, ResponseSteerInput, ResponseSteerPendingEvent, ResponsesClientEvent,
};
use serde_json::{Value, json};

#[derive(Clone)]
pub(super) struct Steer {
    pub(super) text: String,
    parent: String,
    accepted: Option<String>,
    required: Vec<String>,
}

impl Transport {
    pub(super) async fn prepare_steer(&mut self, parent: String, text: String) -> Result<String> {
        let event = ResponsesClientEvent::Steer(ResponseSteerEvent {
            previous_response_id: parent.clone(),
            input: ResponseSteerInput::Text(text.clone()),
        });
        self.steer = Some(Steer {
            text,
            parent,
            accepted: None,
            required: vec![],
        });
        let data = crate::runtime::cpu(move || serde_json::to_string(&event)).await??;
        Ok(data)
    }
    pub(super) async fn successor(
        &mut self,
        e: &Value,
        has_parent: bool,
        c: &Control,
    ) -> Result<Option<String>> {
        ensure!(e["response"]["id"].is_string(), "Missing response ID");
        if let Some(s) = &self.steer {
            ensure!(
                s.accepted.is_some() && (has_parent || !s.required.is_empty()),
                "Unexpected steer successor"
            );
            ensure!(
                e["response"]
                    .get("previous_response_id")
                    .is_none_or(|id| id.is_null() || id == &s.parent),
                "Wrong successor parent"
            );
            let s = self.steer.take().unwrap();
            self.unrecorded.push(s.text.clone());
            c.emit(Event::Line(format!("↳ {}", s.text))).await;
            return Ok(Some(s.text));
        }
        Ok(None)
    }
    pub(super) fn accept_steer(&mut self, e: &Value) -> Result<()> {
        let s = self.steer.as_mut().context("Unexpected acceptance")?;
        ensure!(
            s.accepted.is_none() && e["steer"]["previous_response_id"] == s.parent,
            "Wrong steer parent"
        );
        s.accepted = Some(
            e["steer"]["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .context("Missing steer ID")?
                .to_owned(),
        );
        Ok(())
    }
    pub(super) async fn reject_steer(&mut self, e: &Value, c: &Control) -> Result<()> {
        let s = self.steer.as_ref().context("Unexpected steer rejection")?;
        ensure!(
            e["steer"]
                .get("previous_response_id")
                .is_none_or(|id| id == &s.parent)
                && s.accepted.as_ref().is_none_or(|id| e["steer"]["id"] == *id),
            "Wrong steer rejection"
        );
        let s = self.steer.take().unwrap();
        c.restore(s.text);
        c.emit(Event::Line("Steer rejected; queued for next step".into()))
            .await;
        Ok(())
    }
    pub(super) fn require_tools(
        &mut self,
        e: Value,
        active: bool,
        segments: &[Segment],
    ) -> Result<()> {
        let p: ResponseSteerPendingEvent = serde_json::from_value(e)?;
        let s = self.steer.as_mut().context("Unexpected pending steer")?;
        ensure!(
            s.accepted.as_ref() == Some(&p.steer.id)
                && s.parent == p.steer.previous_response_id
                && !active
                && !p.required_input.is_empty(),
            "Unexpected pending parent"
        );
        let parent = &segments
            .last()
            .context("Unexpected pending parent")?
            .response;
        for stub in p.required_input {
            use async_openai::types::responses::websocket::ResponseSteerRequiredInput;
            let ResponseSteerRequiredInput::FunctionCallOutput(call) = stub else {
                bail!("Unsupported tool result")
            };
            ensure!(
                parent["id"] == s.parent
                    && parent["output"].as_array().is_some_and(|items| items
                        .iter()
                        .any(|v| v["type"] == "function_call" && v["call_id"] == call.call_id))
                    && !s.required.contains(&call.call_id),
                "Unexpected required tool result"
            );
            s.required.push(call.call_id)
        }
        Ok(())
    }
    pub(super) fn check_parent(&self, e: &Value) -> Result<()> {
        if let Some(s) = &self.steer {
            ensure!(
                e["response"]["id"] == s.parent && s.required.is_empty(),
                "Unexpected steer terminal"
            );
        }
        Ok(())
    }
}

impl Steer {
    pub(super) fn continue_with(&self, body: &mut Value) -> Result<()> {
        // Even store=false can reference the hot socket's parent. Never resend the steer.
        let items = body["input"].as_array().context("Missing tool results")?;
        let mut results = vec![];
        for id in &self.required {
            results.push(
                items
                    .iter()
                    .rev()
                    .find(|v| v["type"] == "function_call_output" && v["call_id"] == *id)
                    .context("Required tool result unavailable")?
                    .clone(),
            );
        }
        ensure!(!results.is_empty(), "Missing pending stubs");
        body["input"] = Value::Array(results);
        body["previous_response_id"] = json!(self.parent);
        Ok(())
    }
}
