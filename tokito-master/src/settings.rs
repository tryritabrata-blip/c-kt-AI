//! Persistent user settings (`settings.toml` under app data).

use crate::config::{AgentLimits, Config, LlmConfig, McpConfig};
use crate::paths;
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use std::fs;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SettingsFile {
    #[serde(default)]
    pub general: GeneralSettings,
    #[serde(default)]
    pub database: DatabaseSettings,
    #[serde(default)]
    pub ai: AiSettings,
    #[serde(default)]
    pub server: ServerSettings,
    /// hosted tokito-mcp catalog client.
    /// See `docs/MCP_CLIENT.md` §Settings + `docs/SETTINGS.md` §AI / MCP.
    #[serde(default)]
    pub mcp: McpSettings,
    /// Tokito Cloud sign-in session (email OTP / OAuth). Empty when signed out.
    #[serde(default)]
    pub cloud: CloudSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneralSettings {
    #[serde(default = "default_true")]
    pub export_open_after_save: bool,
    #[serde(default = "default_true")]
    pub export_reveal_in_folder: bool,
    #[serde(default = "default_true")]
    pub use_keychain: bool,
    #[serde(default = "default_export_format")]
    pub default_export_format: String,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_true")]
    pub erc_strict_mode: bool,
    #[serde(default = "default_true")]
    pub enable_bus_tool: bool,
    #[serde(default = "default_true")]
    pub auto_add_placed_parts_to_bom: bool,
    #[serde(default)]
    pub settings_migrated_from_env: bool,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            export_open_after_save: true,
            export_reveal_in_folder: true,
            use_keychain: true,
            default_export_format: default_export_format(),
            theme: default_theme(),
            erc_strict_mode: true,
            enable_bus_tool: true,
            auto_add_placed_parts_to_bom: true,
            settings_migrated_from_env: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseSettings {
    #[serde(default = "default_embedded_port")]
    pub embedded_port: u16,
    #[serde(default = "default_pg_version")]
    pub pg_embed_version: u16,
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    #[serde(default)]
    pub data_dir: String,
}

impl Default for DatabaseSettings {
    fn default() -> Self {
        Self {
            embedded_port: default_embedded_port(),
            pg_embed_version: default_pg_version(),
            max_connections: default_max_connections(),
            data_dir: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiSettings {
    /// Optional bearer override for the gateway. Normally empty — the Tokito
    /// Cloud JWT authenticates the gateway. A dev may set this (or
    /// `TOKITO_LLM_API_KEY`) to authenticate a local/dev gateway. This is no
    /// longer a "bring your own provider" key; there is no provider selection.
    #[serde(default, alias = "xai_api_key")]
    pub llm_api_key: String,
    /// Optional gateway base-URL override (or `TOKITO_LLM_BASE_URL`) so devs
    /// can point at a local gateway. Empty = the hosted `{cloud}/v1` gateway.
    #[serde(default, alias = "xai_base_url")]
    pub llm_base_url: String,
    #[serde(default = "default_agent_model")]
    pub agent_model: String,
    #[serde(default = "default_agent_iterations")]
    pub agent_max_iterations: u32,
    #[serde(default = "default_agent_tokens")]
    pub agent_max_llm_tokens: i64,
    #[serde(default = "default_true")]
    pub incremental_build: bool,
    /// docs/AI_ROADMAP.md item C — when true, a `SuggestionCard` whose
    /// `base_document_revision` no longer matches the live document is
    /// auto-retried (planner re-runs the last turn against the new state)
    /// up to `retry_on_content_modified_max` times instead of bouncing the
    /// user with a re-ask.
    #[serde(default)]
    pub retry_on_content_modified: bool,
    #[serde(default = "default_retry_max")]
    pub retry_on_content_modified_max: u32,
    /// Firecrawl API key for the client-side `web_search`/`scrape_url`
    /// agent tools. Empty = tools unavailable (agent runs without web
    /// research). Stored in the OS keychain like `llm_api_key`.
    #[serde(default)]
    pub firecrawl_api_key: String,
    /// Firecrawl API root override. Empty = `https://api.firecrawl.dev`.
    #[serde(default)]
    pub firecrawl_base_url: String,
}

fn default_retry_max() -> u32 {
    2
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            llm_api_key: String::new(),
            llm_base_url: String::new(),
            agent_model: default_agent_model(),
            agent_max_iterations: default_agent_iterations(),
            agent_max_llm_tokens: default_agent_tokens(),
            incremental_build: true,
            retry_on_content_modified: true,
            retry_on_content_modified_max: default_retry_max(),
            firecrawl_api_key: String::new(),
            firecrawl_base_url: String::new(),
        }
    }
}

/// Tokito Cloud session, persisted so the user stays signed in across
/// launches. The token is a 30-day HS256 JWT (see `tokito-ai/docs/API.md`
/// §Auth). Cleared on sign-out or when `/v1/auth/me` returns 401.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CloudSettings {
    /// Optional per-install base URL override. Empty = use the built-in
    /// default (`https://api.tokito.dev`), or `TOKITO_CLOUD_BASE_URL` for dev.
    #[serde(default)]
    pub base_url: String,
    /// The signed-in JWT. Empty = signed out.
    #[serde(default)]
    pub cloud_token: String,
    /// The signed-in account email (display only).
    #[serde(default)]
    pub cloud_email: String,
    /// The account plan (`free` | `pro`), refreshed opportunistically at start.
    #[serde(default)]
    pub cloud_plan: String,
}

impl CloudSettings {
    /// True when a session token is present.
    pub fn is_signed_in(&self) -> bool {
        !self.cloud_token.trim().is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpSettings {
    #[serde(default = "default_mcp_url")]
    pub url: String,
    /// OS keychain entry name (NOT the token itself). Token is fetched
    /// via `crate::secrets::get_mcp_bearer_token`. Tokens are NEVER
    /// stored in `settings.toml` directly.
    #[serde(default)]
    pub bearer_token_keychain_ref: Option<String>,
    #[serde(default = "default_mcp_timeout_ms")]
    pub timeout_ms: u64,
    /// V1.5 — Resources below this priority don't enter model context.
    #[serde(default = "default_mcp_priority_min")]
    pub context_attachment_priority_min: f64,
    /// V1.5 — token cap on auto-attached Resources. Surfaces as
    /// `ToolBudget::max_mcp_context_tokens`.
    #[serde(default = "default_mcp_max_context_tokens")]
    pub max_context_tokens: i64,
    /// docs/AI_ROADMAP.md §M — per-server tool allowlist. `None` = trust
    /// what the server advertises (V1 default). `Some(vec)` = only expose
    /// these names to the agent.
    #[serde(default)]
    pub tool_allowlist: Option<Vec<String>>,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            url: default_mcp_url(),
            bearer_token_keychain_ref: None,
            timeout_ms: default_mcp_timeout_ms(),
            context_attachment_priority_min: default_mcp_priority_min(),
            max_context_tokens: default_mcp_max_context_tokens(),
            tool_allowlist: None,
        }
    }
}

fn default_mcp_url() -> String {
    // Hardcoded default per docs/MCP_CLIENT.md §Security baseline. Chat
    // agents cannot change this; endpoint routing is internal plumbing.
    "https://mcp.tokito.dev/mcp".into()
}

fn default_mcp_timeout_ms() -> u64 {
    8000
}

fn default_mcp_priority_min() -> f64 {
    0.5
}

fn default_mcp_max_context_tokens() -> i64 {
    4000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerSettings {
    #[serde(default = "default_http_addr")]
    pub http_addr: String,
    #[serde(default)]
    pub jwt_secret: String,
    #[serde(default)]
    pub cors_origins: Vec<String>,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            http_addr: default_http_addr(),
            jwt_secret: String::new(),
            cors_origins: vec![],
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_theme() -> String {
    "system".into()
}

/// Fill missing/canonical product defaults without overriding real user choices.
pub fn apply_product_defaults(settings: &mut SettingsFile) -> bool {
    let mut changed = false;
    if settings.general.theme.trim().is_empty() {
        settings.general.theme = default_theme();
        changed = true;
    }
    changed |= normalize_ai_settings(settings);
    changed
}

fn normalize_ai_settings(settings: &mut SettingsFile) -> bool {
    let mut changed = false;

    // The gateway (or a dev override) serves the model named by `agent_model`
    // (e.g. `claude-opus-5`). There is no provider-specific validation anymore;
    // only fill in the product default when the field is empty.
    if settings.ai.agent_model.trim().is_empty() {
        settings.ai.agent_model = default_agent_model();
        changed = true;
    }

    // Older installs persisted the former product-side run cap. Tokito now
    // treats 0 as unlimited so slow MCP/web-search turns are not cut off by a
    // hidden local ceiling. Non-default positive values remain a developer
    // override for test/server harnesses.
    if settings.ai.agent_max_llm_tokens == 96_000 || settings.ai.agent_max_llm_tokens < 0 {
        settings.ai.agent_max_llm_tokens = default_agent_tokens();
        changed = true;
    }

    changed
}

fn default_embedded_port() -> u16 {
    15_432
}
fn default_pg_version() -> u16 {
    16
}
fn default_max_connections() -> u32 {
    10
}
/// The model string the tokito-ai gateway currently serves by default.
fn default_agent_model() -> String {
    "claude-opus-5".into()
}
fn default_agent_iterations() -> u32 {
    10
}
fn default_agent_tokens() -> i64 {
    0
}
fn default_http_addr() -> String {
    "127.0.0.1:8080".into()
}

pub fn load_file() -> SettingsFile {
    let path = paths::settings_path();
    let mut s = if !path.is_file() {
        SettingsFile::default()
    } else {
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!(%e, "invalid settings.toml; using defaults");
                SettingsFile::default()
            }),
            Err(e) => {
                tracing::warn!(%e, "could not read settings.toml");
                SettingsFile::default()
            }
        }
    };
    let mut needs_save = !path.is_file();
    needs_save |= apply_product_defaults(&mut s);
    if s.server.jwt_secret.trim().is_empty() {
        s.server.jwt_secret = generate_secret();
        needs_save = true;
    }
    if needs_save {
        let _ = save_file(&s);
    }
    s
}

fn generate_secret() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn save_file(settings: &SettingsFile) -> anyhow::Result<()> {
    let path = paths::settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Migrate legacy plaintext sessions with write-before-delete ordering.
    // On a keychain failure the existing settings file remains untouched.
    if !settings.cloud.cloud_token.is_empty() {
        crate::secrets::persist_cloud_session(&settings.cloud.cloud_token)?;
    }
    let text = settings_toml_for_disk(settings)?;
    fs::write(path, text)?;
    Ok(())
}

fn settings_toml_for_disk(settings: &SettingsFile) -> anyhow::Result<String> {
    let mut persisted = settings.clone();
    persisted.cloud.cloud_token.clear();
    Ok(toml::to_string_pretty(&persisted)?)
}

fn default_export_format() -> String {
    "pdf".into()
}

/// One-time import from legacy `.env` files (no `dotenvy` dependency).
pub fn import_legacy_dotenv_files(settings: &mut SettingsFile) -> bool {
    let mut changed = false;
    let mut paths = vec![crate::paths::exe_dir().join(".env")];
    if let Ok(cwd) = std::env::current_dir() {
        let p = cwd.join(".env");
        if !paths.iter().any(|x| x == &p) {
            paths.push(p);
        }
    }
    for path in paths {
        if !path.as_path().is_file() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for (key, value) in parse_dotenv_lines(&text) {
            if apply_legacy_env_pair(settings, &key, &value) {
                changed = true;
            }
        }
    }
    changed
}

fn parse_dotenv_lines(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_string();
        let mut value = v.trim().to_string();
        if (value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\''))
        {
            value = value[1..value.len().saturating_sub(1)].to_string();
        }
        if !key.is_empty() {
            out.push((key, value));
        }
    }
    out
}

