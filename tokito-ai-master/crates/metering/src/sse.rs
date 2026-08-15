//! Incremental SSE usage scanner.
//!
//! An SSE response is a sequence of `data: <json>` lines. We want the token
//! usage that appears near the end of a stream *without* buffering the whole
//! body or delaying any chunk: bytes flow straight through to the client while
//! a copy is fed to [`SseUsageScanner::push`], which maintains a small line
//! buffer so a `data:` line split across chunk boundaries is still parsed.
//!
//! Two upstream shapes are handled:
//!
//! * **Chat Completions** streams — usage rides a late chunk only when the
//!   client asked for it (`stream_options.include_usage`). We read
//!   `usage.prompt_tokens` / `usage.completion_tokens` wherever it appears.
//! * **Responses API** streams — each `data:` line is an event object; the
//!   `response.completed` event carries `response.usage.input_tokens` /
//!   `output_tokens`.
//!
//! The scanner records the *last* usage it sees (streams may emit usage once,
//! at the end). Call [`SseUsageScanner::finish`] after the stream ends to read
//! it back.

/// Which upstream API produced the stream — selects the usage JSON shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiKind {
    /// `/v1/chat/completions`: `usage.prompt_tokens` / `usage.completion_tokens`.
    ChatCompletions,
    /// `/v1/responses`: `response.completed` -> `response.usage.input_tokens` /
    /// `output_tokens`.
    Responses,
}

/// Extracted token usage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
}

/// Scans SSE bytes for token usage, carrying a partial-line buffer across
/// `push` calls.
pub struct SseUsageScanner {
    kind: ApiKind,
    /// Bytes of an as-yet-incomplete line.
    buf: Vec<u8>,
    /// Last usage observed, if any.
    usage: Option<Usage>,
}

impl SseUsageScanner {
    pub fn new(kind: ApiKind) -> Self {
        Self {
            kind,
            buf: Vec::new(),
            usage: None,
        }
    }

    /// Feed a chunk of raw response bytes. Complete lines (terminated by `\n`)
    /// are parsed; a trailing partial line is retained for the next call.
    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
        // Process every complete line, leaving the remainder in `buf`.
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            // Strip the trailing '\n' (and any '\r').
            let line = &line[..line.len() - 1];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            self.scan_line(line);
        }
    }

    /// Flush any buffered final line (streams often omit a trailing newline)
    /// and return the last usage observed.
    pub fn finish(mut self) -> Option<Usage> {
        if !self.buf.is_empty() {
            let line = std::mem::take(&mut self.buf);
            let line = line.strip_suffix(b"\r").unwrap_or(&line).to_vec();
            self.scan_line(&line);
        }
        self.usage
    }

    fn scan_line(&mut self, line: &[u8]) {
        // Only `data:` lines carry payloads.
        let Some(rest) = strip_data_prefix(line) else {
            return;
        };
        let rest = rest.trim_ascii();
        if rest.is_empty() || rest == b"[DONE]" {
            return;
        }
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(rest) else {
            // Non-JSON data line (e.g. a keep-alive comment slipped through).
            return;
        };
        if let Some(usage) = extract_usage(self.kind, &json) {
            self.usage = Some(usage);
        }
    }
}

/// Strip a leading `data:` (with optional following space) from a line.
fn strip_data_prefix(line: &[u8]) -> Option<&[u8]> {
    let rest = line.strip_prefix(b"data:")?;
    Some(rest.strip_prefix(b" ").unwrap_or(rest))
}

