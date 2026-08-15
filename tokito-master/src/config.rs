//! Application configuration (`settings.toml` via [`crate::config_provider`]).

/// Configured LLM access. The app talks to a single endpoint — the tokito-ai
/// gateway (`https://api.tokito.dev/v1` by default), which is OpenAI
/// chat-completions shaped and does all provider translation server-side.
///
/// `base_url` points at that gateway (a dev override may point it at a local
/// gateway). `api_key` is the Tokito Cloud JWT when signed in, or empty when
/// signed out — the gateway does not require auth yet, so an empty key sends
/// an unauthenticated request rather than failing.
#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub api_key: String,
    pub base_url: String,
}

/// Firecrawl API access for the client-side `web_search` / `scrape_url`
/// agent tools. `base_url` empty = `https://api.firecrawl.dev`.
#[derive(Debug, Clone)]
pub struct FirecrawlConfig {
    pub api_key: String,
    pub base_url: String,
}

#[derive(Debug, Clone)]
pub struct AgentLimits {
    pub max_iterations: u32,
    pub max_llm_tokens_per_run: i64,
    pub default_model: String,
    /// If true, the chat surface auto-retries a stale `SuggestionCard` by
    /// re-running the planner against the new document revision instead of
    /// bouncing the user with "re-ask". See `docs/AI_ROADMAP.md` §C.
    pub retry_on_content_modified: bool,
    /// Hard cap on consecutive stale retries before we give up. Prevents the
    /// pathological "every retry hits a new edit" loop.
    pub retry_on_content_modified_max: u32,
}

/// MCP client config. See `docs/MCP_CLIENT.md`.
#[derive(Debug, Clone)]
pub struct McpConfig {
    pub url: String,
    pub bearer_token: Option<String>,
    pub timeout_ms: u64,
    pub context_attachment_priority_min: f64,
    pub max_context_tokens: i64,
    /// docs/AI_ROADMAP.md §M — per-server allowlist of tools we will
    /// expose to the agent. `None` means trust whatever the server
    /// advertises (current V1 default); `Some(set)` keeps only tools
    /// whose names appear in the set.
    pub tool_allowlist: Option<Vec<String>>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            url: "https://mcp.tokito.dev/mcp".into(),
            bearer_token: None,
            timeout_ms: 8000,
            context_attachment_priority_min: 0.5,
            max_context_tokens: 4000,
            tool_allowlist: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub http_addr: String,
    pub db_max_connections: u32,
    pub embedded_port: u16,
    pub pg_embed_version: u16,
    pub postgres_data_dir: std::path::PathBuf,
    pub cors_origins: Vec<String>,
    pub jwt_secret: String,
    pub llm: Option<LlmConfig>,
    pub firecrawl: Option<FirecrawlConfig>,
    pub agent: AgentLimits,
    /// hosted tokito-mcp catalog client.
    pub mcp: McpConfig,
}

/// Loads configuration from `settings.toml` (merged with env for empty keys).
pub fn load() -> anyhow::Result<Config> {
    crate::config_provider::load_config()
}

/// Loads configuration via an explicit provider (tests / HTTP service).
pub fn load_from_provider(
    provider: &dyn crate::config_provider::ConfigProvider,
) -> anyhow::Result<Config> {
    provider.load_config()
}

#[cfg(feature = "test-support")]
impl Config {
    pub fn for_tests() -> Self {
        Self {
            http_addr: "127.0.0.1:0".into(),
            db_max_connections: 5,
            embedded_port: 17_334,
            pg_embed_version: 16,
            postgres_data_dir: crate::paths::default_postgres_data_dir(),
            cors_origins: vec![],
            jwt_secret: "test-jwt-secret".into(),
            llm: None,
            firecrawl: None,
            agent: AgentLimits {
                max_iterations: 5,
                max_llm_tokens_per_run: 0,
                default_model: "test".into(),
                retry_on_content_modified: false,
                retry_on_content_modified_max: 2,
            },
            mcp: McpConfig::default(),
        }
    }
}