fn apply_legacy_env_pair(settings: &mut SettingsFile, key: &str, value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    match key {
        "TOKITO_LLM_API_KEY" | "TOKITO_XAI_API_KEY" if settings.ai.llm_api_key.is_empty() => {
            settings.ai.llm_api_key = value.into();
            true
        }
        "TOKITO_LLM_BASE_URL" | "TOKITO_XAI_BASE_URL" if settings.ai.llm_base_url.is_empty() => {
            settings.ai.llm_base_url = value.into();
            true
        }
        "TOKITO_FIRECRAWL_API_KEY" if settings.ai.firecrawl_api_key.is_empty() => {
            settings.ai.firecrawl_api_key = value.into();
            true
        }
        "TOKITO_FIRECRAWL_BASE_URL" if settings.ai.firecrawl_base_url.is_empty() => {
            settings.ai.firecrawl_base_url = value.into();
            true
        }
        "TOKITO_EMBEDDED_PORT" => value
            .parse::<u16>()
            .ok()
            .map(|p| {
                settings.database.embedded_port = p;
                true
            })
            .unwrap_or(false),
        "TOKITO_PG_EMBED_VERSION" => value
            .parse::<u16>()
            .ok()
            .map(|p| {
                settings.database.pg_embed_version = p;
                true
            })
            .unwrap_or(false),
        "TOKITO_DB_MAX_CONNECTIONS" => value
            .parse::<u32>()
            .ok()
            .map(|p| {
                settings.database.max_connections = p;
                true
            })
            .unwrap_or(false),
        "TOKITO_AGENT_MODEL" if settings.ai.agent_model.is_empty() => {
            settings.ai.agent_model = value.into();
            true
        }
        "TOKITO_AGENT_MAX_ITERATIONS" => value
            .parse::<u32>()
            .ok()
            .map(|p| {
                settings.ai.agent_max_iterations = p;
                true
            })
            .unwrap_or(false),
        "TOKITO_AGENT_MAX_LLM_TOKENS" => value
            .parse::<i64>()
            .ok()
            .map(|p| {
                settings.ai.agent_max_llm_tokens = p;
                true
            })
            .unwrap_or(false),
        "TOKITO_JWT_SECRET" if settings.server.jwt_secret.is_empty() => {
            settings.server.jwt_secret = value.into();
            true
        }
        "TOKITO_HTTP_ADDR" if settings.server.http_addr.is_empty() => {
            settings.server.http_addr = value.into();
            true
        }
        _ => false,
    }
}

