//! Live provider smoke tests — `#[ignore]` so CI never spends credits.
//!
//! These exercise the gateway end to end against a real router bound to a
//! loopback port, driving actual upstream provider calls through the same
//! translation code the service uses. Run one explicitly with real creds, e.g.:
//!
//! ```text
//! TOKITO_TEST_ANTHROPIC_KEY=sk-ant-... \
//!   cargo test -p tokito-ai-llm-gateway --test live_smoke -- --ignored anthropic
//!
//! TOKITO_TEST_AZURE_KEY=... \
//!   cargo test -p tokito-ai-llm-gateway --test live_smoke -- --ignored azure
//! ```
//!
//! Overridable env (all optional except the key):
//! * `TOKITO_TEST_ANTHROPIC_KEY` / `TOKITO_TEST_ANTHROPIC_BASE` (default
//!   `https://api.anthropic.com/v1`) / `TOKITO_TEST_ANTHROPIC_MODEL`
//!   (default `claude-opus-5`).
//! * `TOKITO_TEST_AZURE_KEY` / `TOKITO_TEST_AZURE_BASE` (default
//!   `https://tokitoprod-resource.services.ai.azure.com/models`) /
//!   `TOKITO_TEST_AZURE_MODEL` (default `grok-4.3`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::routing::post;
use axum::Router;
use serde_json::{json, Value};
use tokito_ai_llm_gateway::{chat_completions, responses, GatewayConfig, GatewayState};

async fn spawn_gateway(base_url: String, api_key: String) -> String {
    let config = GatewayConfig {
        upstream_base_url: base_url.clone(),
        provider: tokito_ai_llm_gateway::Provider::detect_from_base_url(&base_url),
        upstream_api_key: api_key,
        gateway_api_key: None,
        cors_origins: vec![],
        connect_timeout: Duration::from_secs(15),
        read_timeout: Duration::from_secs(120),
    };
    let state = Arc::new(GatewayState::new(config).expect("build gateway state"));
    let app = Router::new()
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/responses", post(responses))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    format!("http://{addr}")
}

/// Drain an SSE response into the concatenated assistant text and the set of
/// tool-call names observed across `data:` chunks.
async fn drain_sse(resp: reqwest::Response) -> (String, Vec<String>) {
    let body = resp.text().await.expect("read sse body");
    let mut text = String::new();
    let mut tools = Vec::new();
    for line in body.lines() {
        let Some(payload) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let payload = payload.trim();
        if payload.is_empty() || payload == "[DONE]" {
            continue;
        }
        let Ok(chunk): Result<Value, _> = serde_json::from_str(payload) else {
            continue;
        };
        if let Some(t) = chunk
            .pointer("/choices/0/delta/content")
            .and_then(|v| v.as_str())
        {
            text.push_str(t);
        }
        if let Some(name) = chunk
            .pointer("/choices/0/delta/tool_calls/0/function/name")
            .and_then(|v| v.as_str())
        {
            if !name.is_empty() && !tools.contains(&name.to_string()) {
                tools.push(name.to_string());
            }
        }
    }
    (text, tools)
}

fn weather_tool() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "get_weather",
            "description": "Get the current weather for a city.",
            "parameters": {
                "type": "object",
                "properties": { "city": { "type": "string" } },
                "required": ["city"]
            }
        }
    })
}

#[tokio::test]
#[ignore = "hits the real Anthropic API; run explicitly with TOKITO_TEST_ANTHROPIC_KEY"]
async fn anthropic_tool_call_and_plain_stream() {
    let Ok(key) = std::env::var("TOKITO_TEST_ANTHROPIC_KEY") else {
        eprintln!("skipping: TOKITO_TEST_ANTHROPIC_KEY unset");
        return;
    };
    let base = std::env::var("TOKITO_TEST_ANTHROPIC_BASE")
        .unwrap_or_else(|_| "https://api.anthropic.com/v1".into());
    let model =
        std::env::var("TOKITO_TEST_ANTHROPIC_MODEL").unwrap_or_else(|_| "claude-opus-5".into());
    let origin = spawn_gateway(base, key).await;
    let client = reqwest::Client::new();

    // 1) Tool request (exercises tool_choice + streaming index remap).
    let resp = client
        .post(format!("{origin}/v1/chat/completions"))
        .json(&json!({
            "model": model,
            "stream": true,
            "tool_choice": "auto",
            "tools": [weather_tool()],
            "messages": [{ "role": "user", "content": "Use the get_weather tool for Tokyo." }],
        }))
        .send()
        .await
        .expect("tool request");
    assert!(resp.status().is_success(), "status: {}", resp.status());
    let (_text, tools) = drain_sse(resp).await;
    assert!(
        tools.iter().any(|t| t == "get_weather"),
        "expected a get_weather tool_call, saw {tools:?}"
    );

    // 2) Plain streamed text.
    let resp = client
        .post(format!("{origin}/v1/chat/completions"))
        .json(&json!({
            "model": model,
            "stream": true,
            "messages": [{ "role": "user", "content": "Reply with exactly: pong" }],
        }))
        .send()
        .await
        .expect("plain request");
    assert!(resp.status().is_success(), "status: {}", resp.status());
    let (text, _tools) = drain_sse(resp).await;
    assert!(!text.trim().is_empty(), "expected non-empty streamed text");
    eprintln!("anthropic plain stream => {text:?}");
}

#[tokio::test]
#[ignore = "hits the real Azure Foundry API; run explicitly with TOKITO_TEST_AZURE_KEY"]
async fn azure_text_and_tool_call() {
    let Ok(key) = std::env::var("TOKITO_TEST_AZURE_KEY") else {
        eprintln!("skipping: TOKITO_TEST_AZURE_KEY unset");
        return;
    };
    let base = std::env::var("TOKITO_TEST_AZURE_BASE")
        .unwrap_or_else(|_| "https://tokitoprod-resource.services.ai.azure.com/models".into());
    let model = std::env::var("TOKITO_TEST_AZURE_MODEL").unwrap_or_else(|_| "grok-4.3".into());
    let origin = spawn_gateway(base, key).await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!("{origin}/v1/chat/completions"))
        .json(&json!({
            "model": model,
            "stream": true,
            "tool_choice": "auto",
            "tools": [weather_tool()],
            "messages": [{ "role": "user", "content": "Use the get_weather tool for Paris, then say hi." }],
        }))
        .send()
        .await
        .expect("azure request");
    assert!(resp.status().is_success(), "status: {}", resp.status());
    let (text, tools) = drain_sse(resp).await;
    eprintln!("azure text => {text:?}; tools => {tools:?}");
    assert!(
        tools.iter().any(|t| t == "get_weather"),
        "expected a get_weather tool_call, saw {tools:?}"
    );
}
