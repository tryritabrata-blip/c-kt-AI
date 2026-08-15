//! Azure AI Foundry endpoint shaping.
//!
//! Ported from the desktop app (`tokito/src/services/llm/openai_compat.rs`).
//! Azure Foundry speaks the OpenAI chat-completions wire format, but wants an
//! `api-key` header (not `Bearer`), an `api-version` query parameter, and a
//! `/models/chat/completions` path. The body itself is unchanged.

/// Default Foundry model-inference API version. Overridden when the configured
/// base URL already carries an `api-version` query parameter.
pub const AZURE_API_VERSION: &str = "2024-05-01-preview";

/// Build the Foundry chat-completions URL from whatever the operator set as the
/// base URL. Accepts a bare resource root, a `/models` base, or the full
/// `/models/chat/completions` URL (with or without `api-version`), and
/// normalizes to `<root>/models/chat/completions?api-version=…`.
/// `*.openai.azure.com` deployment-style bases keep their own path.
pub fn azure_endpoint(base_url: &str) -> String {
    let Ok(mut url) = url::Url::parse(base_url.trim()) else {
        // Unparseable — fall back to the plain compat shape; the request will
        // fail upstream with an actionable error message.
        return format!("{}/chat/completions", base_url.trim_end_matches('/'));
    };
    let api_version = url
        .query_pairs()
        .find(|(k, _)| k == "api-version")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| AZURE_API_VERSION.to_string());
    let mut path = url.path().trim_end_matches('/').to_string();
    if let Some(stripped) = path.strip_suffix("/chat/completions") {
        path = stripped.to_string();
    }
    let foundry_host = url
        .host_str()
        .is_some_and(|h| h.to_ascii_lowercase().ends_with(".services.ai.azure.com"));
    if foundry_host && !path.ends_with("/models") {
        path.push_str("/models");
    }
    path.push_str("/chat/completions");
    url.set_path(&path);
    url.set_query(Some(&format!("api-version={api_version}")));
    url.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn azure_endpoint_normalizes_pasted_urls() {
        // Full pasted URL, bare resource root, /models base — all normalize to
        // the same canonical endpoint.
        for base in [
            "https://res.services.ai.azure.com/models/chat/completions",
            "https://res.services.ai.azure.com",
            "https://res.services.ai.azure.com/models/",
        ] {
            assert_eq!(
                azure_endpoint(base),
                "https://res.services.ai.azure.com/models/chat/completions?api-version=2024-05-01-preview",
                "{base}"
            );
        }
        // A caller-pinned api-version survives normalization.
        assert_eq!(
            azure_endpoint("https://res.services.ai.azure.com/models?api-version=2025-01-01"),
            "https://res.services.ai.azure.com/models/chat/completions?api-version=2025-01-01"
        );
        // openai.azure.com deployment-style bases keep their own path.
        assert_eq!(
            azure_endpoint("https://res.openai.azure.com/openai/deployments/grok"),
            "https://res.openai.azure.com/openai/deployments/grok/chat/completions?api-version=2024-05-01-preview"
        );
    }
}
