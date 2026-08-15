//! Anthropic Messages API translation (`POST /v1/messages`).
//!
//! Ported verbatim in behaviour from the desktop app
//! (`tokito/src/services/llm/anthropic.rs`), which is proven live on
//! `claude-opus-5`. The gateway accepts OpenAI chat-completions requests,
//! translates them to Anthropic `/messages`, and translates the response
//! (unary JSON or SSE stream) back to OpenAI chat-completions shape.

use crate::common::{anthropic_tools_from_openai, find_subsequence, message_text, model_from_body};
use crate::error::GatewayError;
use futures::stream::{Stream, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Anthropic's `max_tokens` is mandatory, and on Claude 5-era models it caps
/// adaptive thinking + response text TOGETHER (thinking is on by default on
/// `claude-opus-5`) — so a small default risks truncated answers.
const ANTHROPIC_DEFAULT_MAX_TOKENS: i64 = 16_000;

/// Translate an OpenAI chat-completions request body into an Anthropic
/// `/messages` request body. Infallible — always yields a valid request.
pub fn openai_body_to_anthropic_request(openai: &Value) -> Value {
    let model = model_from_body(openai).unwrap_or_else(|| "claude-opus-5".into());
    let max_tokens = openai
        .get("max_tokens")
        .or_else(|| openai.get("max_completion_tokens"))
        .and_then(|v| v.as_i64())
        .unwrap_or(ANTHROPIC_DEFAULT_MAX_TOKENS);
    let temperature = openai.get("temperature").and_then(|v| v.as_f64());
    let mut system = Vec::new();
    let mut messages = Vec::new();
    for msg in openai
        .get("messages")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("user");
        if role == "system" {
            let text = message_text(msg);
            if !text.is_empty() {
                system.push(text);
            }
        } else {
            push_anthropic_message(&mut messages, msg);
        }
    }
    let mut request = json!({
        "model": model,
        "max_tokens": max_tokens,
        "messages": messages,
    });
    if !system.is_empty() {
        request["system"] = Value::from(system.join("\n\n"));
    }
    if let Some(t) = temperature {
        if !model_rejects_sampling_params(&model) {
            request["temperature"] = Value::from(t);
        }
    }
    let tools = anthropic_tools_from_openai(openai);
    if !tools.is_empty() {
        request["tools"] = Value::Array(tools);
    }
    if let Some(tc) = openai.get("tool_choice").and_then(translate_tool_choice) {
        request["tool_choice"] = tc;
    }
    request
}

/// Claude 4.7+ era models (`claude-opus-4-7`/`-4-8`/`-5`, `claude-sonnet-5`,
/// `claude-fable-5`, `claude-mythos-*`) reject `temperature`/`top_p`/`top_k`
/// with a 400; older models still accept them. Clients inject temperature
/// unconditionally, so this adapter is the choke point that keeps those
/// requests valid.
fn model_rejects_sampling_params(model: &str) -> bool {
    const REJECTING_PREFIXES: &[&str] = &[
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-opus-5",
        "claude-sonnet-5",
        "claude-fable-5",
        "claude-mythos",
    ];
    REJECTING_PREFIXES.iter().any(|p| model.starts_with(p))
}

/// OpenAI `tool_choice` → Anthropic shape. Clients send the OpenAI forms (bare
/// `"auto"`, `"required"`, `{"type":"function",...}`); an already-Anthropic
/// object (`{"type":"tool","name"}`) passes through byte-identical. `None`
/// omits the field (Anthropic defaults to auto).
fn translate_tool_choice(tc: &Value) -> Option<Value> {
    match tc {
        Value::String(s) => match s.as_str() {
            "auto" => Some(json!({ "type": "auto" })),
            "none" => Some(json!({ "type": "none" })),
            "required" | "any" => Some(json!({ "type": "any" })),
            _ => None,
        },
        Value::Object(obj) => match obj.get("type").and_then(|v| v.as_str()) {
            Some("function") => tc
                .pointer("/function/name")
                .and_then(|v| v.as_str())
                .map(|name| json!({ "type": "tool", "name": name })),
            // Already Anthropic-shaped — pass through byte-identical.
            _ => Some(tc.clone()),
        },
        _ => None,
    }
}

