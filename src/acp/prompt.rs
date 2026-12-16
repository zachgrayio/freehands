use agent_client_protocol_schema::v1::{ContentBlock, EmbeddedResourceResource as Resource, Error};
use base64::{Engine, engine::general_purpose::STANDARD};

#[derive(Default)]
pub(super) struct Prompt {
    pub text: String,
    pub images: Vec<String>,
}

impl Prompt {
    pub fn parse(blocks: Vec<ContentBlock>) -> Result<Self, Error> {
        let mut prompt = Self::default();
        let mut lines = Vec::new();
        for block in blocks {
            match block {
                ContentBlock::Text(t) => lines.push(t.text),
                ContentBlock::ResourceLink(link) => {
                    lines.push(format!("{} ({})", link.name, link.uri))
                }
                ContentBlock::Image(image) => prompt.image(&image.mime_type, &image.data)?,
                ContentBlock::Resource(r) => match r.resource {
                    Resource::TextResourceContents(t) => {
                        lines.push(format!("{}:\n{}", t.uri, t.text))
                    }
                    Resource::BlobResourceContents(b) => {
                        let mime = b.mime_type.as_deref().unwrap_or("");
                        if mime.starts_with("image/") {
                            prompt.image(mime, &b.blob)?;
                        } else {
                            let data = STANDARD
                                .decode(b.blob)
                                .map_err(|_| Error::invalid_params())?;
                            let text =
                                String::from_utf8(data).map_err(|_| Error::invalid_params())?;
                            if text.contains('\0') {
                                return Err(Error::invalid_params());
                            }
                            lines.push(format!("{}:\n{text}", b.uri));
                        }
                    }
                    _ => return Err(Error::invalid_params()),
                },
                _ => return Err(Error::invalid_params()),
            }
        }
        prompt.text = if let [only] = lines.as_mut_slice() {
            std::mem::take(only)
        } else {
            lines.join("\n")
        };
        if prompt.text.trim().is_empty() && prompt.images.is_empty() {
            return Err(Error::invalid_params());
        }
        Ok(prompt)
    }
    fn image(&mut self, mime: &str, data: &str) -> Result<(), Error> {
        if self.images.len() >= 8 {
            return Err(Error::invalid_params());
        }
        let bytes = STANDARD.decode(data).map_err(|_| Error::invalid_params())?;
        let valid = match mime {
            "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "image/jpeg" => bytes.starts_with(b"\xff\xd8\xff"),
            "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
            "image/webp" => bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP"),
            _ => false,
        };
        if !valid {
            return Err(Error::invalid_params());
        }
        self.images.push(format!("data:{mime};base64,{data}"));
        Ok(())
    }
}
