//! Axum router, shared [`AppState`], and middleware (CORS, tracing).

use crate::config::LlmConfig;
use crate::handlers;
use axum::body::Body;
use axum::extract::DefaultBodyLimit;
use axum::http::{header, StatusCode};
use axum::http::{HeaderValue, Method};
use axum::middleware::from_fn_with_state;
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::Router;
use sqlx::PgPool;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokito_catalog::{CatalogGrounding, McpClient};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

/// Shared application state (database pool + HTTP client for integrations).
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub http: reqwest::Client,
    pub jwt_secret: String,
    pub llm: Option<LlmConfig>,
    /// Firecrawl access for the client-side `web_search`/`scrape_url` agent
    /// tools. `None` = not configured; the tools are not offered to the model.
    pub firecrawl: Option<crate::config::FirecrawlConfig>,
    pub auth_attempts: Arc<Mutex<HashMap<String, Vec<std::time::Instant>>>>,
    pub agent: crate::config::AgentLimits,
    /// Unified catalog grounding. Product runtime constructs the hosted MCP
    /// client; tests can inject `NullCatalog` through `AppState::test`.
    /// The planner agent + symbol picker both call through this trait.
    pub catalog: Arc<dyn CatalogGrounding>,
    /// LLM gateway client. Built via [`crate::services::llm::build_provider`];
    /// always the single OpenAI-compatible client pointed at the tokito-ai
    /// gateway (or a dev override). The runner calls `provider.complete(..)` /
    /// `provider.stream(..)` with OpenAI-shaped bodies.
    pub llm_provider: Arc<dyn crate::services::llm::LlmProvider>,
}

