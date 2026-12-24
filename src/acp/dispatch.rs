//! Decode requests and move each session between idle and busy ownership.
use super::{
    Dispatcher, Finished, Lane,
    errors::{self, busy},
    management,
    session::{open, turn},
    wire::Frame,
};
use crate::{
    agent::Control,
    session::{self, AccessError},
};
use agent_client_protocol_schema::v1::{
    AuthStatusRequest, CancelNotification, CloseSessionRequest, DeleteSessionRequest, Error,
    InitializeRequest, ListSessionsRequest, LoadSessionRequest, NewSessionRequest, PromptRequest,
    RequestId, ResumeSessionRequest, SetSessionConfigOptionRequest, SetSessionTitleRequest,
};
use serde_json::{Value, json};

fn params<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|_| Error::invalid_params())
}
impl Dispatcher {
    pub(super) async fn receive(&mut self, frame: Frame) {
        let mut msg = match frame {
            Ok(m) if m["jsonrpc"] == "2.0" && m["method"].is_string() => m,
            Ok(_) => {
                return self
                    .out
                    .reply(RequestId::Null, Err(Error::invalid_request()))
                    .await;
            }
            Err(e) => return self.out.reply(RequestId::Null, Err(e)).await,
        };
        let args = msg["params"].take();
        if msg.get("id").is_none() {
            if msg["method"] == "session/cancel"
                && let Ok(cancel) = params::<CancelNotification>(args)
                && let Some(active) = self.busy.get(cancel.session_id.0.as_ref())
            {
                active.cancel();
            }
            return;
        }
        let Ok(id) = params::<RequestId>(msg["id"].take()) else {
            return self
                .out
                .reply(RequestId::Null, Err(Error::invalid_request()))
                .await;
        };
        let Some(method) = msg["method"].as_str() else {
            return self
                .out
                .reply(RequestId::Null, Err(Error::invalid_request()))
                .await;
        };
        let result = self.dispatch(id.clone(), method, args);
        if let Some(reply) = result.transpose() {
            self.out.reply(id, reply).await;
        }
    }
    fn dispatch(
        &mut self,
        id: RequestId,
        method: &str,
        args: Value,
    ) -> Result<Option<Value>, Error> {
        if method == "initialize" {
            let init: InitializeRequest = params(args)?;
            if self.initialized || init.protocol_version.as_u16() == 0 {
                return Err(Error::invalid_request());
            }
            self.initialized = true;
            if init
                .client_capabilities
                .session
                .and_then(|s| s.notices)
                .is_some()
            {
                self.notices = Some(Default::default());
            }
            return Ok(Some(
                json!({"protocolVersion":1,"agentInfo":{"name":"freehands","version":env!("CARGO_PKG_VERSION")},"authMethods":[],"agentCapabilities":{
                    "loadSession":true,"promptCapabilities":{"image":true,"embeddedContext":true,"audio":false},
                    "mcpCapabilities":{"http":true,"sse":false}, "auth":{"status":{}},
                    "sessionCapabilities":{"list":{},"resume":{},"close":{},"title":{},"delete":{}}
                }}),
            ));
        }
        if !self.initialized {
            return Err(Error::invalid_request());
        }
        match method {
            "auth/status" => {
                let _: AuthStatusRequest = params(args)?;
                let defaults = self.defaults.clone();
                self.background(id, None, move |_, _| management::auth_status(&defaults))?;
            }
            "session/list" => {
                let request: ListSessionsRequest = params(args)?;
                let home = self.defaults.settings.home.clone();
                self.background(id, None, move |_, _| management::list(&home, request))?;
            }
            "session/close" => {
                let request: CloseSessionRequest = params(args)?;
                let sid = request.session_id.to_string();
                // All duplicate closes wait for the same turn and MCP cleanup.
                if let Some(waiters) = self.closing.get_mut(&sid) {
                    if waiters.len() >= 64 {
                        return Err(errors::capacity());
                    }
                    waiters.push(id);
                } else if let Some(active) = self.busy.get(&sid) {
                    active.cancel();
                    self.closing.insert(sid, vec![id]);
                } else if let Some(agent) = self.ready.remove(&sid) {
                    self.closing.insert(sid.clone(), vec![id]);
                    self.release(sid, agent);
                } else {
                    return Ok(Some(json!({})));
                }
            }
            "session/delete" => {
                let request: DeleteSessionRequest = params(args)?;
                let sid = request.session_id.to_string();
                errors::validate_id(&sid)?;
                if self.ready.contains_key(&sid) || self.unavailable(&sid) {
                    return Err(busy(&sid));
                }
                let home = self.defaults.settings.home.clone();
                self.background(id, None, move |_, _| {
                    if let Err(e) = session::trash(&home, &sid)
                        && e.downcast_ref::<AccessError>() != Some(&AccessError::Missing)
                    {
                        return Err(errors::storage(&sid, &e));
                    }
                    Ok(json!({}))
                })?;
            }
            "session/set_title" => {
                let request: SetSessionTitleRequest = params(args)?;
                let title = request.title.trim().to_owned();
                if title.is_empty()
                    || title.chars().count() > 256
                    || title.chars().any(char::is_control)
                {
                    return Err(Error::invalid_params());
                }
                let sid = request.session_id.to_string();
                let home = self.defaults.settings.home.clone();
                errors::validate_id(&sid)?;
                self.background(id, Some(&sid), move |agent, cancel| {
                    match agent {
                        Some(agent) => agent.session.rename_checked(&title, Some(cancel)),
                        None => session::rename_checked(
                            &home,
                            &request.session_id.0,
                            &title,
                            Some(cancel),
                        ),
                    }
                    .map_err(|e| errors::storage(&request.session_id.0, &e))?;
                    Ok(json!({"title":title}))
                })?;
            }
            "session/set_config_option" => {
                let request: SetSessionConfigOptionRequest = params(args)?;
                let sid = request.session_id.to_string();
                self.background(id, Some(&sid), move |agent, cancel| {
                    let agent = agent
                        .ok_or_else(|| Error::session_not_found(request.session_id.clone()))?;
                    management::configure(&mut agent.session, request, cancel)
                })?;
            }
            "session/new" | "session/load" | "session/resume" => {
                self.start_session(id, method, args)?;
            }
            "session/prompt" => {
                let request: PromptRequest = params(args)?;
                let sid = request.session_id.0.as_ref();
                if self.unavailable(sid) {
                    return Err(busy(sid));
                }
                let mut lane = self
                    .ready
                    .remove(sid)
                    .ok_or_else(|| Error::session_not_found(request.session_id.clone()))?;
                let cancel = self.out.closed.child_token();
                self.busy.insert(sid.to_owned(), cancel.clone());
                let window = lane.context_window();
                let budget = lane.session.meta.working_budget(window).unwrap_or(window);
                let notices = self.notices.is_some();
                let updates = lane.runner().updates.observer(budget, notices);
                self.jobs.spawn(async move {
                    let control = Control::observed(cancel, updates);
                    let result = turn(&mut lane, request, &control, notices).await;
                    Finished {
                        id,
                        opening: None,
                        lane: Some(lane),
                        result,
                    }
                });
            }
            _ => return Err(Error::method_not_found()),
        }
        Ok(None)
    }

