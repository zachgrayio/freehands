//! Offline editor operations. Do not fetch a model list or replay private history
//! just to populate a session picker.
use super::{Defaults, wire::Frame};
use crate::session::{self, Meta, Session};
use agent_client_protocol_schema::v1::{Error, ListSessionsRequest, SetSessionConfigOptionRequest};
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn auth_status(defaults: &Defaults) -> Frame {
    let settings = &defaults.settings;
    let state = match settings.plan(defaults.mode) {
        Ok(false) if settings.key.is_some() => "authenticated",
        Ok(true) if settings.home.join("auth.json").is_file() => "authenticated",
        Ok(_) => "unauthenticated",
        Err(_) => "unknown",
    };
    Ok(json!({"state":state}))
}

pub(super) fn list(home: &Path, request: ListSessionsRequest) -> Frame {
    const PAGE: usize = 50;
    if request.cwd.as_ref().is_some_and(|p| !p.is_absolute()) {
        return Err(Error::invalid_params());
    }
    let mut rows =
        session::inventory(home, request.cwd.as_deref()).map_err(|_| Error::internal_error())?;
    rows.retain(|row| row.cwd.is_absolute());
    let start = match request.cursor {
        None => 0,
        Some(cursor) => {
            rows.iter()
                .position(|row| row.id == cursor)
                .ok_or_else(Error::invalid_params)?
                + 1
        }
    };
    let mut sessions = Vec::new();
    for row in rows.iter().skip(start).take(PAGE) {
        let mut info = json!({"sessionId":row.id, "cwd":row.cwd});
        if !row.title.is_empty() {
            info["title"] = row.title.chars().take(256).collect::<String>().into();
        }
        if let Ok(ms) = i64::try_from(row.updated)
            && let Some(time) = chrono::DateTime::from_timestamp_millis(ms)
        {
            info["updatedAt"] = time.to_rfc3339().into();
        }
        sessions.push(info);
    }
    let mut page = json!({"sessions":sessions});
    if start + PAGE < rows.len() {
        page["nextCursor"] = rows[start + PAGE - 1].id.clone().into();
    }
    Ok(page)
}

const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];

fn selector<'a>(
    id: &str,
    name: &str,
    category: &str,
    current: &'a str,
    values: impl Iterator<Item = &'a str>,
) -> Value {
    let mut values = values.collect::<Vec<_>>();
    if !values.contains(&current) {
        values.push(current);
    }
    let options = values
        .into_iter()
        .map(|value| json!({"value":value,"name":value}))
        .collect::<Vec<_>>();
    json!({"id":id, "name":name, "category":category, "type":"select", "currentValue":current, "options":options})
}

pub(super) fn config(meta: &Meta) -> Value {
    let models = meta.model_choices();
    json!({"configOptions":[
        selector("model", "Model", "model", &meta.model, models.into_iter()),
        selector("effort", "Reasoning effort", "thought_level", &meta.effort, EFFORTS.into_iter())
    ]})
}

pub(super) fn configure(
    session: &mut Session,
    request: SetSessionConfigOptionRequest,
    cancel: &tokio_util::sync::CancellationToken,
) -> Frame {
    let value = request
        .value
        .as_value_id()
        .ok_or_else(Error::invalid_params)?
        .to_string();
    let mut meta = session.meta.clone();
    match request.config_id.0.as_ref() {
        "model" if meta.model == value || meta.model_choices().contains(&value.as_str()) => {
            meta.model = value
        }
        "effort" if meta.effort == value || EFFORTS.contains(&value.as_str()) => {
            meta.effort = value
        }
        _ => return Err(Error::invalid_params()),
    }
    // Only metadata changed. Do not overwrite user edits in transcript.json.
    crate::storage::atomic_checked(&session.dir.join("session.json"), &meta, Some(cancel))
        .map_err(|_| Error::internal_error())?;
    session.meta = meta;
    Ok(config(&session.meta))
}