/// Overlay empty settings fields from process environment (CI / dev shells).
pub fn merge_from_env(mut s: SettingsFile) -> SettingsFile {
    use std::env;
    let mut imported = false;
    if s.ai.llm_api_key.is_empty() {
        if let Ok(v) = env::var("TOKITO_LLM_API_KEY").or_else(|_| env::var("TOKITO_XAI_API_KEY")) {
            if !v.is_empty() {
                s.ai.llm_api_key = v;
                imported = true;
            }
        }
    }
    if s.ai.llm_base_url.is_empty() {
        if let Ok(v) = env::var("TOKITO_LLM_BASE_URL").or_else(|_| env::var("TOKITO_XAI_BASE_URL"))
        {
            if !v.is_empty() {
                s.ai.llm_base_url = v;
                imported = true;
            }
        }
    }
    if s.ai.firecrawl_api_key.is_empty() {
        if let Ok(v) = env::var("TOKITO_FIRECRAWL_API_KEY") {
            if !v.is_empty() {
                s.ai.firecrawl_api_key = v;
                imported = true;
            }
        }
    }
    if s.ai.firecrawl_base_url.is_empty() {
        if let Ok(v) = env::var("TOKITO_FIRECRAWL_BASE_URL") {
            if !v.is_empty() {
                s.ai.firecrawl_base_url = v;
                imported = true;
            }
        }
    }
    if let Ok(v) = env::var("TOKITO_EMBEDDED_PORT") {
        if let Ok(p) = v.parse() {
            s.database.embedded_port = p;
        }
    }
    if let Ok(v) = env::var("TOKITO_PG_EMBED_VERSION") {
        if let Ok(p) = v.parse() {
            s.database.pg_embed_version = p;
        }
    }
    if imported {
        s.general.settings_migrated_from_env = true;
    }
    apply_product_defaults(&mut s);
    s
}