    // Metadata I/O must not block receipt of cancellation for another session.
    fn background(
        &mut self,
        id: RequestId,
        sid: Option<&str>,
        job: impl FnOnce(Option<&mut Lane>, &tokio_util::sync::CancellationToken) -> Frame
        + Send
        + 'static,
    ) -> Result<(), Error> {
        if self.jobs.len() >= 128 {
            return Err(errors::capacity());
        }
        if let Some(sid) = sid
            && self.unavailable(sid)
        {
            return Err(busy(sid));
        }
        let mut lane = sid.and_then(|sid| self.ready.remove(sid));
        let cancel = self.out.closed.child_token();
        let opening = sid.map(ToOwned::to_owned).filter(|_| lane.is_none());
        if let Some(sid) = sid {
            self.busy.insert(sid.to_owned(), cancel.clone());
        }
        self.jobs.spawn_blocking(move || {
            // A queued job can be cancelled up to its commit point. Never
            // drop a session lock while a metadata write is in progress.
            let result = if cancel.is_cancelled() {
                Err(Error::new(-32800, "Metadata request cancelled"))
            } else {
                match job(lane.as_mut(), &cancel) {
                    Err(_) if cancel.is_cancelled() => {
                        Err(Error::new(-32800, "Metadata request cancelled"))
                    }
                    result => result,
                }
            };
            Finished {
                id,
                lane,
                result,
                opening,
            }
        });
        Ok(())
    }