impl AppState {
    /// Builds state for production using loaded [`crate::config::Config`].
    pub fn try_new(pool: PgPool, cfg: &crate::config::Config) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .connect_timeout(std::time::Duration::from_secs(15))
            .user_agent(concat!("tokito/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let catalog = build_catalog(&cfg.mcp)?;
        let llm_provider = build_llm_provider(cfg.llm.as_ref());
        Ok(Self {
            pool,
            http,
            jwt_secret: cfg.jwt_secret.clone(),
            llm: cfg.llm.clone(),
            firecrawl: cfg.firecrawl.clone(),
            auth_attempts: Arc::new(Mutex::new(HashMap::new())),
            agent: cfg.agent.clone(),
            catalog,
            llm_provider,
        })
    }

    /// Minimal state for tests (no API keys; default HTTP client).
    pub fn test(pool: PgPool) -> Self {
        // Tests use an empty NullCatalog and never touch the network.
        // Product runtime is MCP-only.
        let catalog: Arc<dyn CatalogGrounding> = Arc::new(tokito_catalog::NullCatalog);
        Self {
            pool,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("reqwest client"),
            jwt_secret: "unit-test-jwt-secret-do-not-use".to_string(),
            llm: None,
            firecrawl: None,
            auth_attempts: Arc::new(Mutex::new(HashMap::new())),
            agent: crate::config::AgentLimits {
                max_iterations: 2,
                max_llm_tokens_per_run: 4096,
                default_model: "grok-4.3".to_string(),
                retry_on_content_modified: false,
                retry_on_content_modified_max: 2,
            },
            catalog,
            llm_provider: build_llm_provider(None),
        }
    }
}

/// Build the gateway client for the configured `LlmConfig`. When no LLM config
/// is present (unit-test `AppState`), fall back to an empty-key client pointed
/// at the default gateway base URL; production always passes a real config
/// (`SettingsFile::to_config` now always sets `llm`).
fn build_llm_provider(
    cfg: Option<&crate::config::LlmConfig>,
) -> Arc<dyn crate::services::llm::LlmProvider> {
    let placeholder = crate::config::LlmConfig {
        api_key: String::new(),
        base_url: String::new(),
    };
    crate::services::llm::build_provider(cfg.unwrap_or(&placeholder))
}

/// Build the MCP catalog grounding backend from settings.
///
/// Product runtime is intentionally fail-closed here: if the MCP URL/token
/// config is invalid, startup returns an error instead of silently swapping in
/// a local or empty catalog.
fn build_catalog(cfg: &crate::config::McpConfig) -> anyhow::Result<Arc<dyn CatalogGrounding>> {
    let timeout = Duration::from_millis(cfg.timeout_ms);
    let client = McpClient::new_with_allowlist(
        cfg.url.clone(),
        cfg.bearer_token.clone(),
        timeout,
        cfg.tool_allowlist.clone(),
    )?;
    Ok(Arc::new(client))
}

/// Builds the HTTP [`Router`] with `/health` and versioned API routes.
///
/// When `spa_static_dir` is set to a built frontend directory, unknown
/// `GET` routes fall through to that folder and then to `index.html` so client-side routes like
/// `/app` work on the same origin as the API.
pub fn build(
    state: AppState,
    cors_origins: Vec<String>,
    spa_static_dir: Option<PathBuf>,
) -> Router {
    let cors = build_cors_layer(cors_origins);
    let st = state.clone();

    let auth_routes = Router::new()
        .route("/register", post(handlers::register))
        .route("/login", post(handlers::login))
        .merge(
            Router::new()
                .route(
                    "/api-keys",
                    get(handlers::list_api_keys).post(handlers::create_api_key),
                )
                .route("/api-keys/:id", delete(handlers::delete_api_key))
                .route_layer(from_fn_with_state(
                    st.clone(),
                    crate::auth::middleware::require_auth,
                )),
        );

    let protected = Router::new()
        .route(
            "/manufacturers",
            get(handlers::list_mfg).post(handlers::create_mfg),
        )
        .route(
            "/parts",
            get(handlers::search_parts).post(handlers::create_part),
        )
        .route("/parts/:id", get(handlers::get_part))
        .route("/parts/:id/offers", get(handlers::list_part_offers))
        .route(
            "/designs",
            get(handlers::list_designs).post(handlers::create_design),
        )
        .route(
            "/designs/:id",
            get(handlers::get_design).patch(handlers::patch_design),
        )
        .route(
            "/designs/:id/intent",
            get(handlers::get_intent).put(handlers::put_intent),
        )
        .route("/designs/:id/research", get(handlers::list_research))
        .route(
            "/designs/:id/research/notes",
            post(handlers::create_research_note),
        )
        .route(
            "/designs/:id/research/annotate",
            post(handlers::create_research_annotation),
        )
        .route(
            "/designs/:id/research/:artifact_id",
            axum::routing::patch(handlers::patch_research_note)
                .delete(handlers::delete_research_note),
        )
        .route("/designs/:id/export", get(handlers::export_design))
        .route(
            "/designs/:id/bom",
            get(handlers::get_bom).put(handlers::put_bom),
        )
        .route("/designs/:id/bom/append", post(handlers::append_bom))
        .route(
            "/designs/:id/schematic",
            get(handlers::get_schematic).put(handlers::put_schematic),
        )
        .route(
            "/designs/:id/schematic/document",
            get(handlers::get_schematic_document)
                .put(handlers::put_schematic_document)
                .layer(DefaultBodyLimit::max(
                    crate::models::MAX_SCHEMATIC_DOCUMENT_JSON_BYTES,
                )),
        )
        .route(
            "/designs/:id/schematic/validate",
            post(handlers::validate_schematic_payload),
        )
        .route("/catalog/resolve_by_mpn", post(handlers::resolve_by_mpn))
        .route("/catalog/provenance", get(handlers::get_symbol_provenance))
        .route_layer(from_fn_with_state(
            st,
            crate::auth::middleware::require_auth,
        ));

    let api = Router::new()
        .route("/health", get(handlers::health))
        .nest(
            "/v1",
            Router::new().nest("/auth", auth_routes).merge(protected),
        )
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    if let Some(dir) = spa_static_dir {
        let index = dir.join("index.html");
        if dir.is_dir() && index.is_file() {
            let index_file = ServeFile::new(index.clone());
            let index_ok = tower::service_fn(move |req: axum::http::Request<Body>| {
                let index = index.clone();
                let uri_path = req.uri().path().to_string();
                async move {
                    if uri_path.starts_with("/v1") || uri_path == "/health" {
                        return Ok::<Response, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::NOT_FOUND)
                                .body(Body::empty())
                                .unwrap(),
                        );
                    }

                    match tokio::fs::read(&index).await {
                        Ok(bytes) => Ok(Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
                            .body(Body::from(bytes))
                            .unwrap()),
                        Err(_) => Ok(Response::builder()
                            .status(StatusCode::INTERNAL_SERVER_ERROR)
                            .body(Body::from("failed to read index.html"))
                            .unwrap()),
                    }
                }
            });

            // Serve static assets when present; for SPA routes (e.g. /app) return index.html with 200.
            return api.fallback_service(
                ServeDir::new(dir)
                    .not_found_service(index_ok)
                    // still allow direct /index.html to be served normally
                    .fallback(index_file),
            );
        }
        tracing::warn!(
            ?dir,
            "TOKITO_STATIC_DIR is not a directory with index.html; SPA hosting disabled"
        );
    }

    api
}

fn build_cors_layer(origins: Vec<String>) -> CorsLayer {
    let mut list = Vec::with_capacity(origins.len());
    for o in origins {
        if let Ok(h) = HeaderValue::from_str(&o) {
            list.push(h);
        } else {
            tracing::warn!(origin = %o, "ignoring invalid CORS origin");
        }
    }
    let layer = CorsLayer::new()
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(tower_http::cors::Any);
    if list.is_empty() {
        return layer;
    }
    layer.allow_origin(AllowOrigin::list(list))
}
