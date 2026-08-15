mod gateway;
mod waitlist;

use axum::{
    extract::DefaultBodyLimit,
    http::{header, HeaderValue, Method, StatusCode},
    response::Html,
    routing::{get, post},
    Json, Router,
};
use gateway::{metered_chat_completions, metered_responses, GatewayContext};
use serde::Serialize;
use std::net::SocketAddr;
use std::sync::Arc;
use tokito_ai_auth::{
    auth_from_env, auth_me, github_callback, github_start, google_callback, google_start,
    oauth_exchange, oauth_from_env, otp_request, otp_verify, AuthState, OauthState,
};
use tokito_ai_billing::{
    billing_from_env, billing_status, billing_webhook, create_subscription, BillingState,
};
use tokito_ai_catalog_ingestion::{
    get_generated_revision, ingest_generated, ingestion_from_env, IngestionState, MAX_INGEST_BYTES,
};
use tokito_ai_companion::{
    bootstrap, companion_from_env, create_proposal, decide_proposal, events, get_artifact,
    get_project, list_projects, list_proposals, put_artifact, put_project, register_device,
    submit_command, CompanionState,
};
use tokito_ai_dsvire_api::{dsvire_api_from_env, routes as dsvire_routes};
use tokito_ai_dsvire_worker::{Worker, WorkerConfig};
use tokito_ai_llm_gateway::{GatewayConfig, GatewayState};
use tokito_ai_metering::Entitlements;
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};
use waitlist::{join_waitlist, WaitlistStore};

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    service: &'static str,
    version: &'static str,
}

pub fn app(
    ctx: Arc<GatewayContext>,
    waitlist: Option<Arc<WaitlistStore>>,
    auth: Option<Arc<AuthState>>,
    oauth: Option<Arc<OauthState>>,
    billing: Option<Arc<BillingState>>,
    companion: Option<Arc<CompanionState>>,
) -> Router {
    let cors = build_cors(&ctx.gateway.config.cors_origins);

    let gateway_routes = Router::new()
        .route("/v1/chat/completions", post(metered_chat_completions))
        .route("/v1/responses", post(metered_responses))
        .with_state(ctx);

    let auth_routes = Router::new()
        .route("/v1/auth/otp/request", post(otp_request))
        .route("/v1/auth/otp/verify", post(otp_verify))
        .route("/v1/auth/me", get(auth_me))
        .with_state(auth);

    let oauth_routes = Router::new()
        .route("/v1/auth/oauth/google/start", get(google_start))
        .route("/v1/auth/oauth/google/callback", get(google_callback))
        .route("/v1/auth/oauth/github/start", get(github_start))
        .route("/v1/auth/oauth/github/callback", get(github_callback))
        .route("/v1/auth/oauth/exchange", post(oauth_exchange))
        .with_state(oauth);

    let billing_routes = Router::new()
        .route("/v1/billing/subscription", post(create_subscription))
        .route("/v1/billing/status", get(billing_status))
        .route("/v1/billing/webhook", post(billing_webhook))
        .with_state(billing);

    let companion_routes = Router::new()
        .route("/v1/companion/devices", post(register_device))
        .route("/v1/companion/bootstrap", get(bootstrap))
        .route("/v1/companion/commands", post(submit_command))
        .route("/v1/companion/events", get(events))
        .route("/v1/companion/projects", get(list_projects))
        .route(
            "/v1/companion/projects/:project_id",
            axum::routing::put(put_project).get(get_project),
        )
        .route(
            "/v1/companion/projects/:project_id/artifacts/:name",
            axum::routing::put(put_artifact).get(get_artifact),
        )
        .route(
            "/v1/companion/projects/:project_id/proposals",
            post(create_proposal).get(list_proposals),
        )
        .route(
            "/v1/companion/projects/:project_id/proposals/:proposal_id/decision",
            post(decide_proposal),
        )
        .with_state(companion);

    Router::new()
        .route("/", get(landing))
        .route("/health", get(health))
        .route("/v1/health", get(health))
        .route("/v1/waitlist", post(join_waitlist))
        .with_state(waitlist)
        .merge(auth_routes)
        .merge(oauth_routes)
        .merge(gateway_routes)
        .merge(billing_routes)
        .merge(companion_routes)
        .layer(cors)
        .layer(TraceLayer::new_for_http())
}

/// The generated-symbol pipeline surface (Wave C.1).
///
/// Kept as its own router rather than another `app()` parameter so the ingest
/// body limit stays attached to the one route that needs it: everything posted
/// here is model output derived from an untrusted PDF, while the rest of the API
/// takes small, hand-shaped bodies.
pub fn generated_routes(ingestion: Option<Arc<IngestionState>>) -> Router {
    Router::new()
        .route(
            "/v1/generated/ingest",
            post(ingest_generated).layer(DefaultBodyLimit::max(MAX_INGEST_BYTES)),
        )
        .route("/v1/generated/:revision_id", get(get_generated_revision))
        .with_state(ingestion)
}

async fn landing() -> Html<&'static str> {
    Html(include_str!("../assets/index.html"))
}

async fn health() -> (StatusCode, Json<HealthResponse>) {
    (
        StatusCode::OK,
        Json(HealthResponse {
            status: "ok",
            service: "tokito-ai-api",
            version: env!("CARGO_PKG_VERSION"),
        }),
    )
}

