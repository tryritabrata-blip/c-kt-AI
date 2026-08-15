use crate::provider::Provider;
use std::time::Duration;

/// Runtime configuration for the upstream LLM proxy.
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    /// Upstream base URL, e.g. `https://api.x.ai/v1`,
    /// `https://api.anthropic.com/v1`, or an Azure Foundry `/models` root.
    pub upstream_base_url: String,
    /// Which upstream wire format the gateway translates to. Detected from
    /// `upstream_base_url`, overridable via `TOKITO_AI_UPSTREAM_PROVIDER`.
    pub provider: Provider,
    /// Provider API key injected on every proxied request.
    pub upstream_api_key: String,
    /// Optional shared bearer clients must present. Empty disables client auth.
    pub gateway_api_key: Option<String>,
    /// Comma-separated browser origins allowed through CORS. Empty disables CORS.
    pub cors_origins: Vec<String>,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
}

impl GatewayConfig {
    pub fn from_env() -> Result<Self, String> {
        let upstream_api_key = std::env::var("TOKITO_AI_UPSTREAM_API_KEY")
            .or_else(|_| std::env::var("TOKITO_AI_XAI_API_KEY"))
            .map_err(|_| {
                "TOKITO_AI_UPSTREAM_API_KEY (or TOKITO_AI_XAI_API_KEY) is required".to_string()
            })?;
        if upstream_api_key.trim().is_empty() {
            return Err("TOKITO_AI_UPSTREAM_API_KEY must not be empty".into());
        }

        let upstream_base_url = std::env::var("TOKITO_AI_UPSTREAM_BASE_URL")
            .or_else(|_| std::env::var("TOKITO_AI_XAI_BASE_URL"))
            .unwrap_or_else(|_| "https://api.x.ai/v1".into());

        // Explicit override wins; otherwise infer the provider from the base
        // URL host (unknown/unparseable falls back to OpenAI-compat passthrough,
        // preserving the pre-multi-provider xAI behaviour).
        let provider = std::env::var("TOKITO_AI_UPSTREAM_PROVIDER")
            .ok()
            .and_then(|raw| Provider::parse_override(&raw))
            .unwrap_or_else(|| Provider::detect_from_base_url(&upstream_base_url));

        let gateway_api_key = std::env::var("TOKITO_AI_GATEWAY_API_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty());

        let cors_origins = std::env::var("TOKITO_AI_CORS_ORIGINS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();

        let connect_secs = std::env::var("TOKITO_AI_CONNECT_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(15);
        let read_secs = std::env::var("TOKITO_AI_READ_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(300);

        Ok(Self {
            upstream_base_url,
            provider,
            upstream_api_key,
            gateway_api_key,
            cors_origins,
            connect_timeout: Duration::from_secs(connect_secs),
            read_timeout: Duration::from_secs(read_secs),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_upstream_key() {
        std::env::set_var("TOKITO_AI_UPSTREAM_API_KEY", "   ");
        std::env::remove_var("TOKITO_AI_XAI_API_KEY");
        let err = GatewayConfig::from_env().unwrap_err();
        assert!(err.contains("must not be empty"));
        std::env::remove_var("TOKITO_AI_UPSTREAM_API_KEY");
    }
}