/// Pull usage out of one parsed SSE JSON payload according to the API shape.
fn extract_usage(kind: ApiKind, json: &serde_json::Value) -> Option<Usage> {
    match kind {
        ApiKind::ChatCompletions => {
            let usage = json.get("usage")?;
            if usage.is_null() {
                return None;
            }
            Some(Usage {
                prompt_tokens: usage
                    .get("prompt_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                completion_tokens: usage
                    .get("completion_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
            })
        }
        ApiKind::Responses => {
            // Usage lives on the `response.completed` event's response object.
            if json.get("type").and_then(|v| v.as_str()) != Some("response.completed") {
                return None;
            }
            let usage = json.get("response")?.get("usage")?;
            if usage.is_null() {
                return None;
            }
            Some(Usage {
                prompt_tokens: usage
                    .get("input_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                completion_tokens: usage
                    .get("output_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
            })
        }
    }
}

/// Parse usage from a *non-streaming* JSON response body.
pub fn usage_from_json_body(kind: ApiKind, body: &[u8]) -> Option<Usage> {
    let json: serde_json::Value = serde_json::from_slice(body).ok()?;
    match kind {
        ApiKind::ChatCompletions => {
            let usage = json.get("usage")?;
            Some(Usage {
                prompt_tokens: usage
                    .get("prompt_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                completion_tokens: usage
                    .get("completion_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
            })
        }
        ApiKind::Responses => {
            let usage = json.get("usage")?;
            Some(Usage {
                prompt_tokens: usage
                    .get("input_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
                completion_tokens: usage
                    .get("output_tokens")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_stream_usage_in_final_chunk() {
        let mut s = SseUsageScanner::new(ApiKind::ChatCompletions);
        s.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n");
        s.push(
            b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7}}\n\n",
        );
        s.push(b"data: [DONE]\n\n");
        assert_eq!(
            s.finish(),
            Some(Usage {
                prompt_tokens: 11,
                completion_tokens: 7
            })
        );
    }

    #[test]
    fn chat_stream_usage_split_across_chunk_boundary() {
        let mut s = SseUsageScanner::new(ApiKind::ChatCompletions);
        // The usage line arrives in three fragments, mid-token and mid-number.
        s.push(b"data: {\"choices\":[],\"usage\":{\"prompt_to");
        s.push(b"kens\":123,\"completion_tok");
        s.push(b"ens\":45}}\n");
        assert_eq!(
            s.finish(),
            Some(Usage {
                prompt_tokens: 123,
                completion_tokens: 45
            })
        );
    }

    #[test]
    fn chat_stream_without_usage_records_nothing() {
        let mut s = SseUsageScanner::new(ApiKind::ChatCompletions);
        s.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n");
        s.push(b"data: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n");
        s.push(b"data: [DONE]\n\n");
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn responses_completed_event_carries_usage() {
        let mut s = SseUsageScanner::new(ApiKind::Responses);
        s.push(b"event: response.output_text.delta\n");
        s.push(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n");
        s.push(b"event: response.completed\n");
        s.push(
            b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":30,\"output_tokens\":12}}}\n\n",
        );
        assert_eq!(
            s.finish(),
            Some(Usage {
                prompt_tokens: 30,
                completion_tokens: 12
            })
        );
    }

    #[test]
    fn responses_completed_split_across_boundary() {
        let mut s = SseUsageScanner::new(ApiKind::Responses);
        s.push(b"data: {\"type\":\"response.comple");
        s.push(b"ted\",\"response\":{\"usage\":{\"input_tokens\":8,\"out");
        s.push(b"put_tokens\":4}}}\n\n");
        assert_eq!(
            s.finish(),
            Some(Usage {
                prompt_tokens: 8,
                completion_tokens: 4
            })
        );
    }

    #[test]
    fn responses_ignores_non_completed_events() {
        let mut s = SseUsageScanner::new(ApiKind::Responses);
        s.push(b"data: {\"type\":\"response.created\",\"response\":{\"usage\":null}}\n\n");
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn no_trailing_newline_is_flushed_on_finish() {
        let mut s = SseUsageScanner::new(ApiKind::ChatCompletions);
        // No terminating newline at all.
        s.push(b"data: {\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2}}");
        assert_eq!(
            s.finish(),
            Some(Usage {
                prompt_tokens: 1,
                completion_tokens: 2
            })
        );
    }

    #[test]
    fn crlf_line_endings_handled() {
        let mut s = SseUsageScanner::new(ApiKind::ChatCompletions);
        s.push(b"data: {\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":6}}\r\n\r\n");
        assert_eq!(
            s.finish(),
            Some(Usage {
                prompt_tokens: 5,
                completion_tokens: 6
            })
        );
    }

    #[test]
    fn non_streaming_chat_body() {
        let body = br#"{"usage":{"prompt_tokens":9,"completion_tokens":3}}"#;
        assert_eq!(
            usage_from_json_body(ApiKind::ChatCompletions, body),
            Some(Usage {
                prompt_tokens: 9,
                completion_tokens: 3
            })
        );
    }

    #[test]
    fn non_streaming_responses_body() {
        let body = br#"{"usage":{"input_tokens":40,"output_tokens":10}}"#;
        assert_eq!(
            usage_from_json_body(ApiKind::Responses, body),
            Some(Usage {
                prompt_tokens: 40,
                completion_tokens: 10
            })
        );
    }
}
