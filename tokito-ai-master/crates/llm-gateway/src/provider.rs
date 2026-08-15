//! Upstream provider selection.
//!
//! Mirrors the desktop app's `AiProvider::detect_from_base_url` host-suffix
//! matching so the gateway routes a configured base URL to the same wire
//! adapter the app would. An explicit `TOKITO_AI_UPSTREAM_PROVIDER` env value
//! overrides detection.

/// Which upstream wire format the gateway translates to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// OpenAI chat-completions + `/responses` passthrough (xAI, OpenAI, Kimi,
    /// and any other compatible host). Verbatim body, `Bearer` auth. Default.
    OpenAiCompat,
    /// Azure AI Foundry model-inference (`*.services.ai.azure.com` /
    /// `*.openai.azure.com`): `api-key` auth + `api-version` query param, body
    /// stays OpenAI chat-completions shape (Azure Grok is OpenAI-compatible).
    Azure,
    /// Anthropic Messages API (`api.anthropic.com`): the request body and SSE
    /// stream are translated to/from OpenAI chat-completions shape.
    Anthropic,
}

impl Provider {
    /// Infer the provider family from a configured base URL. Unknown or
    /// unparseable hosts fall back to the OpenAI-compatible passthrough so the
    /// existing xAI behaviour never regresses.
    pub fn detect_from_base_url(base_url: &str) -> Self {
        let host = parsed_host(base_url);
        // Azure resources live on per-resource subdomains, so match the suffix
        // of the *parsed* host (never a substring of the raw URL — an
        // `azure.com.attacker.example` host must not qualify).
        if let Some(host) = host.as_deref() {
            if host.ends_with(".services.ai.azure.com") || host.ends_with(".openai.azure.com") {
                return Self::Azure;
            }
        }
        match host.as_deref() {
            Some("api.anthropic.com") => Self::Anthropic,
            // api.x.ai / api.openai.com / api.tokito.dev / api.moonshot.ai and
            // every custom or invalid host share the OpenAI-compat passthrough.
            _ => Self::OpenAiCompat,
        }
    }

    /// Parse a `TOKITO_AI_UPSTREAM_PROVIDER` override. Unknown values return
    /// `None` so the caller falls back to URL-based detection.
    pub fn parse_override(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => Some(Self::Anthropic),
            "azure" | "azure_ai" | "azureai" | "foundry" => Some(Self::Azure),
            "openai" | "openai_compat" | "compat" | "xai" | "passthrough" => {
                Some(Self::OpenAiCompat)
            }
            _ => None,
        }
    }
}

fn parsed_host(base_url: &str) -> Option<String> {
    url::Url::parse(base_url.trim())
        .ok()?
        .host_str()
        .map(str::to_ascii_lowercase)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_anthropic_and_defaults_to_compat() {
        assert_eq!(
            Provider::detect_from_base_url("https://api.anthropic.com/v1"),
            Provider::Anthropic
        );
        for url in [
            "https://api.x.ai/v1",
            "https://api.openai.com/v1",
            "https://api.tokito.dev/v1",
            "https://api.moonshot.ai/v1",
            "https://localhost:11434/v1",
            "not a url",
        ] {
            assert_eq!(
                Provider::detect_from_base_url(url),
                Provider::OpenAiCompat,
                "{url}"
            );
        }
    }

    #[test]
    fn detects_azure_by_host_suffix_only() {
        for url in [
            "https://tokitoprod-resource.services.ai.azure.com/models",
            "https://myres.openai.azure.com/openai/v1",
        ] {
            assert_eq!(
                Provider::detect_from_base_url(url),
                Provider::Azure,
                "{url}"
            );
        }
        // A look-alike host suffix must NOT qualify as Azure.
        for url in [
            "https://services.ai.azure.com.attacker.example/models",
            "https://attacker.example/x.services.ai.azure.com",
        ] {
            assert_eq!(
                Provider::detect_from_base_url(url),
                Provider::OpenAiCompat,
                "{url}"
            );
        }
    }

    #[test]
    fn parse_override_covers_aliases_and_rejects_unknown() {
        assert_eq!(
            Provider::parse_override("anthropic"),
            Some(Provider::Anthropic)
        );
        assert_eq!(Provider::parse_override("Azure"), Some(Provider::Azure));
        assert_eq!(Provider::parse_override("foundry"), Some(Provider::Azure));
        assert_eq!(
            Provider::parse_override("openai"),
            Some(Provider::OpenAiCompat)
        );
        assert_eq!(Provider::parse_override("whatever"), None);
    }
}