    fn unavailable(&self, sid: &str) -> bool {
        self.busy.contains_key(sid) || self.closing.contains_key(sid)
    }

    pub(super) fn release(&mut self, sid: String, agent: Lane) {
        if let Some(subscriptions) = &mut self.notices {
            subscriptions.detach(&sid);
        }
        self.releases.spawn(async move {
            super::release(std::iter::once(agent)).await;
            sid
        });
    }

    pub(super) async fn closed(&mut self, sid: &str) {
        if let Some(waiters) = self.closing.remove(sid) {
            for id in waiters {
                self.out.reply(id, Ok(json!({}))).await;
            }
        }
    }
    fn start_session(&mut self, id: RequestId, method: &str, args: Value) -> Result<(), Error> {
        let replay = method == "session/load";
        // Do not silently reuse a session with unsupported setup changes.
        if !args["systemPrompt"].is_null()
            || ["additionalDirectories", "configOptions"]
                .iter()
                .any(|key| {
                    !args[*key].is_null() && !args[*key].as_array().is_some_and(Vec::is_empty)
                })
        {
            return Err(Error::invalid_params());
        }
        let (cwd, servers, resume) = if method == "session/new" {
            let arg: NewSessionRequest = params(args)?;
            (arg.cwd, arg.mcp_servers, None)
        } else if replay {
            let arg: LoadSessionRequest = params(args)?;
            (arg.cwd, arg.mcp_servers, Some(arg.session_id.to_string()))
        } else {
            let arg: ResumeSessionRequest = params(args)?;
            (arg.cwd, arg.mcp_servers, Some(arg.session_id.to_string()))
        };
        let existing = if let Some(sid) = &resume {
            errors::validate_id(sid)?;
            if self.unavailable(sid) {
                return Err(busy(sid));
            }
            self.ready.remove(sid)
        } else {
            None
        };
        if existing.is_none() && self.ready.len() + self.jobs.len() + self.releases.len() >= 64 {
            return Err(errors::capacity());
        }
        let cancel = self.out.closed.child_token();
        if let Some(sid) = &resume {
            self.busy.insert(sid.clone(), cancel.clone());
        }
        let defaults = self.defaults.clone();
        let out = self.out.clone();
        self.jobs.spawn(async move {
            if let Some(agent) = existing {
                let result = if agent.session.meta.cwd != cwd {
                    Err(errors::wrong_folder())
                } else if !agent.runner().bindings.matches(servers) {
                    Err(Error::new(
                        -32602,
                        "MCP bindings changed; close the session before reopening it",
                    ))
                } else if replay {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => Err(Error::new(-32800, "Open cancelled")),
                        result=agent.runner().updates.replay(&agent.session.dir)=>result.map(|()| management::config(&agent.session.meta)),
                    }
                } else {
                    Ok(management::config(&agent.session.meta))
                };
                return Finished {
                    id,
                    opening: None,
                    lane: Some(agent),
                    result,
                };
            }
            let opening = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(Error::new(-32800, "Open cancelled")),
                result = open(defaults, cwd, servers, resume.clone(), replay, out) => result,
            };
            match opening {
                Ok(agent) => {
                    let mut result = management::config(&agent.session.meta);
                    if resume.is_none() {
                        result["sessionId"] = json!(agent.session.meta.id);
                    }
                    Finished {
                        id,
                        opening: None,
                        lane: Some(agent),
                        result: Ok(result),
                    }
                }
                Err(e) => Finished {
                    id,
                    opening: resume,
                    lane: None,
                    result: Err(e),
                },
            }
        });
        Ok(())
    }
}
