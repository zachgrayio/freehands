//! ACP v1 reserves -32000 for authentication. Application errors use positive codes.
use crate::session::AccessError;
use agent_client_protocol_schema::v1::Error;
use serde_json::json;

pub(super) fn busy(sid: &str) -> Error {
    Error::new(
        1001,
        "Session is busy; wait for the current operation to finish",
    )
    .data(json!({"sessionId":sid}))
}

pub(super) fn capacity() -> Error {
    Error::new(1002, "Too many open sessions or pending requests")
}

pub(super) fn wrong_folder() -> Error {
    Error::new(-32602, "Session requires its original working directory")
}

pub(super) fn storage(sid: &str, error: &anyhow::Error) -> Error {
    match error.downcast_ref::<AccessError>() {
        Some(AccessError::Missing) => Error::session_not_found(sid.to_owned()),
        Some(AccessError::WrongFolder) => wrong_folder(),
        Some(AccessError::Locked) => {
            Error::new(1003, "Session open in another process; close it and retry")
                .data(json!({"sessionId":sid}))
        }
        None => Error::internal_error(),
    }
}

pub(super) fn validate_id(sid: &str) -> Result<(), Error> {
    if uuid::Uuid::parse_str(sid).is_ok_and(|id| id.to_string() == sid) {
        Ok(())
    } else {
        Err(Error::new(-32602, "Expected a full session UUID"))
    }
}
