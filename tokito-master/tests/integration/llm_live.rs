//! Live smoke tests against the real tokito-ai gateway + Firecrawl endpoints.
//! Ignored by default — they spend real credits. Run manually with creds in
//! the env (base URL points at the gateway; a local gateway also works):
//!
//! ```sh
//! TOKITO_LLM_BASE_URL=https://api.tokito.dev/v1 \
//! TOKITO_LLM_API_KEY=<cloud-jwt-or-dev-key> \
//! TOKITO_FIRECRAWL_API_KEY=<fc-key> \
//! cargo test --test integration -- llm_live --ignored --nocapture
//! ```

use serde_json::{json, Value};
use tokito::config::{FirecrawlConfig, LlmConfig};
use tokito::services::llm::{build_provider, LlmRequest};

fn live_llm_cfg() -> Option<LlmConfig> {
    let base_url = std::env::var("TOKITO_LLM_BASE_URL").ok()?;
    let api_key = std::env::var("TOKITO_LLM_API_KEY").ok()?;
    Some(LlmConfig { api_key, base_url })
}

fn require<T>(v: Option<T>, what: &str) -> T {
    v.unwrap_or_else(|| panic!("{what} must be set for live smoke tests"))
}

/// Unary completion + function tool calling through the configured provider.
#[tokio::test]
#[ignore = "spends real API credits"]
async fn llm_live_tool_calling_round_trip() {
    let cfg = require(live_llm_cfg(), "TOKITO_LLM_BASE_URL / TOKITO_LLM_API_KEY");
    let provider = build_provider(&cfg);
    let body = json!({
        "model": std::env::var("TOKITO_AGENT_MODEL").unwrap_or_else(|_| provider.default_model().into()),
        "messages": [
            {"role": "user", "content": "Look up the pinout of the LM317 voltage regulator."}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the web.",
                "parameters": {
                    "type": "object",
                    "properties": {"query": {"type": "string"}},
                    "required": ["query"],
                    "additionalProperties": false
                }
            }
        }],
        "max_tokens": 2048
    });
    let resp = provider
        .complete(LlmRequest::new(body))
        .await
        .expect("live completion");
    let tool_name = resp
        .body
        .pointer("/choices/0/message/tool_calls/0/function/name")
        .and_then(Value::as_str);
    assert_eq!(
        tool_name,
        Some("web_search"),
        "model should call the offered tool; body: {}",
        resp.body
    );
    let args: Value = serde_json::from_str(
        resp.body
            .pointer("/choices/0/message/tool_calls/0/function/arguments")
            .and_then(Value::as_str)
            .expect("arguments string"),
    )
    .expect("tool-call arguments must be valid JSON");
    assert!(args.get("query").and_then(Value::as_str).is_some());
}

/// Streaming yields OpenAI-shaped deltas through the compat adapter.
#[tokio::test]
#[ignore = "spends real API credits"]
async fn llm_live_streaming_round_trip() {
    use futures::StreamExt;
    let cfg = require(live_llm_cfg(), "TOKITO_LLM_BASE_URL / TOKITO_LLM_API_KEY");
    let provider = build_provider(&cfg);
    let body = json!({
        "model": std::env::var("TOKITO_AGENT_MODEL").unwrap_or_else(|_| provider.default_model().into()),
        "messages": [{"role": "user", "content": "Reply with the single word OK."}],
        "max_tokens": 512
    });
    let mut stream = provider
        .stream(LlmRequest::new(body))
        .await
        .expect("live stream open");
    let mut text = String::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.expect("stream chunk");
        if let Some(delta) = chunk
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            text.push_str(delta);
        }
    }
    assert!(
        text.to_ascii_uppercase().contains("OK"),
        "streamed text: {text:?}"
    );
}

/// Structured output (json_schema response_format) through the provider.
#[tokio::test]
#[ignore = "spends real API credits"]
async fn llm_live_structured_output_round_trip() {
    let cfg = require(live_llm_cfg(), "TOKITO_LLM_BASE_URL / TOKITO_LLM_API_KEY");
    let provider = build_provider(&cfg);
    let schema = json!({
        "type": "object",
        "properties": {
            "part": {"type": "string"},
            "pin_count": {"type": "integer"}
        },
        "required": ["part", "pin_count"],
        "additionalProperties": false
    });
    let body = json!({
        "model": std::env::var("TOKITO_AGENT_MODEL").unwrap_or_else(|_| provider.default_model().into()),
        "messages": [{"role": "user", "content": "How many pins does an LM317 in TO-220 have? Use part name LM317."}],
        "max_tokens": 2048
    });
    let body =
        tokito::services::structured_out::enforce_structured_output(body, &schema, "PinCount");
    let resp = provider
        .complete(LlmRequest::new(body))
        .await
        .expect("live structured completion");
    let value = tokito::services::structured_out::extract_structured_response(&resp.body)
        .expect("schema-conformant response");
    assert_eq!(value["pin_count"], json!(3), "body: {value}");
}

