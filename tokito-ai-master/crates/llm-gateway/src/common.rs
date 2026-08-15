//! Shared helpers for translating OpenAI-shaped chat bodies across providers.
//!
//! Ported from the desktop app (`tokito/src/services/llm/common.rs`) so the
//! gateway performs the exact same request/response shaping that is proven
//! live in the app.

use serde_json::{json, Value};

/// Join a base URL and a path segment with exactly one `/` between them.
pub fn join_base_path(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// Pull a non-empty, trimmed `"model"` out of an OpenAI-shaped body.
pub fn model_from_body(body: &Value) -> Option<String> {
    body.get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Flatten an OpenAI message's `content` (string or content-part array) into a
/// single plain-text string.
pub fn message_text(message: &Value) -> String {
    let Some(content) = message.get("content") else {
        return String::new();
    };
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| {
            part.get("text")
                .and_then(|v| v.as_str())
                .or_else(|| part.get("content").and_then(|v| v.as_str()))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The OpenAI `function`-type tools carrying a usable `function.name`.
pub fn openai_function_tools(body: &Value) -> Vec<Value> {
    body.get("tools")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter(|tool| tool.get("type").and_then(|v| v.as_str()) == Some("function"))
        .filter(|tool| {
            tool.pointer("/function/name")
                .and_then(|v| v.as_str())
                .is_some()
        })
        .cloned()
        .collect()
}

/// Translate OpenAI `function` tools into Anthropic `tools` (name +
/// `input_schema` + optional description).
pub fn anthropic_tools_from_openai(body: &Value) -> Vec<Value> {
    openai_function_tools(body)
        .into_iter()
        .filter_map(|tool| {
            let function = tool.get("function")?;
            let name = function.get("name")?.as_str()?;
            let mut out = json!({
                "name": name,
                "input_schema": function
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
            });
            if let Some(description) = function.get("description").and_then(|v| v.as_str()) {
                out["description"] = Value::from(description);
            }
            Some(out)
        })
        .collect()
}

/// Find the first index of `needle` within `haystack` (SSE record framing).
pub fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
