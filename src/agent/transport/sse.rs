//! Only SSE data fields feed the Responses decoder. Never rescan a partial line.
//! The HTTP reader charges every byte, including comments, before passing it here.
#[derive(Default)]
pub(super) struct Events {
    partial: Vec<u8>,
    data: Vec<u8>,
    after_cr: bool,
    started: bool,
}

impl Events {
    pub(super) fn unfinished(&self) -> bool {
        !self.partial.is_empty() || !self.data.is_empty()
    }

    pub(super) fn next(&mut self, input: &mut &[u8]) -> anyhow::Result<Option<Vec<u8>>> {
        while !input.is_empty() {
            if std::mem::take(&mut self.after_cr) {
                *input = input.strip_prefix(b"\n").unwrap_or(input);
            }
            let Some(end) = memchr::memchr2(b'\r', b'\n', input) else {
                self.partial.extend_from_slice(input);
                *input = &[];
                break;
            };
            self.after_cr = input[end] == b'\r';
            let line = &input[..end];
            *input = &input[end + 1..];
            let line = if self.partial.is_empty() {
                line
            } else {
                self.partial.extend_from_slice(line);
                &self.partial[..]
            };
            let line = std::str::from_utf8(line)?;
            let line = if std::mem::replace(&mut self.started, true) {
                line
            } else {
                line.strip_prefix('\u{feff}').unwrap_or(line)
            };
            if line.is_empty() && !self.data.is_empty() {
                self.partial.clear();
                self.data.pop(); // SSE removes exactly one trailing LF.
                return Ok(Some(std::mem::take(&mut self.data)));
            }
            if let Some(value) = line
                .strip_prefix("data:")
                .map(|s| s.strip_prefix(' ').unwrap_or(s))
                .or_else(|| (line == "data").then_some(""))
            {
                self.data.extend_from_slice(value.as_bytes());
                self.data.push(b'\n');
            }
            self.partial.clear();
        }
        Ok(None)
    }
}

#[test]
fn split_fields_and_line_endings() {
    let stream = "\u{feff}data: α\r\n: ignored\rdata:  b\r\rdata\n\ndata: unfinished\n";
    for size in 1..=stream.len() {
        let mut events = Events::default();
        let mut data = vec![];
        for mut bytes in stream.as_bytes().chunks(size) {
            while let Some(d) = events.next(&mut bytes).expect("valid UTF-8 SSE chunk") {
                data.push(d);
            }
        }
        assert_eq!(data, ["α\n b".as_bytes(), b""]);
    }
}

#[test]
fn truncated_or_invalid_data_cannot_become_a_completed_event() {
    let mut events = Events::default();
    let mut data = &b"data: {\"type\":\"response.completed\"}\r\n"[..];
    assert!(
        events
            .next(&mut data)
            .expect("valid partial SSE frame")
            .is_none()
    );
    let mut invalid = &b"data: \xff\n\n"[..];
    assert!(events.next(&mut invalid).is_err());
}
