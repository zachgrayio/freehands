//! Optional SELF continuation. The local transcript is always complete. Neither
//! side of this single-use handshake (socket parent, history anchor) is persisted.
use super::{Request, Settings, Transport, websocket::IDLE_LIMIT};
use crate::{auth::BASE, session::Session};
use uuid::Uuid;

#[derive(Default)]
pub(super) enum Cache {
    #[default]
    Empty,
    Submitted([u8; 32]),
    Accepted {
        signature: [u8; 32],
        anchor: Uuid,
        through: usize,
        id: String,
    },
}

impl Transport {
    pub(super) fn select_input(&mut self, settings: &Settings, body: &mut Request) -> bool {
        // Every submission, even a summary or a steer, consumes the old parent.
        let previous = std::mem::take(&mut self.continuation);
        if !settings.self_continuation
            // Harbor meters requests through a loopback WebSocket proxy.
            || !(settings.base == BASE || reqwest::Url::parse(&settings.base).is_ok_and(|url| {
                matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            }))
            || self.pending()
            || !body.history.can_resume()
        {
            return false;
        }
        let current = body.signature();
        self.continuation = Cache::Submitted(current);
        let Cache::Accepted {
            signature,
            anchor,
            through,
            id,
        } = previous
        else {
            return false;
        };
        signature == current
            && self
                .socket
                .as_ref()
                .is_some_and(|(_, last)| last.elapsed() < IDLE_LIMIT)
            && self.completed.len() < 1024
            && body.history.resume(anchor, through, id)
    }

    pub(in crate::agent) fn reproducible(
        &self,
        output: &[serde_json::Value],
        tool: crate::shell::ToolMode,
    ) -> bool {
        let name = match tool {
            crate::shell::ToolMode::Bash => "bash",
            crate::shell::ToolMode::Ocaml => "ocaml",
        };
        matches!(self.continuation, Cache::Submitted(_))
            && output.iter().all(|v| match v["type"].as_str() {
                Some("message") => v["role"] == "assistant" && v["content"].is_array(),
                Some("function_call") => v["name"] == name && v["arguments"].is_string(),
                Some("reasoning") => v["encrypted_content"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()),
                _ => false,
            })
    }
    // Called only for an accepted, reproducible, unsteered local response.
    pub(in crate::agent) fn remember(&mut self, session: &mut Session, id: String) {
        if let Cache::Submitted(signature) = self.continuation
            && self.socket.is_some()
            && !self.pending()
        {
            self.continuation = Cache::Accepted {
                signature,
                anchor: session.mark_prefix(),
                through: session.items().len(),
                id,
            };
        }
    }
}
