//! Catalog endpoints — thin REST surface over the shared
//! [`tokito_catalog::CatalogGrounding`] client on [`AppState::catalog`].
//!
//! Two Wave C.3 endpoints (docs/HACKATHON_SLICE.md §3.4):
//!
//! - `POST /v1/catalog/resolve_by_mpn` — the "Add part by MPN" affordance.
//!   Body: `{ manufacturer, mpn, package }`. On success, returns the
//!   fully-resolved symbol (including the `.tokito_sym` body geometry the
//!   frontend embeds into `SchematicDocument.lib_symbols` on placement).
//! - `GET /v1/catalog/provenance?lib=&name=` — DS-ViRe evidence trail for
//!   an already-placed generated symbol. Returns the raw provenance JSON
//!   (see docs/CONTRACTS.md §5).
//!
//! Errors from the hosted MCP catalog are mapped to distinct HTTP statuses
//! so the UI can distinguish "not found" from "transport failure" from "the
//! server hasn't been upgraded to expose this tool yet".

use crate::auth::AuthUser;
use crate::error::{AppError, AppResult};
use crate::router::AppState;
use axum::extract::{Query, State};
use axum::Extension;
use axum::Json;
use serde::{Deserialize, Serialize};
use tokito_catalog::{convert_symbol, symbol_format, CatalogError, ResolvedSymbol};

#[derive(Debug, Deserialize)]
pub struct ResolveByMpnRequest {
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
}

#[derive(Debug, Serialize)]
pub struct ResolveByMpnResponse {
    pub lib: String,
    pub name: String,
    pub ref_des: String,
    pub description: String,
    pub keywords: String,
    pub datasheet: String,
    pub footprint: String,
    pub fp_filters: String,
    pub pin_count: u16,
    /// Full symbol geometry — pins + graphics + units. Useful for callers
    /// that want to render or introspect the symbol without re-parsing
    /// `.tokito_sym`.
    pub body: tokito_catalog::SymbolBody,
    /// Serialized `.tokito_sym` s-expression text. Callers embed this
    /// verbatim into `SchematicDocument.lib_symbols` on placement so the
    /// schematic renders identically after save/reopen (HACKATHON_SLICE.md
    /// §3.4).
    pub tokito_sym: String,
}

impl From<&ResolvedSymbol> for ResolveByMpnResponse {
    fn from(s: &ResolvedSymbol) -> Self {
        let symbol = convert_symbol(s);
        Self {
            lib: s.lib.clone(),
            name: s.name.clone(),
            ref_des: s.ref_des.clone(),
            description: s.description.clone(),
            keywords: s.keywords.clone(),
            datasheet: s.datasheet.clone(),
            footprint: s.footprint.clone(),
            fp_filters: s.fp_filters.clone(),
            pin_count: s.body.pins.len() as u16,
            body: s.body.clone(),
            tokito_sym: symbol_format::symbol_to_library_text(&symbol),
        }
    }
}

pub async fn resolve_by_mpn(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthUser>,
    Json(body): Json<ResolveByMpnRequest>,
) -> AppResult<Json<ResolveByMpnResponse>> {
    let manufacturer = body.manufacturer.trim();
    let mpn = body.mpn.trim();
    let package = body.package.trim();
    if manufacturer.is_empty() || mpn.is_empty() || package.is_empty() {
        return Err(AppError::BadRequest(
            "manufacturer, mpn, and package are required".into(),
        ));
    }
    match state
        .catalog
        .resolve_by_mpn(manufacturer, mpn, package)
        .await
    {
        Ok(Some(sym)) => Ok(Json(ResolveByMpnResponse::from(sym.as_ref()))),
        Ok(None) => Err(AppError::NotFound(
            "no published generated revision for that part".into(),
        )),
        Err(e) => Err(map_catalog_err(e)),
    }
}

#[derive(Debug, Deserialize)]
pub struct ProvenanceQuery {
    pub lib: String,
    pub name: String,
}

pub async fn get_symbol_provenance(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthUser>,
    Query(q): Query<ProvenanceQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let lib = q.lib.trim();
    let name = q.name.trim();
    if lib.is_empty() || name.is_empty() {
        return Err(AppError::BadRequest(
            "lib and name query parameters are required".into(),
        ));
    }
    match state.catalog.get_symbol_provenance(lib, name).await {
        Ok(Some(v)) => Ok(Json(v)),
        Ok(None) => Err(AppError::NotFound("no provenance for that symbol".into())),
        Err(e) => Err(map_catalog_err(e)),
    }
}

