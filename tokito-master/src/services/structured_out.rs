//! Structured-output normalization for the gateway (OpenAI `response_format`).
//!
//! Editor agents use `propose_*` tools — this module serves plan-emission
//! callers and tests that need a single JSON document back from the model.
//! The gateway is OpenAI chat-completions shaped, so there is a single path:
//! `response_format: { type: "json_schema", ... }` in, `choices[0].message
//! .content` out (with a defensive regex fallback).

use crate::error::{AppError, AppResult};
use serde_json::{json, Value};

/// Parse `{ ... }` from model output (handles ```json fences). Used as the
/// defensive fallback in [`extract_structured_response`] when the strict
/// json_schema content can't be parsed directly.
pub fn extract_llm_json_object(content: &str) -> AppResult<String> {
    let c = content.trim();
    if let Some(i) = c.find("```json") {
        let rest = &c[i + 7..];
        if let Some(j) = rest.find("```") {
            return Ok(rest[..j].trim().to_string());
        }
    }
    if let Some(i) = c.find("```") {
        let rest = &c[i + 3..];
        if let Some(j) = rest.find("```") {
            let mid = rest[..j].trim();
            if mid.starts_with('{') {
                return Ok(mid.to_string());
            }
        }
    }
    if let (Some(i), Some(j)) = (c.find('{'), c.rfind('}')) {
        if j >= i {
            return Ok(c[i..=j].to_string());
        }
    }
    Err(AppError::BadRequest(
        "model response did not contain JSON object".into(),
    ))
}

/// Mutate `body` so the gateway constrains its response to `schema` via the
/// OpenAI `response_format: json_schema` mode.
pub fn enforce_structured_output(mut body: Value, schema: &Value, schema_name: &str) -> Value {
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "response_format".to_string(),
            json!({
                "type": "json_schema",
                "json_schema": {
                    "name": schema_name,
                    "schema": schema,
                    "strict": true,
                }
            }),
        );
    }
    body
}

/// Extract a single JSON value from a gateway response.
pub fn extract_structured_response(resp: &Value) -> AppResult<Value> {
    match try_parse_message_content(resp) {
        Ok(value) => Ok(value),
        Err(primary_err) => {
            let content = resp
                .pointer("/choices/0/message/content")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if content.is_empty() {
                return Err(primary_err);
            }
            let raw = extract_llm_json_object(content).map_err(|fallback_err| {
                AppError::Upstream(format!(
                    "structured-output extraction failed ({primary_err}); regex fallback also failed ({fallback_err})"
                ))
            })?;
            let value: Value = serde_json::from_str(&raw).map_err(|e| {
                AppError::Upstream(format!(
                    "structured-output regex fallback produced non-JSON: {e}"
                ))
            })?;
            tracing::warn!(
                error = %primary_err,
                "structured-output primary path failed; recovered via legacy regex extractor"
            );
            Ok(value)
        }
    }
}

fn try_parse_message_content(resp: &Value) -> AppResult<Value> {
    let content = resp
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            AppError::Upstream("structured response missing choices[0].message.content".into())
        })?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(AppError::Upstream(
            "structured response content was empty".into(),
        ));
    }
    serde_json::from_str::<Value>(trimmed).map_err(|e| {
        AppError::Upstream(format!(
            "structured response content did not parse as JSON: {e}"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "queries": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["queries"],
            "additionalProperties": false
        })
    }

    fn sample_body() -> Value {
        json!({
            "model": "claude-opus-5",
            "messages": [{"role": "user", "content": "hi"}],
            "temperature": 0.2,
        })
    }

    #[test]
    fn body_carries_response_format_json_schema() {
        let body = enforce_structured_output(sample_body(), &sample_schema(), "BuildPlan");
        let rf = body.get("response_format").expect("response_format");
        assert_eq!(rf.get("type").and_then(|v| v.as_str()), Some("json_schema"));
        assert_eq!(
            rf.pointer("/json_schema/name").and_then(|v| v.as_str()),
            Some("BuildPlan")
        );
    }

    #[test]
    fn extract_message_content_parses_json() {
        let resp = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "{\"queries\":[\"foo\",\"bar\"]}"
                }
            }]
        });
        let value = extract_structured_response(&resp).expect("extract");
        assert_eq!(
            value.pointer("/queries/0").and_then(|v| v.as_str()),
            Some("foo")
        );
    }

    #[test]
    fn extract_falls_back_to_regex_when_content_is_fenced() {
        let resp = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Here you go:\n```json\n{\"queries\":[\"x\"]}\n```\nThanks."
                }
            }]
        });
        let value = extract_structured_response(&resp).expect("extract");
        assert_eq!(
            value.pointer("/queries/0").and_then(|v| v.as_str()),
            Some("x")
        );
    }

    #[test]
    fn extract_llm_json_object_handles_fenced_block() {
        let s = "intro\n```json\n{\"a\":1}\n```\noutro";
        assert_eq!(extract_llm_json_object(s).unwrap(), "{\"a\":1}");
    }

    #[test]
    fn extract_llm_json_object_handles_bare_object() {
        assert_eq!(
            extract_llm_json_object("noise {\"k\":2} trailing").unwrap(),
            "{\"k\":2}"
        );
    }
}