fn build_cors(origins: &[String]) -> CorsLayer {
    if origins.is_empty() {
        return CorsLayer::new();
    }
    let allowed: Vec<HeaderValue> = origins.iter().filter_map(|o| o.parse().ok()).collect();
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(allowed))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::ACCEPT,
            header::HeaderName::from_static("idempotency-key"),
        ])
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let config = GatewayConfig::from_env().expect("gateway configuration");
    let gateway = Arc::new(GatewayState::new(config.clone()).expect("build upstream HTTP client"));
    let entitlements = Entitlements::from_env();
    let accounts = GatewayContext::accounts_from_env();
    if entitlements.require_auth && accounts.is_none() {
        panic!(
            "TOKITO_AI_REQUIRE_AUTH is enabled, but the JWT/account/metering backend could not be initialized"
        );
    }
    let ctx = Arc::new(GatewayContext {
        gateway,
        entitlements: entitlements.clone(),
        accounts,
    });
    let waitlist = waitlist::store_from_env();
    let auth = auth_from_env();
    // OAuth + billing share the accounts store with auth (same tokito-ai.sqlite).
    let oauth = oauth_from_env(auth.as_ref().map(|a| a.store.clone()));
    let billing = billing_from_env(auth.as_ref().map(|a| a.store.clone()));
    let companion = companion_from_env();
    let ingestion = ingestion_from_env();
    let dsvire_api = dsvire_api_from_env();
    if let (Some(dsvire_state), Some(companion_state)) = (&dsvire_api, &companion) {
        let sink: Arc<dyn tokito_ai_dsvire_jobs::JobUpdateSink> = companion_state.store.clone();
        dsvire_state.attach_update_sink(sink);
    }
    let worker_runtime = match WorkerConfig::from_env().expect("DS-ViRe worker configuration") {
        Some(worker_config) => {
            let dsvire_state = dsvire_api
                .as_ref()
                .expect("DS-ViRe worker requires the upload/job store");
            let ingestion_state = ingestion
                .as_ref()
                .expect("DS-ViRe worker requires the generated-symbol store");
            let mut worker = Worker::new(
                worker_config,
                dsvire_state.job_store(),
                dsvire_state.blob_store(),
                Arc::clone(&ingestion_state.store),
            )
            .expect("initialize DS-ViRe worker");
            if let Some(companion_state) = &companion {
                let sink: Arc<dyn tokito_ai_dsvire_jobs::JobUpdateSink> =
                    companion_state.store.clone();
                worker = worker.with_update_sink(sink);
            }
            let runtime = worker.start();
            dsvire_state.attach_worker(runtime.health());
            Some(runtime)
        }
        None => None,
    };

    let addr: SocketAddr = std::env::var("TOKITO_AI_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8080".into())
        .parse()
        .expect("TOKITO_AI_ADDR must be host:port");

    tracing::info!(
        upstream = %config.upstream_base_url,
        gateway_auth = config.gateway_api_key.is_some(),
        cors_origins = config.cors_origins.len(),
        waitlist = waitlist.is_some(),
        auth = auth.is_some(),
        oauth = oauth.is_some(),
        billing = billing.is_some(),
        companion = companion.is_some(),
        catalog_ingestion = ingestion.is_some(),
        dsvire_upload_api = dsvire_api.is_some(),
        dsvire_worker = worker_runtime.is_some(),
        require_auth = entitlements.require_auth,
        metering = ctx.accounts.is_some(),
        %addr,
        "starting tokito-ai-api"
    );

    let dsvire_http = dsvire_routes(dsvire_api)
        .layer(build_cors(&config.cors_origins))
        .layer(TraceLayer::new_for_http());
    let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
    let server = axum::serve(
        listener,
        app(ctx, waitlist, auth, oauth, billing, companion)
            .merge(generated_routes(ingestion))
            .merge(dsvire_http),
    )
    .with_graceful_shutdown(shutdown_signal());
    let result = server.await;
    if let Some(runtime) = worker_runtime {
        runtime.shutdown().await;
    }
    result.expect("serve");
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.expect("install Ctrl-C handler"),
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c()
        .await
        .expect("install Ctrl-C handler");
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn test_gateway() -> Arc<GatewayContext> {
        let gateway = Arc::new(
            GatewayState::new(GatewayConfig {
                upstream_base_url: "https://api.x.ai/v1".into(),
                provider: tokito_ai_llm_gateway::Provider::OpenAiCompat,
                upstream_api_key: "test-upstream".into(),
                gateway_api_key: None,
                cors_origins: vec![],
                connect_timeout: std::time::Duration::from_secs(1),
                read_timeout: std::time::Duration::from_secs(1),
            })
            .expect("client"),
        );
        Arc::new(GatewayContext {
            gateway,
            entitlements: Entitlements::from_env(),
            accounts: None,
        })
    }

    fn test_waitlist() -> Option<Arc<WaitlistStore>> {
        Some(Arc::new(WaitlistStore::open_in_memory().expect("store")))
    }

    fn test_auth() -> Option<Arc<AuthState>> {
        use tokito_ai_auth::{AuthStore, LogMailer};
        Some(Arc::new(AuthState::new(
            Arc::new(AuthStore::open_in_memory().expect("auth store")),
            Arc::new(LogMailer),
            "test-secret".into(),
        )))
    }

    /// Billing is not wired for these general-purpose route tests — the
    /// billing crate's own tests (in `crates/billing`) and the dedicated
    /// `billing` test module below cover its behaviour.
    fn test_billing() -> Option<Arc<BillingState>> {
        None
    }

    fn test_companion() -> Option<Arc<CompanionState>> {
        None
    }

    /// OAuth is not wired for these general-purpose route tests; the dedicated
    /// `oauth` test module below covers it against fake provider servers.
    fn test_oauth() -> Option<Arc<OauthState>> {
        None
    }

    fn post_json(path: &str, body: &str) -> axum::http::Request<Body> {
        axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap()
    }

    #[tokio::test]
    async fn health_endpoints_return_ok_json() {
        for path in ["/health", "/v1/health"] {
            let response = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(
                axum::http::Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), 200);
            let body = response.into_body().collect().await.unwrap().to_bytes();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["status"], "ok");
            assert_eq!(json["service"], "tokito-ai-api");
        }
    }

    #[tokio::test]
    async fn root_serves_landing_page() {
        let response = app(
            test_gateway(),
            test_waitlist(),
            test_auth(),
            test_oauth(),
            test_billing(),
            test_companion(),
        )
        .oneshot(
            axum::http::Request::builder()
                .uri("/")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), 200);
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        assert!(content_type.starts_with("text/html"), "{content_type}");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("tokito"));
        assert!(html.contains("/v1/waitlist"));
    }

    #[tokio::test]
    async fn waitlist_accepts_new_and_duplicate_emails() {
        let app = app(
            test_gateway(),
            test_waitlist(),
            test_auth(),
            test_oauth(),
            test_billing(),
            test_companion(),
        );
        for _ in 0..2 {
            let response = app
                .clone()
                .oneshot(post_json("/v1/waitlist", r#"{"email":"Joel@Example.com"}"#))
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let body = response.into_body().collect().await.unwrap().to_bytes();
            let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["status"], "ok");
        }
    }

    #[tokio::test]
    async fn waitlist_rejects_invalid_email() {
        let response = app(
            test_gateway(),
            test_waitlist(),
            test_auth(),
            test_oauth(),
            test_billing(),
            test_companion(),
        )
        .oneshot(post_json("/v1/waitlist", r#"{"email":"not-an-email"}"#))
        .await
        .unwrap();
        assert_eq!(response.status(), 422);
    }

    #[tokio::test]
    async fn waitlist_without_store_returns_503() {
        let response = app(
            test_gateway(),
            None,
            test_auth(),
            test_oauth(),
            test_billing(),
            test_companion(),
        )
        .oneshot(post_json("/v1/waitlist", r#"{"email":"joel@example.com"}"#))
        .await
        .unwrap();
        assert_eq!(response.status(), 503);
    }

    async fn body_json(response: axum::response::Response) -> serde_json::Value {
        let body = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn otp_request_always_returns_ok() {
        let app = app(
            test_gateway(),
            test_waitlist(),
            test_auth(),
            test_oauth(),
            test_billing(),
            test_companion(),
        );
        // Valid email.
        let response = app
            .clone()
            .oneshot(post_json(
                "/v1/auth/otp/request",
                r#"{"email":"joel@example.com"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(body_json(response).await["status"], "ok");
        // Unknown-shaped email still 200 (no enumeration).
        let response = app
            .oneshot(post_json(
                "/v1/auth/otp/request",
                r#"{"email":"not-an-email"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
    }

    #[tokio::test]
    async fn me_returns_plan_for_valid_token() {
        // Exercise the wired /v1/auth/me route with a freshly-issued token.
        // (The OTP request→verify path itself is covered by the auth crate's
        // unit tests, which can read the code from a MockMailer.)
        let auth = test_auth();
        let app = app(
            test_gateway(),
            test_waitlist(),
            auth.clone(),
            test_oauth(),
            test_billing(),
            test_companion(),
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let token = {
            let st = auth.as_ref().unwrap();
            st.store.upsert_user("joel@example.com").unwrap();
            tokito_ai_auth::issue_token(&st.jwt_secret, "joel@example.com", "free", now).unwrap()
        };
        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/auth/me")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let json = body_json(response).await;
        assert_eq!(json["email"], "joel@example.com");
        assert_eq!(json["plan"], "free");
    }

    #[tokio::test]
    async fn me_without_token_returns_401() {
        let response = app(
            test_gateway(),
            test_waitlist(),
            test_auth(),
            test_oauth(),
            test_billing(),
            test_companion(),
        )
        .oneshot(
            axum::http::Request::builder()
                .uri("/v1/auth/me")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), 401);
        assert_eq!(body_json(response).await["status"], "unauthorized");
    }

    #[tokio::test]
    async fn auth_routes_503_when_disabled() {
        let app = app(
            test_gateway(),
            test_waitlist(),
            None,
            test_oauth(),
            test_billing(),
            test_companion(),
        );
        let request = app
            .clone()
            .oneshot(post_json(
                "/v1/auth/otp/request",
                r#"{"email":"joel@example.com"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(request.status(), 503);
        let verify = app
            .clone()
            .oneshot(post_json(
                "/v1/auth/otp/verify",
                r#"{"email":"joel@example.com","code":"000000"}"#,
            ))
            .await
            .unwrap();
        assert_eq!(verify.status(), 503);
        let me = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/auth/me")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(me.status(), 503);
    }

    // ---- Entitlements + metering end-to-end ---------------------------------

    mod metered {
        use super::*;
        use axum::body::Bytes;
        use axum::response::Response;
        use axum::routing::post as axum_post;
        use tokito_ai_metering::{Entitlements, MeteringStore};

        const JWT_SECRET: &str = "e2e-secret";

        /// Canned non-streaming chat-completions body with usage.
        const CHAT_JSON: &str = r#"{"id":"x","object":"chat.completion","choices":[{"message":{"role":"assistant","content":"hi"}}],"usage":{"prompt_tokens":40,"completion_tokens":10}}"#;

        /// Spawn a fake upstream on an ephemeral port. It answers
        /// `/chat/completions` with either canned JSON or a canned SSE stream
        /// (when the request body sets `"stream":true`), and returns its base
        /// URL like `http://127.0.0.1:PORT`.
        async fn spawn_fake_upstream() -> String {
            async fn chat(body: Bytes) -> Response {
                let streaming = serde_json::from_slice::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|v| v.get("stream").and_then(|s| s.as_bool()))
                    .unwrap_or(false);
                if streaming {
                    let sse = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":10}}\n\n",
                        "data: [DONE]\n\n",
                    );
                    let mut resp = Response::new(Body::from(sse));
                    resp.headers_mut()
                        .insert(header::CONTENT_TYPE, "text/event-stream".parse().unwrap());
                    resp
                } else {
                    let mut resp = Response::new(Body::from(CHAT_JSON));
                    resp.headers_mut()
                        .insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
                    resp
                }
            }

            let upstream = Router::new().route("/chat/completions", axum_post(chat));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, upstream).await.unwrap();
            });
            format!("http://{addr}")
        }

        fn ctx_with(
            upstream: &str,
            entitlements: Entitlements,
            store: Arc<MeteringStore>,
            accounts_store: Arc<tokito_ai_auth::AuthStore>,
        ) -> Arc<GatewayContext> {
            let gateway = Arc::new(
                GatewayState::new(GatewayConfig {
                    upstream_base_url: upstream.to_string(),
                    provider: tokito_ai_llm_gateway::Provider::detect_from_base_url(upstream),
                    upstream_api_key: "test-upstream".into(),
                    gateway_api_key: None,
                    cors_origins: vec![],
                    connect_timeout: std::time::Duration::from_secs(2),
                    read_timeout: std::time::Duration::from_secs(5),
                })
                .expect("client"),
            );
            Arc::new(GatewayContext {
                gateway,
                entitlements,
                accounts: Some(gateway::Accounts {
                    jwt_secret: JWT_SECRET.into(),
                    store,
                    accounts_store,
                }),
            })
        }

        fn now() -> i64 {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64
        }

        /// Issue a JWT for `email` and register the account (with `plan`) in
        /// `accounts_store`. Since plan enforcement now reads the *current*
        /// plan from the account store rather than the JWT claim, tests must
        /// seed that store to get the plan they expect enforced.
        fn token(accounts_store: &tokito_ai_auth::AuthStore, email: &str, plan: &str) -> String {
            accounts_store.upsert_user(email).unwrap();
            accounts_store.set_plan(email, plan).unwrap();
            tokito_ai_auth::issue_token(JWT_SECRET, email, plan, now()).unwrap()
        }

        fn chat_request(
            model: &str,
            stream: bool,
            bearer: Option<&str>,
        ) -> axum::http::Request<Body> {
            let mut b = axum::http::Request::builder()
                .method("POST")
                .uri("/v1/chat/completions")
                .header("content-type", "application/json");
            if let Some(t) = bearer {
                b = b.header("authorization", format!("Bearer {t}"));
            }
            b.body(Body::from(format!(
                r#"{{"model":"{model}","stream":{stream}}}"#
            )))
            .unwrap()
        }

        fn test_accounts_store() -> Arc<tokito_ai_auth::AuthStore> {
            Arc::new(tokito_ai_auth::AuthStore::open_in_memory().unwrap())
        }

        #[tokio::test]
        async fn requires_auth_rejects_missing_token() {
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            let ent = Entitlements::new(true, vec![], 0, vec![], 0);
            let ctx = ctx_with(&upstream, ent, store, accounts_store);
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", false, None))
            .await
            .unwrap();
            assert_eq!(response.status(), 401);
            let json = body_json(response).await;
            assert_eq!(json["error"]["code"], "unauthorized");
        }

        #[tokio::test]
        async fn requires_auth_rejects_invalid_token() {
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            let ent = Entitlements::new(true, vec![], 0, vec![], 0);
            let ctx = ctx_with(&upstream, ent, store, accounts_store);
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", false, Some("not-a-jwt")))
            .await
            .unwrap();
            assert_eq!(response.status(), 401);
            let json = body_json(response).await;
            assert_eq!(json["error"]["code"], "unauthorized");
        }

        #[tokio::test]
        async fn requires_auth_fails_closed_without_accounts_backend() {
            let upstream = spawn_fake_upstream().await;
            let entitlements = Entitlements::new(true, vec![], 0, vec![], 0);
            let gateway = Arc::new(
                GatewayState::new(GatewayConfig {
                    upstream_base_url: upstream.clone(),
                    provider: tokito_ai_llm_gateway::Provider::detect_from_base_url(&upstream),
                    upstream_api_key: "test-upstream".into(),
                    gateway_api_key: None,
                    cors_origins: vec![],
                    connect_timeout: std::time::Duration::from_secs(2),
                    read_timeout: std::time::Duration::from_secs(5),
                })
                .expect("client"),
            );
            let ctx = Arc::new(GatewayContext {
                gateway,
                entitlements,
                accounts: None,
            });
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", false, None))
            .await
            .unwrap();
            assert_eq!(response.status(), 401);
            let json = body_json(response).await;
            assert_eq!(json["error"]["code"], "unauthorized");
        }

        #[tokio::test]
        async fn disallowed_model_returns_403() {
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            // Free plan may only call "grok-mini".
            let ent = Entitlements::new(true, vec!["grok-mini".into()], 0, vec![], 0);
            let bearer = token(&accounts_store, "u@b.co", "free");
            let ctx = ctx_with(&upstream, ent, store, accounts_store);
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok-4-heavy", false, Some(&bearer)))
            .await
            .unwrap();
            assert_eq!(response.status(), 403);
            let json = body_json(response).await;
            assert_eq!(json["error"]["code"], "model_not_allowed");
        }

        #[tokio::test]
        async fn budget_exhausted_returns_429() {
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            // Pre-insert usage above the free cap of 100 tokens.
            store.record("u@b.co", "grok", 80, 40).unwrap();
            let ent = Entitlements::new(true, vec![], 100, vec![], 0);
            let bearer = token(&accounts_store, "u@b.co", "free");
            let ctx = ctx_with(&upstream, ent, store, accounts_store);
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", false, Some(&bearer)))
            .await
            .unwrap();
            assert_eq!(response.status(), 429);
            let json = body_json(response).await;
            assert_eq!(json["error"]["code"], "budget_exhausted");
        }

        #[tokio::test]
        async fn request_rate_limit_returns_429_with_retry_after() {
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            let ent = Entitlements::new(true, vec![], 0, vec![], 0).with_rate_limits(1, 1, 60);
            let bearer = token(&accounts_store, "u@b.co", "free");
            let ctx = ctx_with(&upstream, ent, store, accounts_store);

            let first = app(
                ctx.clone(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", false, Some(&bearer)))
            .await
            .unwrap();
            assert_eq!(first.status(), 200);

            let second = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", false, Some(&bearer)))
            .await
            .unwrap();
            assert_eq!(second.status(), 429);
            assert!(second.headers().contains_key(header::RETRY_AFTER));
            let json = body_json(second).await;
            assert_eq!(json["error"]["code"], "rate_limited");
        }

        /// Poll the store until `email` has recorded usage, or time out.
        async fn wait_for_usage(store: &MeteringStore, email: &str) -> i64 {
            for _ in 0..50 {
                let total = store.tokens_this_month(email).unwrap();
                if total > 0 {
                    return total;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            store.tokens_this_month(email).unwrap()
        }

        #[tokio::test]
        async fn successful_non_streaming_call_records_usage() {
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            let ent = Entitlements::new(true, vec![], 1_000_000, vec![], 0);
            let bearer = token(&accounts_store, "u@b.co", "free");
            let ctx = ctx_with(&upstream, ent, store.clone(), accounts_store);
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", false, Some(&bearer)))
            .await
            .unwrap();
            assert_eq!(response.status(), 200);
            // Drain the body so the metered wrapper reaches end-of-stream.
            let _ = response.into_body().collect().await.unwrap().to_bytes();
            let total = wait_for_usage(&store, "u@b.co").await;
            assert_eq!(total, 50); // 40 prompt + 10 completion
        }

        #[tokio::test]
        async fn successful_streaming_call_records_usage_from_final_chunk() {
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            let ent = Entitlements::new(true, vec![], 1_000_000, vec![], 0);
            let bearer = token(&accounts_store, "u@b.co", "free");
            let ctx = ctx_with(&upstream, ent, store.clone(), accounts_store);
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", true, Some(&bearer)))
            .await
            .unwrap();
            assert_eq!(response.status(), 200);
            let body = response.into_body().collect().await.unwrap().to_bytes();
            // Client still sees the full SSE stream, untouched.
            assert!(std::str::from_utf8(&body).unwrap().contains("[DONE]"));
            let total = wait_for_usage(&store, "u@b.co").await;
            assert_eq!(total, 50);
        }

        #[tokio::test]
        async fn anonymous_request_passes_through_when_auth_optional() {
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            // require_auth = false: no token needed, nothing metered.
            let ent = Entitlements::new(false, vec![], 100, vec![], 0);
            let ctx = ctx_with(&upstream, ent, store.clone(), accounts_store);
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok", false, None))
            .await
            .unwrap();
            assert_eq!(response.status(), 200);
            let _ = response.into_body().collect().await.unwrap().to_bytes();
            // Anonymous traffic is never recorded.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            assert_eq!(store.tokens_this_month("u@b.co").unwrap(), 0);
        }

        #[tokio::test]
        async fn plan_upgrade_via_set_plan_applies_without_reissuing_token() {
            // Fresh-plan-read regression test: a JWT is issued while the user
            // is on 'free', then the account is upgraded to 'pro' via
            // set_plan (as billing's webhook handler would do) *without*
            // reissuing the token. The already-issued token must now be
            // enforced as 'pro', proving the entitlement path reads the
            // store rather than trusting the stale claim.
            let upstream = spawn_fake_upstream().await;
            let store = Arc::new(MeteringStore::open_in_memory().unwrap());
            let accounts_store = test_accounts_store();
            // Free plan may only call "grok-mini"; pro has no restriction.
            let ent = Entitlements::new(true, vec!["grok-mini".into()], 0, vec![], 0);
            let bearer = token(&accounts_store, "u@b.co", "free");

            // Would be rejected on the free plan.
            let ctx = ctx_with(
                &upstream,
                ent.clone(),
                store.clone(),
                accounts_store.clone(),
            );
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok-4-heavy", false, Some(&bearer)))
            .await
            .unwrap();
            assert_eq!(response.status(), 403);

            // Upgrade in the store — same JWT, no re-login.
            accounts_store.set_plan("u@b.co", "pro").unwrap();

            let ctx = ctx_with(&upstream, ent, store, accounts_store);
            let response = app(
                ctx,
                test_waitlist(),
                test_auth(),
                test_oauth(),
                test_billing(),
                test_companion(),
            )
            .oneshot(chat_request("grok-4-heavy", false, Some(&bearer)))
            .await
            .unwrap();
            assert_eq!(response.status(), 200);
        }
    }

    // ---- Billing (Razorpay subscriptions) ------------------------------------

    mod billing {
        use super::*;
        use axum::routing::post as axum_post;
        use hmac::{Hmac, Mac};
        use sha2::Sha256;
        use tokito_ai_auth::AuthStore;
        use tokito_ai_billing::{billing_from_env, RazorpayClient};

        const JWT_SECRET: &str = "billing-e2e-secret";
        const WEBHOOK_SECRET: &str = "whsec-test";
        const PLAN_ID: &str = "plan_test123";

        /// Spawn a fake Razorpay upstream on an ephemeral port. Answers
        /// `POST /v1/subscriptions` with canned JSON carrying an id and a
        /// short_url, mirroring Razorpay's real response shape.
        async fn spawn_fake_razorpay() -> String {
            async fn create_subscription() -> (StatusCode, Json<serde_json::Value>) {
                let body = serde_json::json!({
                    "id": "sub_fake123",
                    "status": "created",
                    "short_url": "https://rzp.io/i/fake123",
                });
                (StatusCode::OK, Json(body))
            }
            let upstream = Router::new().route("/v1/subscriptions", axum_post(create_subscription));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, upstream).await.unwrap();
            });
            format!("http://{addr}")
        }

        fn accounts_store() -> Arc<AuthStore> {
            Arc::new(AuthStore::open_in_memory().unwrap())
        }

        /// Build billing state directly (bypassing env vars, mirroring
        /// `billing_from_env`'s wiring) so tests can point at the fake
        /// upstream and use a fixed webhook secret.
        fn billing_state(razorpay_base_url: &str, store: Arc<AuthStore>) -> Arc<BillingState> {
            let client = RazorpayClient::new(
                razorpay_base_url.to_string(),
                "key_id".into(),
                "key_secret".into(),
            )
            .unwrap();
            Arc::new(BillingState::new(
                client,
                PLAN_ID.into(),
                WEBHOOK_SECRET.into(),
                JWT_SECRET.into(),
                store,
            ))
        }

        fn token(store: &AuthStore, email: &str, plan: &str) -> String {
            store.upsert_user(email).unwrap();
            store.set_plan(email, plan).unwrap();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs() as i64;
            tokito_ai_auth::issue_token(JWT_SECRET, email, plan, now).unwrap()
        }

        fn sign(secret: &str, body: &[u8]) -> String {
            let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
            mac.update(body);
            hex::encode(mac.finalize().into_bytes())
        }

        fn webhook_request(body: &str, signature: Option<&str>) -> axum::http::Request<Body> {
            let mut b = axum::http::Request::builder()
                .method("POST")
                .uri("/v1/billing/webhook")
                .header("content-type", "application/json");
            if let Some(sig) = signature {
                b = b.header("X-Razorpay-Signature", sig);
            }
            b.body(Body::from(body.to_owned())).unwrap()
        }

        fn activated_event(subscription_id: &str, email: Option<&str>) -> String {
            let notes = match email {
                Some(e) => format!(r#"{{"email":"{e}"}}"#),
                None => "{}".to_string(),
            };
            format!(
                r#"{{"event":"subscription.activated","payload":{{"subscription":{{"entity":{{"id":"{subscription_id}","notes":{notes}}}}}}}}}"#
            )
        }

        fn cancelled_event(subscription_id: &str) -> String {
            format!(
                r#"{{"event":"subscription.cancelled","payload":{{"subscription":{{"entity":{{"id":"{subscription_id}","notes":{{}}}}}}}}}}"#
            )
        }

        // ---- POST /v1/billing/subscription ---------------------------------

        #[tokio::test]
        async fn subscription_create_stores_row_and_returns_checkout_url() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            let bearer = token(&store, "u@b.co", "free");
            let billing = Some(billing_state(&razorpay, store.clone()));

            let response = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            )
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/v1/billing/subscription")
                    .header("authorization", format!("Bearer {bearer}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), 200);
            let json = body_json(response).await;
            assert_eq!(json["subscription_id"], "sub_fake123");
            assert_eq!(json["short_url"], "https://rzp.io/i/fake123");

            let found = store.find_email_by_subscription("sub_fake123").unwrap();
            assert_eq!(found, Some("u@b.co".to_string()));
        }

        #[tokio::test]
        async fn subscription_create_without_token_401() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            let billing = Some(billing_state(&razorpay, store));

            let response = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            )
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/v1/billing/subscription")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), 401);
            assert_eq!(body_json(response).await["status"], "unauthorized");
        }

        #[tokio::test]
        async fn billing_routes_503_when_env_unset() {
            let response = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                None,
                test_companion(),
            )
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/v1/billing/subscription")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), 503);
            assert_eq!(body_json(response).await["status"], "billing_unavailable");

            let status = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                None,
                test_companion(),
            )
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/billing/status")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(status.status(), 503);

            let webhook = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                None,
                test_companion(),
            )
            .oneshot(webhook_request("{}", Some("deadbeef")))
            .await
            .unwrap();
            assert_eq!(webhook.status(), 503);
        }

        // ---- GET /v1/billing/status -----------------------------------------

        #[tokio::test]
        async fn status_reports_plan_and_latest_subscription() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            let bearer = token(&store, "u@b.co", "free");
            store
                .upsert_subscription("u@b.co", "sub_1", "activated", 100)
                .unwrap();
            store.set_plan("u@b.co", "pro").unwrap();
            let billing = Some(billing_state(&razorpay, store));

            let response = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            )
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/billing/status")
                    .header("authorization", format!("Bearer {bearer}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), 200);
            let json = body_json(response).await;
            assert_eq!(json["email"], "u@b.co");
            assert_eq!(json["plan"], "pro");
            assert_eq!(json["subscription_id"], "sub_1");
            assert_eq!(json["subscription_status"], "activated");
        }

        // ---- POST /v1/billing/webhook ----------------------------------------

        #[tokio::test]
        async fn webhook_activated_upgrades_plan_to_pro() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            store.upsert_user("u@b.co").unwrap();
            store
                .upsert_subscription("u@b.co", "sub_1", "created", 100)
                .unwrap();
            let billing = Some(billing_state(&razorpay, store.clone()));
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            );

            let body = activated_event("sub_1", None);
            let sig = sign(WEBHOOK_SECRET, body.as_bytes());
            let response = app
                .oneshot(webhook_request(&body, Some(&sig)))
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(body_json(response).await["status"], "ok");
            assert_eq!(store.find_user("u@b.co").unwrap().unwrap().plan, "pro");
        }

        #[tokio::test]
        async fn webhook_cancelled_downgrades_plan_to_free() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            store.upsert_user("u@b.co").unwrap();
            store.set_plan("u@b.co", "pro").unwrap();
            store
                .upsert_subscription("u@b.co", "sub_1", "activated", 100)
                .unwrap();
            let billing = Some(billing_state(&razorpay, store.clone()));
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            );

            let body = cancelled_event("sub_1");
            let sig = sign(WEBHOOK_SECRET, body.as_bytes());
            let response = app
                .oneshot(webhook_request(&body, Some(&sig)))
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(store.find_user("u@b.co").unwrap().unwrap().plan, "free");
        }

        #[tokio::test]
        async fn webhook_unknown_subscription_falls_back_to_notes_email() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            store.upsert_user("fallback@b.co").unwrap();
            // No subscriptions row exists yet for "sub_unknown".
            let billing = Some(billing_state(&razorpay, store.clone()));
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            );

            let body = activated_event("sub_unknown", Some("fallback@b.co"));
            let sig = sign(WEBHOOK_SECRET, body.as_bytes());
            let response = app
                .oneshot(webhook_request(&body, Some(&sig)))
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(
                store.find_user("fallback@b.co").unwrap().unwrap().plan,
                "pro"
            );
            assert_eq!(
                store.find_email_by_subscription("sub_unknown").unwrap(),
                Some("fallback@b.co".to_string())
            );
        }

        #[tokio::test]
        async fn webhook_unknown_event_type_is_a_200_noop() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            store.upsert_user("u@b.co").unwrap();
            store
                .upsert_subscription("u@b.co", "sub_1", "created", 100)
                .unwrap();
            let billing = Some(billing_state(&razorpay, store.clone()));
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            );

            let body = r#"{"event":"subscription.pending","payload":{"subscription":{"entity":{"id":"sub_1","notes":{}}}}}"#;
            let sig = sign(WEBHOOK_SECRET, body.as_bytes());
            let response = app
                .oneshot(webhook_request(body, Some(&sig)))
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(body_json(response).await["status"], "ok");
            // Plan untouched by an event we don't act on.
            assert_eq!(store.find_user("u@b.co").unwrap().unwrap().plan, "free");
        }

        #[tokio::test]
        async fn webhook_repeated_delivery_is_idempotent() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            store.upsert_user("u@b.co").unwrap();
            store
                .upsert_subscription("u@b.co", "sub_1", "created", 100)
                .unwrap();
            let billing = Some(billing_state(&razorpay, store.clone()));
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            );

            let body = activated_event("sub_1", None);
            let sig = sign(WEBHOOK_SECRET, body.as_bytes());
            for _ in 0..3 {
                let response = app
                    .clone()
                    .oneshot(webhook_request(&body, Some(&sig)))
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
            }
            assert_eq!(store.find_user("u@b.co").unwrap().unwrap().plan, "pro");
        }

        #[tokio::test]
        async fn webhook_wrong_secret_signature_400() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            let billing = Some(billing_state(&razorpay, store));
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            );

            let body = activated_event("sub_1", None);
            let sig = sign("wrong-secret", body.as_bytes());
            let response = app
                .oneshot(webhook_request(&body, Some(&sig)))
                .await
                .unwrap();
            assert_eq!(response.status(), 400);
        }

        #[tokio::test]
        async fn webhook_tampered_body_400() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            let billing = Some(billing_state(&razorpay, store));
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            );

            let body = activated_event("sub_1", None);
            let sig = sign(WEBHOOK_SECRET, body.as_bytes());
            let tampered = cancelled_event("sub_1");
            let response = app
                .oneshot(webhook_request(&tampered, Some(&sig)))
                .await
                .unwrap();
            assert_eq!(response.status(), 400);
        }

        #[tokio::test]
        async fn webhook_malformed_signature_header_400() {
            let razorpay = spawn_fake_razorpay().await;
            let store = accounts_store();
            let billing = Some(billing_state(&razorpay, store));
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                test_oauth(),
                billing,
                test_companion(),
            );

            let body = activated_event("sub_1", None);
            let response = app
                .clone()
                .oneshot(webhook_request(&body, Some("not-hex!!")))
                .await
                .unwrap();
            assert_eq!(response.status(), 400);

            // Missing header entirely.
            let response = app.oneshot(webhook_request(&body, None)).await.unwrap();
            assert_eq!(response.status(), 400);
        }

        /// `billing_from_env` itself, exercised with real env vars (not the
        /// fake-upstream harness) to confirm the 503-when-unset contract at
        /// the wiring layer.
        #[test]
        fn billing_from_env_none_when_unset() {
            for var in [
                "TOKITO_AI_RAZORPAY_KEY_ID",
                "TOKITO_AI_RAZORPAY_KEY_SECRET",
                "TOKITO_AI_RAZORPAY_PLAN_ID",
                "TOKITO_AI_RAZORPAY_WEBHOOK_SECRET",
                "TOKITO_AI_JWT_SECRET",
            ] {
                std::env::remove_var(var);
            }
            assert!(billing_from_env(Some(accounts_store())).is_none());
        }
    }

    // ---- OAuth (Google / GitHub) --------------------------------------------

    mod oauth {
        use super::*;
        use axum::routing::{get as axum_get, post as axum_post};
        use serde_json::{json, Value};
        use std::sync::Arc;
        use tokito_ai_auth::{AuthStore, OauthState, ProviderConfig};

        const JWT_SECRET: &str = "oauth-e2e-secret";

        fn store() -> Arc<AuthStore> {
            Arc::new(AuthStore::open_in_memory().unwrap())
        }

        /// Spawn a fake Google provider: a token endpoint returning a canned
        /// access token, and a userinfo endpoint returning `email_json`.
        async fn spawn_fake_google(email_json: Value) -> (String, String) {
            async fn token() -> Json<Value> {
                Json(json!({"access_token":"gtok","token_type":"Bearer"}))
            }
            let userinfo_body = Arc::new(email_json);
            let ub = userinfo_body.clone();
            let userinfo = move || {
                let ub = ub.clone();
                async move { Json((*ub).clone()) }
            };
            let app = Router::new()
                .route("/token", axum_post(token))
                .route("/userinfo", axum_get(userinfo));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (
                format!("http://{addr}/token"),
                format!("http://{addr}/userinfo"),
            )
        }

        /// Spawn a fake GitHub provider: token endpoint + `/user/emails`
        /// returning `emails_json`.
        async fn spawn_fake_github(emails_json: Value) -> (String, String) {
            async fn token() -> Json<Value> {
                Json(json!({"access_token":"ghtok","token_type":"bearer"}))
            }
            let body = Arc::new(emails_json);
            let b = body.clone();
            let emails = move || {
                let b = b.clone();
                async move { Json((*b).clone()) }
            };
            let app = Router::new()
                .route("/token", axum_post(token))
                .route("/emails", axum_get(emails));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            (
                format!("http://{addr}/token"),
                format!("http://{addr}/emails"),
            )
        }

        fn oauth_state(
            store: Arc<AuthStore>,
            google: Option<ProviderConfig>,
            github: Option<ProviderConfig>,
        ) -> Option<Arc<OauthState>> {
            Some(Arc::new(OauthState::new(
                store,
                JWT_SECRET.into(),
                "https://api.tokito.dev".into(),
                google,
                github,
            )))
        }

        fn google_cfg(token_url: String, api_url: String) -> ProviderConfig {
            ProviderConfig {
                client_id: "google-client-id".into(),
                client_secret: "google-secret".into(),
                token_url,
                api_url,
            }
        }

        fn github_cfg(token_url: String, api_url: String) -> ProviderConfig {
            ProviderConfig {
                client_id: "github-client-id".into(),
                client_secret: "github-secret".into(),
                token_url,
                api_url,
            }
        }

        fn get(uri: &str) -> axum::http::Request<Body> {
            axum::http::Request::builder()
                .uri(uri)
                .body(Body::empty())
                .unwrap()
        }

        async fn body_text(response: axum::response::Response) -> String {
            let body = response.into_body().collect().await.unwrap().to_bytes();
            String::from_utf8(body.to_vec()).unwrap()
        }

        fn location(response: &axum::response::Response) -> String {
            response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string()
        }

        /// Drive /start, follow the redirect's `state`, hit /callback, and
        /// return the (status, location, body) of the callback response.
        async fn start_and_callback(
            oauth: Option<Arc<OauthState>>,
            provider: &str,
            start_query: &str,
        ) -> (axum::http::StatusCode, String, String) {
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let start = app
                .clone()
                .oneshot(get(&format!(
                    "/v1/auth/oauth/{provider}/start{start_query}"
                )))
                .await
                .unwrap();
            assert_eq!(start.status(), 302, "start should redirect");
            let auth_url = location(&start);
            assert!(auth_url.contains("client_id="), "auth url: {auth_url}");
            assert!(auth_url.contains("redirect_uri="), "auth url: {auth_url}");
            // Extract the state we minted.
            let state = url::Url::parse(&auth_url)
                .unwrap()
                .query_pairs()
                .find(|(k, _)| k == "state")
                .map(|(_, v)| v.into_owned())
                .expect("state in auth url");

            let cb = app
                .oneshot(get(&format!(
                    "/v1/auth/oauth/{provider}/callback?code=authcode&state={state}"
                )))
                .await
                .unwrap();
            let status = cb.status();
            let loc = location(&cb);
            let body = body_text(cb).await;
            (status, loc, body)
        }

        /// Exchange a pairing code for a JWT, then confirm it works at /me.
        async fn exchange_and_me(oauth: Option<Arc<OauthState>>, code: &str, email: &str) {
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let exchange = app
                .clone()
                .oneshot(post_json(
                    "/v1/auth/oauth/exchange",
                    &format!(r#"{{"code":"{code}"}}"#),
                ))
                .await
                .unwrap();
            assert_eq!(exchange.status(), 200, "exchange should succeed");
            let json = body_json(exchange).await;
            assert_eq!(json["email"], email);
            assert_eq!(json["plan"], "free");
            let token = json["token"].as_str().unwrap();
            let claims = tokito_ai_auth::validate_token(JWT_SECRET, token).unwrap();
            assert_eq!(claims.sub, email);
        }

        fn code_from_page(body: &str) -> String {
            // The page renders `<div class="code">XXXX-XXXX</div>`.
            let marker = "class=\"code\">";
            let start = body.find(marker).expect("code div") + marker.len();
            let end = body[start..].find('<').unwrap() + start;
            body[start..end].trim().to_string()
        }

        // ---- Google happy path (no port => HTML page) -----------------------

        #[tokio::test]
        async fn google_happy_path_shows_code_page() {
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"Joel@Example.com","email_verified":true})).await;
            let store = store();
            let oauth = oauth_state(store.clone(), Some(google_cfg(token_url, api_url)), None);

            let (status, _loc, body) = start_and_callback(oauth.clone(), "google", "").await;
            assert_eq!(status, 200);
            assert!(body.contains("joel@example.com"), "body: {body}");
            let code = code_from_page(&body);
            assert!(code.contains('-'));

            exchange_and_me(oauth, &code, "joel@example.com").await;
        }

        // ---- Google with loopback port => 302 to 127.0.0.1 ------------------

        #[tokio::test]
        async fn google_with_port_redirects_to_loopback() {
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"u@b.co","email_verified":true})).await;
            let store = store();
            let oauth = oauth_state(store, Some(google_cfg(token_url, api_url)), None);

            let (status, loc, _body) =
                start_and_callback(oauth.clone(), "google", "?port=53123").await;
            assert_eq!(status, 302);
            assert!(
                loc.starts_with("http://127.0.0.1:53123/oauth/callback?code="),
                "loc: {loc}"
            );
            let code = url::Url::parse(&loc)
                .unwrap()
                .query_pairs()
                .find(|(k, _)| k == "code")
                .map(|(_, v)| v.into_owned())
                .unwrap();
            exchange_and_me(oauth, &code, "u@b.co").await;
        }

        // ---- Google unverified email => error page --------------------------

        #[tokio::test]
        async fn google_unverified_email_error_page() {
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"u@b.co","email_verified":false})).await;
            let store = store();
            let oauth = oauth_state(store, Some(google_cfg(token_url, api_url)), None);

            let (status, _loc, body) = start_and_callback(oauth, "google", "").await;
            assert_eq!(status, 400);
            assert!(body.to_lowercase().contains("not verified"), "body: {body}");
        }

        // ---- GitHub primary+verified selection ------------------------------

        #[tokio::test]
        async fn github_selects_primary_verified_email() {
            let (token_url, api_url) = spawn_fake_github(json!([
                {"email":"secondary@b.co","primary":false,"verified":true},
                {"email":"unverified@b.co","primary":true,"verified":false},
                {"email":"Primary@B.co","primary":true,"verified":true}
            ]))
            .await;
            let store = store();
            let oauth = oauth_state(store, None, Some(github_cfg(token_url, api_url)));

            let (status, _loc, body) = start_and_callback(oauth.clone(), "github", "").await;
            assert_eq!(status, 200);
            assert!(body.contains("primary@b.co"), "body: {body}");
            let code = code_from_page(&body);
            exchange_and_me(oauth, &code, "primary@b.co").await;
        }

        // ---- GitHub no verified email => error page -------------------------

        #[tokio::test]
        async fn github_no_verified_email_error_page() {
            let (token_url, api_url) = spawn_fake_github(json!([
                {"email":"a@b.co","primary":true,"verified":false}
            ]))
            .await;
            let store = store();
            let oauth = oauth_state(store, None, Some(github_cfg(token_url, api_url)));

            let (status, _loc, body) = start_and_callback(oauth, "github", "").await;
            assert_eq!(status, 400);
            assert!(
                body.to_lowercase().contains("no verified email"),
                "body: {body}"
            );
        }

        // ---- HTML escaping on the code page ---------------------------------

        #[tokio::test]
        async fn success_page_escapes_email() {
            // A crafted (but normalize_email-valid) address containing `<`.
            // normalize_email rejects control/whitespace but not `<`, so this
            // reaches the page and must be escaped.
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"a+x<script>@ex.com","email_verified":true}))
                    .await;
            let store = store();
            let oauth = oauth_state(store, Some(google_cfg(token_url, api_url)), None);

            let (status, _loc, body) = start_and_callback(oauth, "google", "").await;
            assert_eq!(status, 200);
            assert!(!body.contains("<script>"), "raw <script> leaked: {body}");
            assert!(body.contains("&lt;script&gt;"), "not escaped: {body}");
        }

        // ---- Bad / reused state => 400 --------------------------------------

        #[tokio::test]
        async fn unknown_state_callback_400() {
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"u@b.co","email_verified":true})).await;
            let store = store();
            let oauth = oauth_state(store, Some(google_cfg(token_url, api_url)), None);
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let cb = app
                .oneshot(get(
                    "/v1/auth/oauth/google/callback?code=x&state=never-minted",
                ))
                .await
                .unwrap();
            assert_eq!(cb.status(), 400);
        }

        #[tokio::test]
        async fn reused_state_callback_400() {
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"u@b.co","email_verified":true})).await;
            let store = store();
            let oauth = oauth_state(store.clone(), Some(google_cfg(token_url, api_url)), None);
            // First callback consumes the state successfully.
            let (status, _loc, _body) = start_and_callback(oauth.clone(), "google", "").await;
            assert_eq!(status, 200);
            // Reuse a *stale* state string: mint one, use it once, replay it.
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let start = app
                .clone()
                .oneshot(get("/v1/auth/oauth/google/start"))
                .await
                .unwrap();
            let state = url::Url::parse(&location(&start))
                .unwrap()
                .query_pairs()
                .find(|(k, _)| k == "state")
                .map(|(_, v)| v.into_owned())
                .unwrap();
            let first = app
                .clone()
                .oneshot(get(&format!(
                    "/v1/auth/oauth/google/callback?code=x&state={state}"
                )))
                .await
                .unwrap();
            assert_eq!(first.status(), 200);
            let replay = app
                .oneshot(get(&format!(
                    "/v1/auth/oauth/google/callback?code=x&state={state}"
                )))
                .await
                .unwrap();
            assert_eq!(replay.status(), 400);
        }

        // ---- access_denied => friendly error --------------------------------

        #[tokio::test]
        async fn access_denied_error_page() {
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"u@b.co","email_verified":true})).await;
            let store = store();
            let oauth = oauth_state(store, Some(google_cfg(token_url, api_url)), None);
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let cb = app
                .oneshot(get(
                    "/v1/auth/oauth/google/callback?error=access_denied&state=x",
                ))
                .await
                .unwrap();
            assert_eq!(cb.status(), 400);
        }

        // ---- exchange: reused code => 401, expired => 401 -------------------

        #[tokio::test]
        async fn reused_login_code_401() {
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"u@b.co","email_verified":true})).await;
            let store = store();
            let oauth = oauth_state(store.clone(), Some(google_cfg(token_url, api_url)), None);
            let (status, _loc, body) = start_and_callback(oauth.clone(), "google", "").await;
            assert_eq!(status, 200);
            let code = code_from_page(&body);
            // First exchange succeeds.
            exchange_and_me(oauth.clone(), &code, "u@b.co").await;
            // Second exchange of the same code is rejected.
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let reused = app
                .oneshot(post_json(
                    "/v1/auth/oauth/exchange",
                    &format!(r#"{{"code":"{code}"}}"#),
                ))
                .await
                .unwrap();
            assert_eq!(reused.status(), 401);
            assert_eq!(body_json(reused).await["status"], "invalid_code");
        }

        #[tokio::test]
        async fn expired_login_code_401() {
            let store = store();
            // Insert a login code directly with an expiry in the past.
            let code = "AB2C-9XYZ";
            let canonical: String = code
                .chars()
                .filter(|c| *c != '-')
                .collect::<String>()
                .to_uppercase();
            store.upsert_user("u@b.co").unwrap();
            store
                .store_login_code("u@b.co", &tokito_ai_auth::hash_code(&canonical), 0, 1)
                .unwrap();
            let oauth = oauth_state(store, None, None);
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let response = app
                .oneshot(post_json(
                    "/v1/auth/oauth/exchange",
                    &format!(r#"{{"code":"{code}"}}"#),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), 401);
            assert_eq!(body_json(response).await["status"], "invalid_code");
        }

        #[tokio::test]
        async fn invalid_login_code_401() {
            let store = store();
            let oauth = oauth_state(store, None, None);
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let response = app
                .oneshot(post_json(
                    "/v1/auth/oauth/exchange",
                    r#"{"code":"ZZZZ-ZZZZ"}"#,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), 401);
        }

        // ---- Unconfigured provider => 503 -----------------------------------

        #[tokio::test]
        async fn unconfigured_provider_start_503() {
            let store = store();
            // Only Google configured; GitHub start must 503.
            let (token_url, api_url) =
                spawn_fake_google(json!({"email":"u@b.co","email_verified":true})).await;
            let oauth = oauth_state(store, Some(google_cfg(token_url, api_url)), None);
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                oauth,
                test_billing(),
                test_companion(),
            );
            let response = app
                .oneshot(get("/v1/auth/oauth/github/start"))
                .await
                .unwrap();
            assert_eq!(response.status(), 503);
            assert_eq!(body_json(response).await["status"], "oauth_unavailable");
        }

        #[tokio::test]
        async fn oauth_disabled_returns_503() {
            let app = app(
                test_gateway(),
                test_waitlist(),
                test_auth(),
                None,
                test_billing(),
                test_companion(),
            );
            let start = app
                .clone()
                .oneshot(get("/v1/auth/oauth/google/start"))
                .await
                .unwrap();
            assert_eq!(start.status(), 503);
            let exchange = app
                .oneshot(post_json(
                    "/v1/auth/oauth/exchange",
                    r#"{"code":"AAAA-AAAA"}"#,
                ))
                .await
                .unwrap();
            assert_eq!(exchange.status(), 503);
        }
    }

    /// The generated-symbol pipeline routes (Wave C.1). Behaviour is covered in
    /// `tokito-ai-catalog-ingestion`; these tests pin the *wiring* — that the
    /// paths the demo runner posts to exist, and that an unconfigured deployment
    /// degrades to 503 instead of 404.
    mod generated {
        use super::*;

        fn get(uri: &str) -> axum::http::Request<Body> {
            axum::http::Request::builder()
                .method("GET")
                .uri(uri)
                .body(Body::empty())
                .unwrap()
        }

        #[tokio::test]
        async fn manifest_route_reports_unavailable_when_unconfigured() {
            let manifest = generated_routes(None)
                .oneshot(get("/v1/generated/gen_sha256_missing"))
                .await
                .unwrap();
            assert_eq!(manifest.status(), 503);
            let body = manifest.into_body().collect().await.unwrap().to_bytes();
            assert!(
                String::from_utf8_lossy(&body).contains("ingestion_unavailable"),
                "expected the ingestion_unavailable status body"
            );
        }

        /// The ingest path must be mounted for POST. A malformed body is rejected
        /// by the `Json` extractor before the handler runs, so this asserts the
        /// route exists rather than asserting the disabled-service body.
        #[tokio::test]
        async fn ingest_route_is_mounted_for_post() {
            let app = generated_routes(None);

            let posted = app
                .clone()
                .oneshot(post_json(
                    "/v1/generated/ingest",
                    r#"{"spec":{},"evidence":{}}"#,
                ))
                .await
                .unwrap();
            assert_ne!(posted.status(), 404, "route must be mounted");
            assert_ne!(posted.status(), 405, "route must accept POST");

            let wrong_method = app.oneshot(get("/v1/generated/ingest")).await.unwrap();
            assert_eq!(wrong_method.status(), 405);
        }
    }
}
