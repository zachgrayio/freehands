//! Decode requests and move each session between idle and busy ownership.
use super::{
    Dispatcher, Finished,
    session::{open, turn},
    updates::Updates,
    wire::Frame,
};
use crate::agent::Control;
use agent_client_protocol_schema::v1::*;
use serde_json::{Value, json};

fn params<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|_| Error::invalid_params())
}
fn busy() -> Error {
    Error::new(-32000, "Session already busy")
}
impl Dispatcher {
    pub(super) fn receive(&mut self, frame: Frame) {
        let mut msg = match frame {
            Ok(m) if m["jsonrpc"] == "2.0" && m["method"].is_string() => m,
            Ok(_) => {
                return self
                    .out
                    .reply(RequestId::Null, Err(Error::invalid_request()));
            }
            Err(e) => return self.out.reply(RequestId::Null, Err(e)),
        };
        let args = msg["params"].take();
        if msg.get("id").is_none() {
            if msg["method"] == "session/cancel"
                && let Ok(cancel) = params::<CancelNotification>(args)
                && let Some(token) = self.busy.get(cancel.session_id.0.as_ref())
            {
                token.cancel();
            }
            return;
        }
        let Ok(id) = params::<RequestId>(msg["id"].take()) else {
            return self
                .out
                .reply(RequestId::Null, Err(Error::invalid_request()));
        };
        let result = self.dispatch(id.clone(), msg["method"].as_str().unwrap(), args);
        if let Some(reply) = result.transpose() {
            self.out.reply(id, reply);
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
            return Ok(Some(
                json!({"protocolVersion":1,"agentInfo":{"name":"freehand","version":env!("CARGO_PKG_VERSION")},"authMethods":[],"agentCapabilities":{
                    "loadSession":true,"promptCapabilities":{"image":true,"embeddedContext":true,"audio":false},
                    "mcpCapabilities":{"http":true,"sse":false}
                }}),
            ));
        }
        if !self.initialized {
            return Err(Error::invalid_request());
        }
        match method {
            "session/new" | "session/load" => {
                let (cwd, servers, resume) = if method == "session/new" {
                    let arg: NewSessionRequest = params(args)?;
                    (arg.cwd, arg.mcp_servers, None)
                } else {
                    let arg: LoadSessionRequest = params(args)?;
                    let sid = arg.session_id.to_string();
                    if self.busy.contains_key(&sid) || self.ready.contains_key(&sid) {
                        return Err(busy());
                    }
                    (arg.cwd, arg.mcp_servers, Some(sid))
                };
                if self.ready.len() + self.jobs.len() >= 64 {
                    return Err(Error::new(-32000, "Too many sessions"));
                }
                let defaults = self.defaults.clone();
                let out = self.out.clone();
                self.jobs.spawn(async move {
                    let load = resume.is_some();
                    match open(defaults, cwd, servers, resume, out).await {
                        Ok(agent) => {
                            let result = if load {
                                json!({})
                            } else {
                                json!({"sessionId":agent.session.meta.id})
                            };
                            Finished {
                                id,
                                lane: Some(agent),
                                result: Ok(result),
                            }
                        }
                        Err(e) => Finished {
                            id,
                            lane: None,
                            result: Err(e),
                        },
                    }
                });
            }
            "session/prompt" => {
                let request: PromptRequest = params(args)?;
                let sid = request.session_id.to_string();
                if self.busy.contains_key(&sid) {
                    return Err(busy());
                }
                let mut lane = self.ready.remove(&sid).ok_or_else(Error::invalid_params)?;
                let cancel = self.out.closed.child_token();
                self.busy.insert(sid.clone(), cancel.clone());
                let updates = Updates::new(self.out.clone(), sid);
                self.jobs.spawn(async move {
                    let control = Control::observed(cancel.clone(), move |event| {
                        let updates = updates.clone();
                        let cancel = cancel.clone();
                        async move {
                            if updates.event(event).await.is_err() {
                                cancel.cancel();
                            }
                        }
                    });
                    let result = turn(&mut lane, request, &control).await;
                    Finished {
                        id,
                        lane: Some(lane),
                        result,
                    }
                });
            }
            _ => return Err(Error::method_not_found()),
        }
        Ok(None)
    }
}