pub fn export_redacted(settings: &SettingsFile) -> String {
    let mut copy = settings.clone();
    copy.ai.llm_api_key = redact(&copy.ai.llm_api_key);
    copy.ai.firecrawl_api_key = redact(&copy.ai.firecrawl_api_key);
    copy.server.jwt_secret = redact(&copy.server.jwt_secret);
    copy.cloud.cloud_token = redact(&copy.cloud.cloud_token);
    toml::to_string_pretty(&copy).unwrap_or_default()
}

fn redact(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        "***".into()
    }
}

pub fn postgres_data_dir(settings: &SettingsFile) -> std::path::PathBuf {
    if settings.database.data_dir.trim().is_empty() {
        paths::default_postgres_data_dir()
    } else {
        std::path::PathBuf::from(settings.database.data_dir.trim())
    }
}

impl SettingsFile {
    pub fn to_config(&self) -> anyhow::Result<Config> {
        let mut normalized = self.clone();
        apply_product_defaults(&mut normalized);
        let settings = &normalized;

        let jwt_secret = if settings.server.jwt_secret.trim().is_empty() {
            anyhow::bail!("jwt_secret is required in settings (server.jwt_secret)");
        } else {
            settings.server.jwt_secret.clone()
        };

        // The app always routes LLM traffic through the tokito-ai gateway
        // (OpenAI chat-completions shaped; all provider translation happens
        // server-side). There is no bring-your-own-provider selection anymore.
        //
        // Base URL: an explicit `llm_base_url` dev override wins (so devs can
        // point at a local gateway); otherwise the hosted cloud gateway at
        // `{cloud}/v1`.
        //
        // Auth: an explicit `llm_api_key` dev override wins; otherwise the
        // Tokito Cloud JWT when signed in; otherwise empty. The gateway does
        // not require auth yet, so an empty bearer sends an unauthenticated
        // request rather than failing — hence `llm` is always `Some`.
        let base_url = if settings.ai.llm_base_url.trim().is_empty() {
            format!(
                "{}/v1",
                crate::services::cloud::resolve_base_url(&settings.cloud.base_url)
            )
        } else {
            settings.ai.llm_base_url.trim().to_string()
        };
        let api_key = if !settings.ai.llm_api_key.trim().is_empty() {
            settings.ai.llm_api_key.trim().to_string()
        } else {
            settings.cloud.cloud_token.trim().to_string()
        };
        let agent_model = {
            let m = settings.ai.agent_model.trim();
            if m.is_empty() {
                default_agent_model()
            } else {
                m.to_string()
            }
        };
        let llm = Some(LlmConfig { api_key, base_url });

        // MCP: resolve the bearer token from the OS keychain when the
        // settings carry a reference. Failures degrade silently to
        // unauthenticated — tokito-mcp has no auth yet so this is inert
        // scaffolding today.
        let bearer_token = settings
            .mcp
            .bearer_token_keychain_ref
            .as_ref()
            .and_then(|entry| match crate::secrets::get_mcp_bearer_token(entry) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(%e, entry, "could not read MCP bearer token from keychain");
                    None
                }
            });
        let mcp = McpConfig {
            url: settings.mcp.url.clone(),
            bearer_token,
            timeout_ms: settings.mcp.timeout_ms,
            context_attachment_priority_min: settings.mcp.context_attachment_priority_min,
            max_context_tokens: settings.mcp.max_context_tokens,
            tool_allowlist: settings.mcp.tool_allowlist.clone(),
        };

        let firecrawl = if settings.ai.firecrawl_api_key.trim().is_empty() {
            None
        } else {
            Some(crate::config::FirecrawlConfig {
                api_key: settings.ai.firecrawl_api_key.trim().to_string(),
                base_url: settings.ai.firecrawl_base_url.trim().to_string(),
            })
        };

        Ok(Config {
            http_addr: settings.server.http_addr.clone(),
            db_max_connections: settings.database.max_connections,
            embedded_port: settings.database.embedded_port,
            pg_embed_version: settings.database.pg_embed_version,
            postgres_data_dir: postgres_data_dir(settings),
            cors_origins: settings.server.cors_origins.clone(),
            jwt_secret,
            llm,
            firecrawl,
            agent: AgentLimits {
                max_iterations: settings.ai.agent_max_iterations,
                max_llm_tokens_per_run: settings.ai.agent_max_llm_tokens,
                default_model: agent_model,
                retry_on_content_modified: settings.ai.retry_on_content_modified,
                retry_on_content_modified_max: settings.ai.retry_on_content_modified_max,
            },
            mcp,
        })
    }
}

