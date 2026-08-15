//! LLM transport. The chat runner builds an OpenAI-shaped chat-completions
//! body and hands it to the provider through the [`LlmProvider`] trait.
//!
//! The app talks to a single endpoint: the tokito-ai gateway, which is OpenAI
//! chat-completions shaped and does all upstream provider translation
//! server-side. There is only one provider impl — the OpenAI-compatible client
//! in [`openai_compat`] — pointed at the gateway base URL (or a dev override).

use crate::error::AppResult;
use futures::stream::BoxStream;
use serde_json::Value;
use std::sync::Arc;

pub mod common;
pub mod openai_compat;

mod types;
pub use types::{LlmRequest, LlmResponse, ProviderCaps, WebSearchOpts};

/// Extract `(prompt_tokens, completion_tokens)` from an OpenAI-shaped
/// response body. Returns `(0, 0)` for missing fields — callers that
/// care about billing fall back to estimation when this happens (the
/// runner's `call_llm_streamed` does, per the red-team #3 fix).
pub fn usage_tokens(resp: &Value) -> (i64, i64) {
    let usage = resp.get("usage");
    let prompt = usage
        .and_then(|u| u.get("prompt_tokens"))
        .and_then(|x| x.as_i64())
        .unwrap_or(0);
    let completion = usage
        .and_then(|u| u.get("completion_tokens"))
        .and_then(|x| x.as_i64())
        .unwrap_or(0);
    (prompt, completion)
}

/// A chat-completion provider. The gateway client translates the OpenAI-shaped
/// request body to the wire call, makes it, and returns the OpenAI-shaped
/// response the runner already knows how to parse.
#[async_trait::async_trait]
pub trait LlmProvider: Send + Sync {
    /// Diagnostic name — used in `tracing` + the data-flow audit event so the
    /// chat surface can show "Sent X KB to <name> (<model>)".
    fn name(&self) -> &'static str;

    /// Default model id this provider should use when the request body
    /// omits `model` (rare — callers usually fill it in).
    fn default_model(&self) -> &'static str;

    /// What this provider supports. Callers can probe before sending an
    /// unsupported field (e.g. don't bother passing `web_search` to a
    /// provider that doesn't have native search).
    fn caps(&self) -> ProviderCaps;

    /// Unary completion. Returns the OpenAI-shaped response body and any
    /// citations the provider surfaced. Pre-reserved token accounting
    /// belongs to the caller (`runner::metered_chat_completion`).
    async fn complete(&self, req: LlmRequest) -> AppResult<LlmResponse>;

    /// Streaming completion. Yields OpenAI-shaped streaming chunks — the
    /// runner's existing SSE parser consumes these unchanged.
    async fn stream(&self, req: LlmRequest) -> AppResult<BoxStream<'static, AppResult<Value>>>;
}

/// Build the gateway client from [`crate::config::LlmConfig`]. The base URL is
/// the tokito-ai gateway (or a dev override) and the app always speaks the
/// OpenAI-compatible chat-completions wire format to it.
pub fn build_provider(cfg: &crate::config::LlmConfig) -> Arc<dyn LlmProvider> {
    let base_url = if cfg.base_url.trim().is_empty() {
        openai_compat::DEFAULT_GATEWAY_BASE_URL.to_string()
    } else {
        cfg.base_url.clone()
    };
    Arc::new(openai_compat::OpenAiCompatProvider::new(
        cfg.api_key.clone(),
        base_url,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_provider_targets_gateway_openai_compat_client() {
        let cfg = crate::config::LlmConfig {
            api_key: "k".into(),
            base_url: "https://api.tokito.dev/v1".into(),
        };
        let provider = build_provider(&cfg);
        // Firecrawl web tools auto-attach only when the provider lacks native
        // web search — the gateway client must keep this false.
        assert!(!provider.caps().native_web_search);
        assert!(provider.caps().streaming);
        assert!(provider.caps().function_tools);
    }

    #[test]
    fn build_provider_falls_back_to_default_gateway_base_when_empty() {
        let cfg = crate::config::LlmConfig {
            api_key: String::new(),
            base_url: String::new(),
        };
        // Empty base URL resolves to the built-in gateway default without panic.
        let provider = build_provider(&cfg);
        assert!(!provider.caps().native_web_search);
    }
}
