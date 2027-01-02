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
        "image/jpeg" => jpeg_envelope(&bytes),
        "image/gif" => {
            (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) && bytes.ends_with(b";")
        }
        "image/webp" => {
            bytes.starts_with(b"RIFF") && bytes.get(8..15) == Some(b"WEBPVP8") && bytes.len() >= 20
        }
        _ => false,
    }
}

// Cameras can append padding, gain maps or video after the primary JPEG.
// Walk length-prefixed segments so an EXIF thumbnail's EOI cannot stand in
// for a truncated main image. Scan bytes are opaque except for FF markers.
fn jpeg_envelope(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"\xff\xd8\xff") {
        return false;
    }
    let mut i = 2;
    let mut scan = false;
    while i < bytes.len() {
        if scan {
            let Some(skip) = bytes[i..].iter().position(|&b| b == 0xff) else {
                return false;
            };
            i += skip;
        } else if bytes[i] != 0xff {
            return false;
        }
        while bytes.get(i) == Some(&0xff) {
            i += 1;
        }
        let Some(&marker) = bytes.get(i) else {
            return false;
        };
        i += 1;
        match marker {
            0xd9 => return scan,
            0x00 | 0xd0..=0xd7 if scan => continue, // stuffed FF or restart
            0x01 => continue,                       // TEM
            0x00 | 0xd0..=0xd8 => return false,
            _ => {
                let Some(&[hi, lo]) = bytes.get(i..i + 2) else {
                    return false;
                };
                let len = usize::from(u16::from_be_bytes([hi, lo]));
                if len < 2 || len > bytes.len() - i {
                    return false;
                }
                i += len;
                scan |= marker == 0xda;
            }
        }
    }
    false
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
    fn jpeg_trailers_follow_the_primary_end_marker() {
        // An APP1 segment containing a thumbnail, then a scan with stuffed FF.
        let scan =
            b"\xff\xd8\xff\xe1\0\x06\xff\xd8\xff\xd9\xff\xda\0\x08\x01\x01\0\0\x3f\0\xff\0\xd9";
        let valid =
            |tail: &[u8]| valid_data("image/jpeg", &STANDARD.encode([&scan[..], tail].concat()));
        assert!(!valid(b""));
        assert!(!valid(b"\xff"));
        assert!(valid(b"\xff\xd9"));
        assert!(valid(b"\xff\xd9\0\0"));
        assert!(valid(b"\xff\xd9\0\0\0\x18ftypmp42"));
        assert!(valid(
            b"\xff\xd0\xff\xc4\0\x04\xff\xd9\xff\xda\0\x02\xff\xd9\0"
        ));
        assert!(!valid(b"\xff\xc4\0\x05\xff\xd9"));
        assert!(!valid(b"\xff\xc4\0\x01\xff\xd9"));
    }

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