/// Firecrawl v2 search + scrape wire correctness.
#[tokio::test]
#[ignore = "spends real Firecrawl credits"]
async fn firecrawl_live_search_and_scrape() {
    let cfg = FirecrawlConfig {
        api_key: require(
            std::env::var("TOKITO_FIRECRAWL_API_KEY").ok(),
            "TOKITO_FIRECRAWL_API_KEY",
        ),
        base_url: String::new(),
    };
    let http = reqwest::Client::new();
    let opts = tokito::services::firecrawl::SearchOpts {
        limit: Some(3),
        ..Default::default()
    };
    let results = tokito::services::firecrawl::search(&http, &cfg, "LM317 datasheet", &opts)
        .await
        .expect("live search");
    let hits = results.as_array().expect("results array");
    assert!(!hits.is_empty(), "no search hits");
    let url = hits[0]
        .get("url")
        .and_then(Value::as_str)
        .expect("hit has url");
    let markdown = tokito::services::firecrawl::scrape_markdown(&http, &cfg, url)
        .await
        .expect("live scrape");
    assert!(markdown.len() > 200, "markdown too short: {markdown:?}");
}

/// Full agent loop, live: the planner agent on the configured provider must
/// dispatch the Firecrawl `web_search`/`scrape_url` tools through the real
/// runner and finish with a research answer. Also needs
/// `TOKITO_RUN_DB_INTEGRATION=1` (embedded Postgres for token metering).
#[tokio::test]
#[ignore = "spends real API credits and starts embedded Postgres"]
async fn runner_live_planner_dispatches_firecrawl_tools() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokito::services::runner::{self, RunEvent, RunInput, ToolBudget};

    if !tokito::test_support::database_integration_tests_enabled() {
        eprintln!("skipped: set TOKITO_RUN_DB_INTEGRATION=1");
        return;
    }
    let llm_cfg = require(live_llm_cfg(), "TOKITO_LLM_BASE_URL / TOKITO_LLM_API_KEY");
    let fc_key = require(
        std::env::var("TOKITO_FIRECRAWL_API_KEY").ok(),
        "TOKITO_FIRECRAWL_API_KEY",
    );

    let pool = tokito::test_support::test_pool().await.expect("pool");
    let email = format!("live-{}@tokito.local", uuid::Uuid::new_v4().simple());
    let hash = bcrypt::hash("test-password-8chars", 4).expect("hash");
    let user = tokito::store::account::create_user(&pool, &email, &hash, Some("Live"))
        .await
        .expect("user");
    let auth = tokito::auth::AuthUser {
        user_id: user.id,
        email,
    };

    let model = std::env::var("TOKITO_AGENT_MODEL").unwrap_or_else(|_| "grok-4.3".into());
    let state = tokito::router::AppState {
        pool: pool.clone(),
        http: reqwest::Client::new(),
        jwt_secret: "live-test-jwt".into(),
        llm: Some(llm_cfg.clone()),
        firecrawl: Some(FirecrawlConfig {
            api_key: fc_key,
            base_url: String::new(),
        }),
        auth_attempts: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        agent: tokito::config::AgentLimits {
            max_iterations: 8,
            max_llm_tokens_per_run: 0,
            default_model: model,
            retry_on_content_modified: false,
            retry_on_content_modified_max: 2,
        },
        catalog: Arc::new(tokito_catalog::NullCatalog),
        llm_provider: build_provider(&llm_cfg),
    };

    let agent = tokito::services::planner_agent::planner_agent(false, false);
    let input = RunInput {
        messages: vec![json!({
            "role": "user",
            "content": "Research question only, no schematic changes: what are the three pins \
                        of an AMS1117-3.3 in SOT-223? Use web_search (and scrape_url if \
                        needed), then answer in one short sentence per pin."
        })],
        design_id: None,
        references: vec![],
        selection: None,
        budget: ToolBudget {
            max_wall_clock_ms: 180_000,
            ..ToolBudget::default()
        },
        cancel: Arc::new(AtomicBool::new(false)),
        preferred_model: None,
    };

    let mut rx = runner::run(&state, auth, &agent, input).await.expect("run");
    let mut web_search_results = 0usize;
    let mut final_text = String::new();
    let mut errors: Vec<String> = Vec::new();
    while let Some(event) = rx.recv().await {
        match event {
            RunEvent::ToolResult { name, result, .. } => {
                eprintln!("tool result: {name}");
                if name == "web_search" || name == "scrape_url" {
                    assert!(
                        result.get("error").is_none(),
                        "{name} returned tool error: {result}"
                    );
                    web_search_results += 1;
                }
            }
            RunEvent::AssistantTextDone { body, .. } => final_text = body,
            RunEvent::Error {
                error, recoverable, ..
            } if !recoverable => errors.push(error),
            RunEvent::Done { summary, .. } if final_text.is_empty() => final_text = summary,
            _ => {}
        }
    }
    assert!(errors.is_empty(), "run errors: {errors:?}");
    assert!(
        web_search_results >= 1,
        "planner never called the Firecrawl tools"
    );
    let lower = final_text.to_ascii_lowercase();
    assert!(
        lower.contains("3.3") || lower.contains("vout") || lower.contains("output"),
        "answer doesn't look like AMS1117 research: {final_text:?}"
    );
}
