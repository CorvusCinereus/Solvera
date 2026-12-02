// SPDX-FileCopyrightText: 2026 CorvusCinereus <kamenrider2024@163.com>
// SPDX-FileCopyrightText: 2026 Vik0919 <3284468288@qq.com>
// SPDX-FileCopyrightText: 2026 C2059196529 <2059196529@qq.com>
// SPDX-License-Identifier: GPL-3.0-only

//! Minimal Server-Sent Events decoder.
//!
//! The server sends one event per blank-line separated block. A network chunk
//! may split anywhere, including in the middle of a UTF-8 code point, so the
//! decoder only turns bytes into text after a complete `\n` terminated line is
//! available.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SseEvent {
    pub id: Option<String>,
    pub event: Option<String>,
    pub data: String,
}

#[derive(Debug, Default)]
pub struct SseDecoder {
    buffer: Vec<u8>,
    current: SseEvent,
}

impl SseDecoder {
    /// Feed a raw network chunk and return every event that is now complete.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(chunk);

        let mut events = Vec::new();
        while let Some(position) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=position).collect();
            // The newline itself is ASCII and is not part of the UTF-8 payload.
            let line = String::from_utf8_lossy(&line[..line.len() - 1]);
            self.line(line.trim_end_matches('\r'), &mut events);
        }

        events
    }

    /// Flush an event that was not followed by a final newline/blank line.
    #[allow(dead_code)]
    pub fn finish(&mut self) -> Option<SseEvent> {
        if !self.buffer.is_empty() {
            let line: Vec<u8> = std::mem::take(&mut self.buffer);
            let line = String::from_utf8_lossy(&line);

            let mut events = Vec::new();
            self.line(line.trim_end_matches('\r'), &mut events);

            if let Some(event) = events.pop() {
                return Some(event);
            }
        }

        if self.current.data.is_empty() && self.current.event.is_none() {
            return None;
        }

        let mut event = std::mem::take(&mut self.current);
        trim_trailing_newline(&mut event.data);
        Some(event)
    }

    fn line(&mut self, line: &str, events: &mut Vec<SseEvent>) {
        if line.is_empty() {
            if self.current.data.is_empty() && self.current.event.is_none() {
                return;
            }

            let mut event = std::mem::take(&mut self.current);
            trim_trailing_newline(&mut event.data);
            events.push(event);
            return;
        }

        // Lines starting with ':' are comments/heartbeats.
        if line.starts_with(':') {
            return;
        }

        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };

        match field {
            "id" => self.current.id = Some(value.to_string()),
            "event" => self.current.event = Some(value.to_string()),
            "data" => {
                self.current.data.push_str(value);
                self.current.data.push('\n');
            }
            // `retry` and unknown fields are intentionally ignored.
            _ => {}
        }
    }
}

fn trim_trailing_newline(data: &mut String) {
    if data.ends_with('\n') {
        data.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events_split_across_chunks() {
        let mut decoder = SseDecoder::default();

        assert!(
            decoder
                .push(b"id: 1\nevent: delta\ndata: {\"text\":\"")
                .is_empty()
        );
        let events = decoder.push("你好\"}\n\n".as_bytes());

        assert_eq!(
            events,
            vec![SseEvent {
                id: Some("1".to_string()),
                event: Some("delta".to_string()),
                data: "{\"text\":\"你好\"}".to_string(),
            }]
        );
    }

    #[test]
    fn parses_crlf_and_multiple_data_lines() {
        let mut decoder = SseDecoder::default();
        let events = decoder.push(b"id: 2\r\nevent: done\r\ndata: line-1\r\ndata: line-2\r\n\r\n");

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id.as_deref(), Some("2"));
        assert_eq!(events[0].event.as_deref(), Some("done"));
        assert_eq!(events[0].data, "line-1\nline-2");
    }

    #[test]
    fn flushes_trailing_event() {
        let mut decoder = SseDecoder::default();
        assert!(decoder.push(b"event: delta\ndata: hello").is_empty());

        assert_eq!(
            decoder.finish(),
            Some(SseEvent {
                id: None,
                event: Some("delta".to_string()),
                data: "hello".to_string(),
            })
        );
    }
}