/// Claude 5-era safety classifiers decline some requests with a successful
/// HTTP 200 and `stop_reason: "refusal"` (content empty or partial). Surface
/// that as a loud upstream error instead of an empty "successful" turn.
pub fn check_refusal(raw: &Value) -> Result<(), GatewayError> {
    if raw.get("stop_reason").and_then(|v| v.as_str()) != Some("refusal") {
        return Ok(());
    }
    let category = raw
        .pointer("/stop_details/category")
        .and_then(|v| v.as_str())
        .unwrap_or("unspecified");
    let explanation = raw
        .pointer("/stop_details/explanation")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    Err(GatewayError::Upstream(format!(
        "anthropic declined the request (refusal, category: {category}) {explanation}"
    )))
}

fn push_anthropic_message(messages: &mut Vec<Value>, msg: &Value) {
    let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("user");
    let mapped_role = if role == "assistant" {
        "assistant"
    } else {
        "user"
    };
    let mut blocks = Vec::new();

    match role {
        "assistant" => {
            let text = message_text(msg);
            if !text.is_empty() {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            for call in msg
                .get("tool_calls")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
            {
                let id = call
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool_call");
                let name = call
                    .pointer("/function/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                let args_raw = call
                    .pointer("/function/arguments")
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}");
                let input = serde_json::from_str::<Value>(args_raw)
                    .unwrap_or_else(|_| json!({ "raw_arguments": args_raw }));
                blocks.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input,
                }));
            }
        }
        "tool" => {
            let id = msg
                .get("tool_call_id")
                .and_then(|v| v.as_str())
                .unwrap_or("tool_call");
            blocks.push(json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": message_text(msg),
            }));
        }
        _ => {
            let text = message_text(msg);
            if !text.is_empty() {
                blocks.push(json!({ "type": "text", "text": text }));
            }
        }
    }

    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut() {
        if last.get("role").and_then(|v| v.as_str()) == Some(mapped_role) {
            if let Some(content) = last.get_mut("content").and_then(|v| v.as_array_mut()) {
                content.extend(blocks);
                return;
            }
        }
    }
    messages.push(json!({
        "role": mapped_role,
        "content": blocks,
    }));
}

