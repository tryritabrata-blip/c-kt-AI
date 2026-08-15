//! OS keychain storage for API secrets (always used when the platform supports it).

const SERVICE: &str = "tokito";
const CLOUD_SESSION_TOKEN: &str = "cloud_session_token";

pub fn get_secret(key: &str) -> Option<String> {
    keyring::Entry::new(SERVICE, key).ok()?.get_password().ok()
}

pub fn set_secret(key: &str, value: &str) -> anyhow::Result<()> {
    let entry = keyring::Entry::new(SERVICE, key)?;
    if value.is_empty() {
        let _ = entry.delete_credential();
        Ok(())
    } else {
        entry.set_password(value)?;
        Ok(())
    }
}

pub fn apply_keychain_to_settings(settings: &mut crate::settings::SettingsFile) {
    if settings.ai.llm_api_key.is_empty() {
        if let Some(v) = get_secret("llm_api_key").or_else(|| get_secret("xai_api_key")) {
            settings.ai.llm_api_key = v;
        }
    }
    if settings.ai.firecrawl_api_key.is_empty() {
        if let Some(v) = get_secret("firecrawl_api_key") {
            settings.ai.firecrawl_api_key = v;
        }
    }
    if settings.cloud.cloud_token.is_empty() {
        if let Some(v) = get_secret(CLOUD_SESSION_TOKEN) {
            settings.cloud.cloud_token = v;
        }
    }
}

pub fn persist_keychain_from_settings(
    settings: &crate::settings::SettingsFile,
) -> anyhow::Result<()> {
    set_secret("llm_api_key", &settings.ai.llm_api_key)?;
    set_secret("firecrawl_api_key", &settings.ai.firecrawl_api_key)?;
    set_secret(CLOUD_SESSION_TOKEN, &settings.cloud.cloud_token)?;
    Ok(())
}

/// Store a Tokito Cloud session before writing settings to disk.
pub fn persist_cloud_session(token: &str) -> anyhow::Result<()> {
    set_secret(CLOUD_SESSION_TOKEN, token)
}

/// store the MCP bearer token in the OS keychain. The
/// `settings.toml` field is a *reference* (entry name); the actual
/// token never lands in the file. Inert today — tokito-mcp has no auth
/// yet — but the plumbing is forward-compatible.
pub fn set_mcp_bearer_token(entry_name: &str, token: &str) -> anyhow::Result<()> {
    set_secret(entry_name, token)
}

/// Read the MCP bearer token from the OS keychain. Returns `Ok(None)`
/// when the entry doesn't exist. Read failures (locked keychain, etc.)
/// also surface as `Ok(None)` so the MCP client can fall back to the
/// unauthenticated path rather than refusing to start.
pub fn get_mcp_bearer_token(entry_name: &str) -> anyhow::Result<Option<String>> {
    Ok(get_secret(entry_name))
}
