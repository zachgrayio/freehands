//! Validate the envelope, not the pixels. Never fetch URLs or decompress an
//! untrusted image just to open a session or accept a transcript edit.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;

#[derive(Debug)]
pub(super) struct InvalidImage;

impl std::fmt::Display for InvalidImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "Invalid transcript image: check the image URL, MIME type and nonempty base64 data.",
        )
    }
}
impl std::error::Error for InvalidImage {}

pub(crate) fn valid_data(mime: &str, data: &str) -> bool {
    let Ok(bytes) = STANDARD.decode(data) else {
        return false;
    };
    match mime {
        "image/png" => {
            bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
                && bytes.ends_with(b"IEND\xaeB`\x82")
        }
        "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9"),
        "image/gif" => {
            (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) && bytes.ends_with(b";")
        }
        "image/webp" => {
            bytes.starts_with(b"RIFF") && bytes.get(8..15) == Some(b"WEBPVP8") && bytes.len() >= 20
        }
        _ => false,
    }
}

fn valid_part(part: &Value) -> bool {
    if part["type"] != "input_image" {
        return true;
    }
    if part["image_url"].is_null() {
        return part["file_id"]
            .as_str()
            .is_some_and(|id| !id.trim().is_empty());
    }
    let Some(url) = part["image_url"].as_str() else {
        return false;
    };
    if let Some(data) = url.strip_prefix("data:") {
        return data
            .split_once(";base64,")
            .is_some_and(|(mime, payload)| valid_data(mime, payload));
    }
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .is_some_and(|rest| {
            !rest.is_empty()
                && !rest.starts_with(['/', '?', '#'])
                && !rest.contains(char::is_whitespace)
        })
}

pub(super) fn validate(items: &[Value]) -> Result<(), InvalidImage> {
    for item in items {
        if !valid_part(item) {
            return Err(InvalidImage);
        }
        for key in ["content", "output"] {
            if let Some(parts) = item[key].as_array()
                && !parts.iter().all(valid_part)
            {
                return Err(InvalidImage);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn image_parts_are_checked_without_opening_remote_references() {
        for part in [
            json!({"file_id":"file-123"}),
            json!({"image_url":"https://example.org/photo.jpg"}),
        ] {
            let mut image = part;
            image["type"] = json!("input_image");
            assert!(valid_part(&image));
        }
        for url in [
            "",
            "data:image/png;base64,?",
            "data:image/jpeg;base64,",
            "data:image/jpeg;base64,/9j/",
            "data:image/jpeg;base64,YWJj",
            "data:image/png,abc",
            "file:///private",
        ] {
            let image = json!({"type":"input_image","image_url":url});
            assert!(validate(&[json!({"content":[image]})]).is_err(), "{url}");
            assert!(
                validate(&[json!({"type":"function_call_output","output":[image]})]).is_err(),
                "{url}"
            );
        }
    }
}
