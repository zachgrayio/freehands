//! Provider error strings can repeat arbitrary input, including entire images.
//! Derive diagnostics from known codes and status, never the raw response.
use serde_json::Value;

#[derive(Debug)]
pub(crate) struct ModelFailure {
    status: Option<u16>,
    pub(in crate::agent) overflow: bool,
    reason: &'static str,
}

impl ModelFailure {
    pub(super) fn new(status: Option<u16>, event: &Value, message: &str) -> Self {
        let overflow = crate::compaction::overflow(status, message);
        let reason = if overflow {
            "context_length_exceeded; reduce the input or compact the session"
        } else {
            [&event["error"], &event["response"]["error"], event]
                .into_iter()
                .find_map(|e| match e["code"].as_str()? {
                    "invalid_image"
                    | "invalid_image_url"
                    | "invalid_base64_image"
                    | "invalid_image_format"
                    | "unsupported_image_media_type"
                    | "image_parse_error"
                    | "image_too_large"
                    | "image_too_small"
                    | "failed_to_download_image" => {
                        Some("check the image format, size and URL or base64 data")
                    }
                    "insufficient_quota" => Some("insufficient quota"),
                    "rate_limit_exceeded" => Some("rate limit exceeded"),
                    "model_not_found" => Some("model not found or unavailable"),
                    "invalid_api_key" | "invalid_token" | "unauthorized" => {
                        Some("authentication failed")
                    }
                    _ => None,
                })
                .or_else(|| {
                    // Some providers send only a message. Match safe phrases,
                    // never forward any surrounding user or provider text.
                    let text = message.to_ascii_lowercase();
                    [
                        "invalid image",
                        "invalid base64",
                        "unsupported model",
                        "invalid max_output_tokens",
                        "too many tokens",
                        "Usage limit reached",
                        "rate limit exceeded",
                    ]
                    .into_iter()
                    .find(|known| text.contains(&known.to_ascii_lowercase()))
                })
                .unwrap_or(match status {
                    Some(400 | 422) => "check the request input and model settings",
                    Some(401) => "authentication failed",
                    Some(403) => "access denied",
                    Some(413) => "request too large",
                    Some(429) => "rate limit exceeded",
                    Some(500..=599) => "provider error",
                    _ => "provider did not complete the response",
                })
        };
        Self {
            status,
            reason,
            overflow,
        }
    }
}

impl std::fmt::Display for ModelFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Model request failed")?;
        if let Some(status) = self.status {
            write!(f, " (HTTP {status})")?;
        }
        write!(f, ": {}.", self.reason)
    }
}
impl std::error::Error for ModelFailure {}