/// The distinct MCP failure modes each map to a distinct HTTP status so the
/// UI can render a specific message. `Unsupported` is 503 rather than 502
/// because the server is up — it just hasn't been upgraded to expose the
/// tool this build wants. `Config` is 500 (misconfigured client, not the
/// user's fault to see mid-flow).
fn map_catalog_err(e: CatalogError) -> AppError {
    match e {
        CatalogError::Unsupported(name) => {
            AppError::Unavailable(format!("catalog does not expose {name:?}"))
        }
        CatalogError::Network(m) => AppError::Upstream(format!("catalog network: {m}")),
        CatalogError::Server { code, message } => {
            AppError::Upstream(format!("catalog server error {code}: {message}"))
        }
        CatalogError::Protocol(m) => AppError::Upstream(format!("catalog protocol error: {m}")),
        CatalogError::Config(m) => AppError::Any(anyhow::anyhow!("catalog misconfigured: {m}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::AppState;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use serde_json::json;
    use std::sync::Arc;
    use tokito_catalog::{
        Backend, CatalogGrounding, LibInfo, Pin, PinElectrical, PinStyle, ResolvedSymbol,
        SymbolBody, SymbolFlags, SymbolRef,
    };
    use tower::ServiceExt;

    struct StubCatalog {
        pub resolved: Option<ResolvedSymbol>,
        pub provenance: Option<serde_json::Value>,
        pub error: Option<CatalogError>,
    }

    #[async_trait]
    impl CatalogGrounding for StubCatalog {
        async fn search_symbols(
            &self,
            _q: &str,
            _l: u32,
            _f: Option<&str>,
        ) -> Result<Vec<SymbolRef>, CatalogError> {
            Ok(vec![])
        }
        async fn get_symbol(
            &self,
            _l: &str,
            _n: &str,
        ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
            Ok(None)
        }
        async fn list_libraries(&self) -> Result<Vec<LibInfo>, CatalogError> {
            Ok(vec![])
        }
        async fn resolve_by_mpn(
            &self,
            _m: &str,
            _mpn: &str,
            _p: &str,
        ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
            if let Some(e) = self.error.as_ref() {
                return Err(clone_err(e));
            }
            Ok(self.resolved.clone().map(Arc::new))
        }
        async fn get_symbol_provenance(
            &self,
            _l: &str,
            _n: &str,
        ) -> Result<Option<serde_json::Value>, CatalogError> {
            if let Some(e) = self.error.as_ref() {
                return Err(clone_err(e));
            }
            Ok(self.provenance.clone())
        }
        async fn find_compatible(
            &self,
            _m: &str,
            _c: &serde_json::Value,
        ) -> Result<Vec<SymbolRef>, CatalogError> {
            Ok(vec![])
        }
        fn backend_kind(&self) -> Backend {
            Backend::Remote
        }
    }

    fn clone_err(e: &CatalogError) -> CatalogError {
        match e {
            CatalogError::Network(m) => CatalogError::Network(m.clone()),
            CatalogError::Server { code, message } => CatalogError::Server {
                code: *code,
                message: message.clone(),
            },
            CatalogError::Protocol(m) => CatalogError::Protocol(m.clone()),
            CatalogError::Config(m) => CatalogError::Config(m.clone()),
            CatalogError::Unsupported(m) => CatalogError::Unsupported(m.clone()),
        }
    }

    fn tiny_body(pin_count: u8) -> SymbolBody {
        SymbolBody {
            pins: (1..=pin_count)
                .map(|n| Pin {
                    number: n.to_string(),
                    name: format!("P{n}"),
                    electrical: PinElectrical::Passive,
                    style: PinStyle::Line,
                    x: 0,
                    y: i32::from(n) * 100,
                    rotation: 0,
                    length: 100,
                    unit: 1,
                    body_style: 1,
                })
                .collect(),
            graphics: vec![],
            units: vec![],
            props_layout: vec![],
            flags: SymbolFlags::default(),
        }
    }

    fn resolved_fixture() -> ResolvedSymbol {
        ResolvedSymbol {
            lib: "generated:texas_instruments".into(),
            name: "TPS5430DDAR".into(),
            ref_des: "U".into(),
            description: "3A step-down".into(),
            keywords: "buck converter".into(),
            fp_filters: "SO*PowerPAD*".into(),
            datasheet: "https://example.test/ds.pdf".into(),
            footprint: "".into(),
            parent: None,
            body: tiny_body(8),
            tokito_sym: None,
        }
    }

    fn state_with_catalog(catalog: Arc<dyn CatalogGrounding>) -> AppState {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://placeholder")
            .expect("lazy pool");
        AppState {
            pool,
            http: reqwest::Client::new(),
            jwt_secret: "unit-test-jwt-secret".into(),
            llm: None,
            firecrawl: None,
            auth_attempts: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            agent: crate::config::AgentLimits {
                max_iterations: 1,
                max_llm_tokens_per_run: 1,
                default_model: "x".into(),
                retry_on_content_modified: false,
                retry_on_content_modified_max: 2,
            },
            catalog,
            llm_provider: crate::services::llm::build_provider(&crate::config::LlmConfig {
                api_key: String::new(),
                base_url: "https://api.tokito.dev/v1".into(),
            }),
        }
    }

    /// Build a bare axum router that mounts the two catalog handlers with a
    /// pre-authenticated `AuthUser`, so tests can hit them without going
    /// through the real auth middleware.
    fn test_router(state: AppState) -> axum::Router {
        use axum::routing::{get, post};
        use axum::Extension;
        let user = AuthUser {
            user_id: uuid::Uuid::nil(),
            email: "test@example.com".into(),
        };
        axum::Router::new()
            .route("/v1/catalog/resolve_by_mpn", post(resolve_by_mpn))
            .route("/v1/catalog/provenance", get(get_symbol_provenance))
            .layer(Extension(user))
            .with_state(state)
    }

    #[tokio::test]
    async fn resolve_by_mpn_returns_symbol_on_hit() {
        let stub = Arc::new(StubCatalog {
            resolved: Some(resolved_fixture()),
            provenance: None,
            error: None,
        });
        let app = test_router(state_with_catalog(stub));
        let req = Request::builder()
            .method("POST")
            .uri("/v1/catalog/resolve_by_mpn")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "manufacturer": "Texas Instruments",
                    "mpn": "TPS5430DDAR",
                    "package": "SO-PowerPAD-8",
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["lib"], "generated:texas_instruments");
        assert_eq!(v["name"], "TPS5430DDAR");
        assert_eq!(v["pin_count"], 8);
        // Body geometry rides along so the client can render without
        // re-parsing.
        assert_eq!(v["body"]["pins"].as_array().unwrap().len(), 8);
        // The serialized `.tokito_sym` is what the client embeds into
        // SchematicDocument.lib_symbols on placement.
        let sym_text = v["tokito_sym"].as_str().unwrap();
        assert!(
            sym_text.contains("(kicad_symbol_lib") || sym_text.contains("(symbol"),
            "expected a .tokito_sym s-expression, got: {sym_text}"
        );
        assert!(sym_text.contains("TPS5430DDAR"));
    }

    #[tokio::test]
    async fn resolve_by_mpn_maps_none_to_404() {
        let stub = Arc::new(StubCatalog {
            resolved: None,
            provenance: None,
            error: None,
        });
        let app = test_router(state_with_catalog(stub));
        let req = Request::builder()
            .method("POST")
            .uri("/v1/catalog/resolve_by_mpn")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "manufacturer": "Unknown",
                    "mpn": "GHOST",
                    "package": "NONE",
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn resolve_by_mpn_rejects_blank_fields() {
        let stub = Arc::new(StubCatalog {
            resolved: None,
            provenance: None,
            error: None,
        });
        let app = test_router(state_with_catalog(stub));
        let req = Request::builder()
            .method("POST")
            .uri("/v1/catalog/resolve_by_mpn")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "manufacturer": "TI", "mpn": "  ", "package": "SO-8" }).to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn resolve_by_mpn_maps_unsupported_to_503() {
        let stub = Arc::new(StubCatalog {
            resolved: None,
            provenance: None,
            error: Some(CatalogError::Unsupported("resolve_by_mpn".into())),
        });
        let app = test_router(state_with_catalog(stub));
        let req = Request::builder()
            .method("POST")
            .uri("/v1/catalog/resolve_by_mpn")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "manufacturer": "TI", "mpn": "X", "package": "P" }).to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn resolve_by_mpn_maps_network_to_502() {
        let stub = Arc::new(StubCatalog {
            resolved: None,
            provenance: None,
            error: Some(CatalogError::Network("timeout".into())),
        });
        let app = test_router(state_with_catalog(stub));
        let req = Request::builder()
            .method("POST")
            .uri("/v1/catalog/resolve_by_mpn")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "manufacturer": "TI", "mpn": "X", "package": "P" }).to_string(),
            ))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn get_symbol_provenance_returns_json_on_hit() {
        let expected = json!({
            "revision_id": "gen_sha256_abc",
            "part_id": { "manufacturer_norm": "texas_instruments", "mpn": "TPS5430DDAR", "package": "SO-PowerPAD-8" },
            "status": "published",
        });
        let stub = Arc::new(StubCatalog {
            resolved: None,
            provenance: Some(expected.clone()),
            error: None,
        });
        let app = test_router(state_with_catalog(stub));
        let req = Request::builder()
            .method("GET")
            .uri("/v1/catalog/provenance?lib=generated:texas_instruments&name=TPS5430DDAR")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        let got: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(got, expected);
    }

    #[tokio::test]
    async fn get_symbol_provenance_maps_none_to_404() {
        let stub = Arc::new(StubCatalog {
            resolved: None,
            provenance: None,
            error: None,
        });
        let app = test_router(state_with_catalog(stub));
        let req = Request::builder()
            .method("GET")
            .uri("/v1/catalog/provenance?lib=generated:x&name=Y")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn get_symbol_provenance_rejects_blank_query() {
        let stub = Arc::new(StubCatalog {
            resolved: None,
            provenance: None,
            error: None,
        });
        let app = test_router(state_with_catalog(stub));
        let req = Request::builder()
            .method("GET")
            .uri("/v1/catalog/provenance?lib=&name=Y")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }
}