pub fn load_merged_config() -> anyhow::Result<Config> {
    crate::config_provider::load_config()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_toml() {
        let s = SettingsFile::default();
        let text = toml::to_string_pretty(&s).unwrap();
        let back: SettingsFile = toml::from_str(&text).unwrap();
        assert_eq!(back.general.theme, s.general.theme);
        assert_eq!(back.database.embedded_port, s.database.embedded_port);
    }

    #[test]
    fn disk_serialization_omits_cloud_session_token() {
        let mut s = SettingsFile::default();
        s.cloud.cloud_token = "secret-jwt".into();
        s.cloud.cloud_email = "engineer@example.com".into();

        let text = settings_toml_for_disk(&s).unwrap();
        let persisted: SettingsFile = toml::from_str(&text).unwrap();
        assert!(!text.contains("secret-jwt"));
        assert!(persisted.cloud.cloud_token.is_empty());
        assert_eq!(persisted.cloud.cloud_email, "engineer@example.com");
        assert_eq!(s.cloud.cloud_token, "secret-jwt");
    }

    #[test]
    fn support_export_redacts_cloud_session_token() {
        let mut s = SettingsFile::default();
        s.cloud.cloud_token = "secret-jwt".into();

        let text = export_redacted(&s);
        assert!(!text.contains("secret-jwt"));
        assert!(text.contains("cloud_token = \"***\""));
    }

    #[test]
    fn apply_product_defaults_preserves_user_choices() {
        let mut s = SettingsFile::default();
        s.general.erc_strict_mode = false;
        s.general.use_keychain = false;
        assert!(!apply_product_defaults(&mut s));
        assert!(!s.general.erc_strict_mode);
        assert!(!s.general.use_keychain);
        assert!(s.ai.incremental_build);
    }

    #[test]
    fn apply_product_defaults_resets_legacy_token_cap_and_keeps_overrides() {
        let mut s = SettingsFile::default();
        s.ai.llm_base_url = "https://api.openai.com/v1".into();
        s.ai.agent_model = "gpt-4o".into();
        s.ai.agent_max_llm_tokens = 96_000;

        assert!(apply_product_defaults(&mut s));
        // Dev base-URL + model overrides are preserved verbatim.
        assert_eq!(s.ai.llm_base_url, "https://api.openai.com/v1");
        assert_eq!(s.ai.agent_model, "gpt-4o");
        // The legacy product-side run cap normalizes back to unlimited.
        assert_eq!(s.ai.agent_max_llm_tokens, 0);
    }

    #[test]
    fn to_config_uses_explicit_base_and_key_override() {
        let mut s = SettingsFile::default();
        s.server.jwt_secret = "test-secret".into();
        s.ai.llm_api_key = "sk-dev".into();
        s.ai.llm_base_url = "http://localhost:8787/v1".into();
        s.ai.agent_model = "claude-opus-5".into();

        let cfg = s.to_config().unwrap();
        let llm = cfg.llm.unwrap();
        assert_eq!(llm.base_url, "http://localhost:8787/v1");
        assert_eq!(llm.api_key, "sk-dev");
        assert_eq!(cfg.agent.default_model, "claude-opus-5");
    }

    #[test]
    fn cloud_session_routes_llm_at_gateway() {
        let mut s = SettingsFile::default();
        s.server.jwt_secret = "test-secret".into();
        s.cloud.cloud_token = "jwt-token".into();
        s.cloud.cloud_email = "u@b.dev".into();
        s.cloud.cloud_plan = "pro".into();
        // No explicit llm key/base — the cloud JWT authenticates the gateway.

        let cfg = s.to_config().unwrap();
        let llm = cfg.llm.expect("cloud session should configure an LLM");
        assert_eq!(llm.base_url, "https://api.tokito.dev/v1");
        assert_eq!(llm.api_key, "jwt-token");
    }

    #[test]
    fn explicit_llm_key_overrides_cloud_session() {
        let mut s = SettingsFile::default();
        s.server.jwt_secret = "test-secret".into();
        s.cloud.cloud_token = "jwt-token".into();
        // Dev override: explicit key + base take priority over the cloud JWT.
        s.ai.llm_api_key = "sk-explicit".into();
        s.ai.llm_base_url = "http://localhost:8787/v1".into();

        let cfg = s.to_config().unwrap();
        let llm = cfg.llm.unwrap();
        assert_eq!(llm.base_url, "http://localhost:8787/v1");
        assert_eq!(llm.api_key, "sk-explicit");
    }

    #[test]
    fn signed_out_routes_llm_at_gateway_unauthenticated() {
        // The app always routes through the gateway; signed out means an empty
        // bearer (the gateway does not require auth yet), not "no LLM".
        let mut s = SettingsFile::default();
        s.server.jwt_secret = "test-secret".into();
        let cfg = s.to_config().unwrap();
        let llm = cfg.llm.expect("gateway is always configured");
        assert_eq!(llm.base_url, "https://api.tokito.dev/v1");
        assert!(llm.api_key.is_empty());
    }

    #[test]
    fn import_legacy_dotenv_parses_keys() {
        let mut s = SettingsFile::default();
        let text = "TOKITO_XAI_API_KEY=from-file\n";
        for (k, v) in parse_dotenv_lines(text) {
            apply_legacy_env_pair(&mut s, &k, &v);
        }
        assert_eq!(s.ai.llm_api_key, "from-file");
    }
}