/// Translate a unary Anthropic `/messages` response into an OpenAI
/// chat-completions response body. `thinking` blocks are dropped so reasoning
/// never leaks into the user-facing text.
pub fn anthropic_body_to_openai(raw: &Value, request: &Value) -> Value {
    let model = request
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("claude-opus-5")
        .to_string();
    let mut content_parts = Vec::new();
    let mut tool_calls = Vec::new();
    for part in raw
        .get("content")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        match part.get("type").and_then(|v| v.as_str()) {
            Some("text") => {
                if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                    content_parts.push(text);
                }
            }
            Some("tool_use") => {
                let id = part
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool_use")
                    .to_string();
                let name = part
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = part.get("input").cloned().unwrap_or_else(|| json!({}));
                tool_calls.push(json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }));
            }
            // `thinking` / `redacted_thinking` blocks (Claude 5-era models think
            // by default) and any future block types are deliberately skipped —
            // reasoning must never leak into the user-facing text.
            _ => {}
        }
    }
    let mut message = json!({
        "role": "assistant",
        "content": content_parts.join(""),
    });
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    json!({
        "id": raw.get("id").cloned().unwrap_or(Value::Null),
        "object": "chat.completion",
        "model": raw.get("model").cloned().unwrap_or(Value::String(model)),
        "choices": [{
            "index": 0,
            "finish_reason": if message.get("tool_calls").is_some() {
                Value::from("tool_calls")
            } else {
                raw.get("stop_reason")
                    .and_then(|v| v.as_str())
                    .map(|r| Value::String(map_anthropic_stop_reason(r)))
                    .unwrap_or(Value::Null)
            },
            "message": message,
        }],
        "usage": {
            "prompt_tokens": raw.pointer("/usage/input_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
            "completion_tokens": raw.pointer("/usage/output_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
        }
    })
}

/// Translate the Anthropic SSE byte stream into a stream of OpenAI
/// chat-completions delta chunks (as JSON `Value`s). Errors — an Anthropic
/// `error` event, a mid-stream refusal, or a transport failure — surface as
/// `Err` items.
pub fn translate_anthropic_sse<S>(
    byte_stream: S,
) -> impl Stream<Item = Result<Value, GatewayError>> + Send + 'static
where
    S: Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Send + 'static,
{
    let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    // Anthropic content-block index → (sequential tool-call index, id, name).
    // Anthropic numbers ALL content blocks (text/thinking/tool_use share one
    // sequence), but the OpenAI delta contract indexes tool calls 0..N —
    // reusing block indexes makes an accumulator gap-fill empty tool calls,
    // whose empty ids Anthropic then rejects on the next turn.
    type ToolMeta = HashMap<usize, (usize, String, String)>;
    let tool_meta: std::sync::Arc<std::sync::Mutex<ToolMeta>> =
        std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
    byte_stream.flat_map(move |chunk_res| {
        let buf = buf.clone();
        let tool_meta = tool_meta.clone();
        let chunk = match chunk_res {
            Ok(b) => b,
            Err(e) => {
                return futures::stream::iter(vec![Err(GatewayError::Upstream(format!(
                    "anthropic stream transport error: {e}"
                )))]);
            }
        };
        let mut g = buf.lock().unwrap_or_else(|p| p.into_inner());
        g.extend_from_slice(&chunk);
        let mut out: Vec<Result<Value, GatewayError>> = Vec::new();
        while let Some(pos) = find_subsequence(&g, b"\n\n") {
            let record: Vec<u8> = g.drain(..pos + 2).collect();
            let record_str = match std::str::from_utf8(&record[..record.len().saturating_sub(2)]) {
                Ok(s) => s,
                Err(e) => {
                    out.push(Err(GatewayError::Upstream(format!(
                        "anthropic SSE non-utf8: {e}"
                    ))));
                    continue;
                }
            };
            let mut data_payload: Option<&str> = None;
            for line in record_str.lines() {
                let line = line.trim();
                if let Some(payload) = line.strip_prefix("data:") {
                    data_payload = Some(payload.trim());
                }
            }
            let Some(payload) = data_payload else {
                continue;
            };
            if payload.is_empty() {
                continue;
            }
            let event: Value = match serde_json::from_str(payload) {
                Ok(v) => v,
                Err(e) => {
                    out.push(Err(GatewayError::Upstream(format!(
                        "anthropic SSE parse failed: {e}"
                    ))));
                    continue;
                }
            };
            let event_type = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match event_type {
                "content_block_start" => {
                    if event
                        .pointer("/content_block/type")
                        .and_then(|v| v.as_str())
                        == Some("tool_use")
                    {
                        let index =
                            event.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                        let id = event
                            .pointer("/content_block/id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("tool_use")
                            .to_string();
                        let name = event
                            .pointer("/content_block/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let mut meta = tool_meta.lock().unwrap_or_else(|p| p.into_inner());
                        let tool_idx = meta.len();
                        meta.insert(index, (tool_idx, id.clone(), name.clone()));
                        drop(meta);
                        // Emit the header immediately so tool calls with an
                        // empty input `{}` (no input_json_delta events at all)
                        // still register with the accumulator.
                        out.push(Ok(json!({
                            "choices": [{
                                "delta": {
                                    "tool_calls": [{
                                        "index": tool_idx,
                                        "id": id,
                                        "type": "function",
                                        "function": { "name": name, "arguments": "" }
                                    }]
                                }
                            }]
                        })));
                    }
                }
                "content_block_delta" => {
                    let index = event.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let delta = event.get("delta").cloned().unwrap_or(Value::Null);
                    if delta.get("type").and_then(|v| v.as_str()) == Some("text_delta") {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                            if !text.is_empty() {
                                out.push(Ok(json!({
                                    "choices": [{ "delta": { "content": text } }]
                                })));
                            }
                        }
                    } else if delta.get("type").and_then(|v| v.as_str()) == Some("input_json_delta")
                    {
                        if let Some(partial) = delta.get("partial_json").and_then(|v| v.as_str()) {
                            let (tool_idx, id, name) = tool_meta
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .get(&index)
                                .cloned()
                                .unwrap_or_else(|| (0, "tool_use".into(), String::new()));
                            out.push(Ok(json!({
                                "choices": [{
                                    "delta": {
                                        "tool_calls": [{
                                            "index": tool_idx,
                                            "id": id,
                                            "type": "function",
                                            "function": {
                                                "name": name,
                                                "arguments": partial,
                                            }
                                        }]
                                    }
                                }]
                            })));
                        }
                    }
                }
                "message_delta" => {
                    let mut chunk = json!({ "choices": [{}] });
                    if let Some(reason) =
                        event.pointer("/delta/stop_reason").and_then(|v| v.as_str())
                    {
                        if reason == "refusal" {
                            // Safety classifiers declined mid-stream (HTTP 200) —
                            // end with a loud error, not a quiet truncated turn.
                            out.push(Err(GatewayError::Upstream(
                                "anthropic declined the request mid-stream (refusal)".into(),
                            )));
                            continue;
                        }
                        chunk["choices"][0]["finish_reason"] =
                            Value::String(map_anthropic_stop_reason(reason));
                    }
                    if let Some(usage) = event.get("usage") {
                        chunk["usage"] = json!({
                            "prompt_tokens": usage.get("input_tokens").cloned().unwrap_or(Value::from(0)),
                            "completion_tokens": usage.get("output_tokens").cloned().unwrap_or(Value::from(0)),
                        });
                    }
                    if chunk["choices"][0].as_object().is_some_and(|o| !o.is_empty())
                        || chunk.get("usage").is_some()
                    {
                        out.push(Ok(chunk));
                    }
                }
                "error" => {
                    let etype = event
                        .pointer("/error/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("error");
                    let msg = event
                        .pointer("/error/message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown error");
                    out.push(Err(GatewayError::Upstream(format!(
                        "anthropic stream error ({etype}): {msg}"
                    ))));
                }
                // message_start / content_block_stop / message_stop / ping, plus
                // thinking_delta & signature_delta (Claude 5-era models think by
                // default) are intentional no-ops — thinking content must never
                // leak into the text stream.
                _ => {}
            }
        }
        futures::stream::iter(out)
    })
}

fn map_anthropic_stop_reason(reason: &str) -> String {
    match reason {
        "tool_use" => "tool_calls".to_string(),
        "end_turn" => "stop".to_string(),
        "max_tokens" => "length".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    fn request_for(body: Value) -> Value {
        openai_body_to_anthropic_request(&body)
    }

    #[test]
    fn tool_choice_bare_auto_string_translates_to_anthropic_object() {
        let req = request_for(json!({
            "model": "claude-opus-5",
            "messages": [{"role": "user", "content": "hi"}],
            "tool_choice": "auto",
        }));
        assert_eq!(req["tool_choice"], json!({ "type": "auto" }));
    }

    #[test]
    fn tool_choice_required_and_none_strings_translate() {
        let req = request_for(json!({
            "model": "m", "messages": [], "tool_choice": "required",
        }));
        assert_eq!(req["tool_choice"], json!({ "type": "any" }));
        let req = request_for(json!({
            "model": "m", "messages": [], "tool_choice": "none",
        }));
        assert_eq!(req["tool_choice"], json!({ "type": "none" }));
    }

    #[test]
    fn tool_choice_openai_function_object_translates_to_tool_name() {
        let req = request_for(json!({
            "model": "m", "messages": [],
            "tool_choice": {"type": "function", "function": {"name": "book_flight"}},
        }));
        assert_eq!(
            req["tool_choice"],
            json!({ "type": "tool", "name": "book_flight" })
        );
    }

    /// An already-Anthropic-native object must survive translation
    /// byte-identical (structured tool-as-output depends on this).
    #[test]
    fn tool_choice_anthropic_native_object_passes_through_unchanged() {
        let native = json!({ "type": "tool", "name": "BomDistributorOffers" });
        let req = request_for(json!({
            "model": "m", "messages": [], "tool_choice": native,
        }));
        assert_eq!(req["tool_choice"], native);
    }

    #[test]
    fn sampling_params_stripped_for_claude_5_era_models() {
        for model in [
            "claude-opus-5",
            "claude-opus-4-7",
            "claude-opus-4-8",
            "claude-sonnet-5",
            "claude-fable-5",
            "claude-mythos-5",
        ] {
            let req = request_for(json!({
                "model": model,
                "temperature": 0.3,
                "messages": [{"role": "user", "content": "hi"}],
            }));
            assert!(req.get("temperature").is_none(), "{model}");
        }
    }

    #[test]
    fn sampling_params_preserved_for_legacy_models() {
        let req = request_for(json!({
            "model": "claude-sonnet-4-5",
            "temperature": 0.3,
            "messages": [{"role": "user", "content": "hi"}],
        }));
        assert_eq!(req["temperature"], json!(0.3));
    }

    #[test]
    fn max_tokens_defaults_to_16000_and_respects_explicit_value() {
        let req = request_for(json!({ "model": "m", "messages": [] }));
        assert_eq!(req["max_tokens"], json!(ANTHROPIC_DEFAULT_MAX_TOKENS));
        let req = request_for(json!({ "model": "m", "max_tokens": 512, "messages": [] }));
        assert_eq!(req["max_tokens"], json!(512));
    }

    #[test]
    fn system_messages_lift_to_top_level_and_roles_merge() {
        let req = request_for(json!({
            "model": "m",
            "messages": [
                {"role": "system", "content": "be terse"},
                {"role": "user", "content": "a"},
                {"role": "tool", "tool_call_id": "t1", "content": "result"},
            ],
        }));
        assert_eq!(req["system"], json!("be terse"));
        // user text + tool_result merge into ONE user turn (Anthropic rejects
        // consecutive same-role messages).
        let messages = req["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn unary_refusal_returns_upstream_error() {
        let raw = json!({
            "stop_reason": "refusal",
            "stop_details": {"category": "cyber", "explanation": "declined"},
            "content": [],
        });
        let err = check_refusal(&raw).expect_err("refusal must error");
        assert!(err.to_string().contains("cyber"), "{err}");
        assert!(check_refusal(&json!({"stop_reason": "end_turn"})).is_ok());
    }

    #[test]
    fn unary_response_normalizes_stop_reason_and_skips_thinking_blocks() {
        let raw = json!({
            "id": "msg_1",
            "model": "claude-opus-5",
            "stop_reason": "end_turn",
            "content": [
                {"type": "thinking", "thinking": "secret reasoning", "signature": "sig"},
                {"type": "text", "text": "answer"},
            ],
            "usage": {"input_tokens": 10, "output_tokens": 5},
        });
        let openai = anthropic_body_to_openai(&raw, &json!({"model": "claude-opus-5"}));
        assert_eq!(openai["choices"][0]["finish_reason"], json!("stop"));
        let text = openai["choices"][0]["message"]["content"].as_str().unwrap();
        assert_eq!(text, "answer");
        assert!(!text.contains("secret"), "thinking leaked into content");
        assert_eq!(openai["usage"]["prompt_tokens"], json!(10));
        assert_eq!(openai["usage"]["completion_tokens"], json!(5));
    }

    #[test]
    fn unary_tool_use_becomes_openai_tool_call_with_tool_calls_finish() {
        let raw = json!({
            "id": "msg_2",
            "model": "claude-opus-5",
            "stop_reason": "tool_use",
            "content": [
                {"type": "tool_use", "id": "tu_1", "name": "web_search", "input": {"q": "x"}},
            ],
            "usage": {"input_tokens": 3, "output_tokens": 4},
        });
        let openai = anthropic_body_to_openai(&raw, &json!({"model": "claude-opus-5"}));
        assert_eq!(openai["choices"][0]["finish_reason"], json!("tool_calls"));
        let call = &openai["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(call["function"]["name"], json!("web_search"));
        assert_eq!(call["id"], json!("tu_1"));
    }

    async fn collect_sse(records: &'static str) -> Vec<Result<Value, GatewayError>> {
        let stream = futures::stream::iter(vec![Ok::<_, reqwest::Error>(bytes::Bytes::from(
            records.as_bytes(),
        ))]);
        translate_anthropic_sse(stream).collect().await
    }

    #[tokio::test]
    async fn sse_translates_error_event_to_err() {
        let out = collect_sse(
            "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"busy\"}}\n\n",
        )
        .await;
        assert_eq!(out.len(), 1);
        let err = out[0].as_ref().expect_err("error event must surface");
        assert!(err.to_string().contains("overloaded_error"), "{err}");
    }

    #[tokio::test]
    async fn sse_skips_thinking_deltas_without_leaking_into_text() {
        let out = collect_sse(concat!(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hidden\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"visible\"}}\n\n",
        ))
        .await;
        let texts: Vec<String> = out
            .iter()
            .filter_map(|r| r.as_ref().ok())
            .filter_map(|v| {
                v.pointer("/choices/0/delta/content")
                    .and_then(|t| t.as_str())
                    .map(str::to_string)
            })
            .collect();
        assert_eq!(texts, vec!["visible"]);
    }

    #[tokio::test]
    async fn sse_refusal_in_message_delta_translates_to_err() {
        let out = collect_sse(
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"},\"usage\":{\"output_tokens\":3}}\n\n",
        )
        .await;
        assert_eq!(out.len(), 1);
        assert!(out[0].is_err(), "mid-stream refusal must surface as Err");
    }

    /// Anthropic numbers ALL content blocks in one sequence (text at 0,
    /// tool_use at 1, 2, …); the OpenAI delta contract indexes tool calls
    /// 0..N. Without remapping, an accumulator gap-fills empty tool calls whose
    /// empty ids Anthropic rejects on the next turn.
    #[tokio::test]
    async fn sse_tool_use_deltas_remap_block_indexes_to_sequential_tool_indexes() {
        let out = collect_sse(concat!(
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"web_search\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"query\\\":\"}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":3,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_2\",\"name\":\"get_selection\"}}\n\n",
        ))
        .await;
        let tool_chunks: Vec<&Value> = out
            .iter()
            .filter_map(|r| r.as_ref().ok())
            .filter(|v| v.pointer("/choices/0/delta/tool_calls").is_some())
            .collect();
        // Header for tu_1, args delta for tu_1, header for tu_2 — and the
        // zero-arg second call still registers via its header alone.
        assert_eq!(tool_chunks.len(), 3);
        let idx = |c: &Value| c.pointer("/choices/0/delta/tool_calls/0/index").cloned();
        assert_eq!(idx(tool_chunks[0]), Some(json!(0)), "block 2 → tool 0");
        assert_eq!(idx(tool_chunks[1]), Some(json!(0)));
        assert_eq!(idx(tool_chunks[2]), Some(json!(1)), "block 3 → tool 1");
        assert_eq!(
            tool_chunks[1].pointer("/choices/0/delta/tool_calls/0/function/name"),
            Some(&json!("web_search"))
        );
        assert_eq!(
            tool_chunks[2].pointer("/choices/0/delta/tool_calls/0/id"),
            Some(&json!("tu_2"))
        );
    }

    #[tokio::test]
    async fn sse_text_and_usage_pass_through_openai_shaped() {
        let out = collect_sse(concat!(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n",
        ))
        .await;
        let vals: Vec<&Value> = out.iter().filter_map(|r| r.as_ref().ok()).collect();
        assert_eq!(
            vals[0].pointer("/choices/0/delta/content"),
            Some(&json!("hello"))
        );
        let last = vals.last().unwrap();
        assert_eq!(last["choices"][0]["finish_reason"], json!("stop"));
        assert_eq!(last["usage"]["completion_tokens"], json!(7));
    }

    #[test]
    fn stop_reason_normalization() {
        assert_eq!(map_anthropic_stop_reason("tool_use"), "tool_calls");
        assert_eq!(map_anthropic_stop_reason("end_turn"), "stop");
        assert_eq!(map_anthropic_stop_reason("max_tokens"), "length");
        assert_eq!(map_anthropic_stop_reason("pause_turn"), "pause_turn");
    }
}
