//! Email + OTP authentication for the tokito-ai gateway.
//!
//! Passwordless: a user requests a 6-digit code by email, verifies it, and
//! receives a 30-day HS256 JWT. Storage is SQLite (same stack as the
//! waitlist); email goes through a [`Mailer`] (Mailgun in prod, log in dev).
//!
//! Graceful degradation mirrors the waitlist: if the JWT secret is unset the
//! whole feature is disabled and routes answer 503 `auth_unavailable`, and if
//! the SQLite store can't be opened auth is simply not wired.
//!
//! The entitlement-middleware slice should consume [`jwt::validate_token`] to
//! authenticate proxy requests and read [`jwt::Claims::plan`].

mod jwt;
mod mailer;
mod oauth;
mod store;

pub use jwt::{issue_token, validate_token, Claims, JwtError, TOKEN_TTL_SECS};
pub use mailer::{
    mailer_from_env, LogMailer, Mailer, MailerError, MailgunMailer, DEFAULT_FROM,
    DEFAULT_MAILGUN_BASE_URL,
};
pub use oauth::{
    github_callback, github_start, google_callback, google_start, oauth_exchange, oauth_from_env,
    OauthState, Provider, ProviderConfig,
};
pub use store::{AuthStore, Subscription, User};

use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Code lifetime in seconds.
const CODE_TTL_SECS: i64 = 10 * 60;
/// Minimum spacing between requests for the same email.
const COOLDOWN_SECS: i64 = 60;
/// Max requests per email in a rolling hour.
const MAX_PER_HOUR: u32 = 5;
const HOUR_SECS: i64 = 60 * 60;

/// Everything the auth routes need: storage, mailer, and JWT secret.
pub struct AuthState {
    pub store: Arc<AuthStore>,
    pub mailer: Arc<dyn Mailer>,
    pub jwt_secret: String,
}

impl AuthState {
    pub fn new(store: Arc<AuthStore>, mailer: Arc<dyn Mailer>, jwt_secret: String) -> Self {
        Self {
            store,
            mailer,
            jwt_secret,
        }
    }
}

/// Build auth state from the environment, or `None` if disabled/unavailable.
///
/// Disabled when `TOKITO_AI_JWT_SECRET` is unset/empty (routes then 503).
/// Also `None` if the SQLite store can't be opened — same tolerance as the
/// waitlist so a bad volume never takes the gateway down.
pub fn auth_from_env() -> Option<Arc<AuthState>> {
    let jwt_secret = std::env::var("TOKITO_AI_JWT_SECRET")
        .ok()
        .filter(|v| !v.trim().is_empty())?;

    let dir = std::env::var("TOKITO_AI_DATA_DIR").unwrap_or_else(|_| "data".into());
    let dir = std::path::PathBuf::from(dir);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        tracing::warn!(?dir, %err, "auth disabled: cannot create data dir");
        return None;
    }
    let store = match AuthStore::open(&dir.join("tokito-ai.sqlite")) {
        Ok(store) => Arc::new(store),
        Err(err) => {
            tracing::warn!(?dir, %err, "auth disabled: cannot open sqlite store");
            return None;
        }
    };
    let mailer = mailer_from_env();
    Some(Arc::new(AuthState::new(store, mailer, jwt_secret)))
}

/// Lowercase/trim + shape-check an email. Shared with the waitlist rules.
pub fn normalize_email(raw: &str) -> Option<String> {
    let email = raw.trim().to_ascii_lowercase();
    if email.len() < 5 || email.len() > 254 {
        return None;
    }
    if email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    if local.is_empty() || domain.contains('@') {
        return None;
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return None;
    }
    Some(email)
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Uniform 6-digit code, zero-padded (`000000`..=`999999`).
pub fn generate_code() -> String {
    let n = rand::rng().random_range(0..1_000_000u32);
    format!("{n:06}")
}

/// SHA-256 hex of a code. We store only the hash.
pub fn hash_code(code: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(code.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[derive(Deserialize)]
pub struct OtpRequest {
    pub email: String,
}

#[derive(Deserialize)]
pub struct OtpVerify {
    pub email: String,
    pub code: String,
}

fn status(code: StatusCode, body: &'static str) -> (StatusCode, Json<serde_json::Value>) {
    (code, Json(serde_json::json!({ "status": body })))
}

/// `POST /v1/auth/otp/request`
pub async fn otp_request(
    State(state): State<Option<Arc<AuthState>>>,
    Json(req): Json<OtpRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status(StatusCode::SERVICE_UNAVAILABLE, "auth_unavailable");
    };
    // Invalid emails get the same 200 as valid ones — no enumeration.
    let Some(email) = normalize_email(&req.email) else {
        return status(StatusCode::OK, "ok");
    };

    let now = now_unix();

    // Rate limiting: check cooldown + rolling-hour cap on the blocking pool.
    let gate = {
        let store = state.store.clone();
        let email = email.clone();
        tokio::task::spawn_blocking(
            move || -> Result<Result<(), &'static str>, rusqlite::Error> {
                if let Some(last) = store.last_request_at(&email)? {
                    if now - last < COOLDOWN_SECS {
                        return Ok(Err("cooldown"));
                    }
                }
                if store.recent_request_count(&email, now - HOUR_SECS)? >= MAX_PER_HOUR {
                    return Ok(Err("rate_limited"));
                }
                Ok(Ok(()))
            },
        )
        .await
    };
    match gate {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err("cooldown"))) => {
            return status(StatusCode::TOO_MANY_REQUESTS, "cooldown");
        }
        Ok(Ok(Err(_))) => {
            return status(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
        }
        Ok(Err(err)) => {
            tracing::error!(%err, "otp rate-limit check failed");
            return status(StatusCode::INTERNAL_SERVER_ERROR, "error");
        }
        Err(err) => {
            tracing::error!(%err, "otp rate-limit task panicked");
            return status(StatusCode::INTERNAL_SERVER_ERROR, "error");
        }
    }

    let code = generate_code();
    let code_hash = hash_code(&code);
    let expires_at = now + CODE_TTL_SECS;

    let stored = {
        let store = state.store.clone();
        let email = email.clone();
        tokio::task::spawn_blocking(move || store.store_code(&email, &code_hash, now, expires_at))
            .await
    };
    match stored {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::error!(%err, "otp store failed");
            return status(StatusCode::INTERNAL_SERVER_ERROR, "error");
        }
        Err(err) => {
            tracing::error!(%err, "otp store task panicked");
            return status(StatusCode::INTERNAL_SERVER_ERROR, "error");
        }
    }

    // Code is persisted; if delivery fails the user can't learn it, so 502.
    if let Err(err) = state.mailer.send_otp(&email, &code).await {
        tracing::error!(%err, "otp send failed");
        return status(StatusCode::BAD_GATEWAY, "send_failed");
    }

    status(StatusCode::OK, "ok")
}

#[derive(Serialize)]
struct VerifyResponse {
    token: String,
    email: String,
    plan: String,
}

/// `POST /v1/auth/otp/verify`
pub async fn otp_verify(
    State(state): State<Option<Arc<AuthState>>>,
    Json(req): Json<OtpVerify>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status(StatusCode::SERVICE_UNAVAILABLE, "auth_unavailable");
    };
    let Some(email) = normalize_email(&req.email) else {
        return status(StatusCode::UNAUTHORIZED, "invalid_code");
    };
    let now = now_unix();
    let submitted_hash = hash_code(req.code.trim());

    let verified = {
        let store = state.store.clone();
        let email = email.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<User>, rusqlite::Error> {
            let Some(pending) = store.active_code(&email)? else {
                return Ok(None);
            };
            if pending.expires_at < now || pending.code_hash != submitted_hash {
                return Ok(None);
            }
            store.consume_code(pending.id)?;
            let user = store.upsert_user(&email)?;
            Ok(Some(user))
        })
        .await
    };

    let user = match verified {
        Ok(Ok(Some(user))) => user,
        Ok(Ok(None)) => return status(StatusCode::UNAUTHORIZED, "invalid_code"),
        Ok(Err(err)) => {
            tracing::error!(%err, "otp verify failed");
            return status(StatusCode::INTERNAL_SERVER_ERROR, "error");
        }
        Err(err) => {
            tracing::error!(%err, "otp verify task panicked");
            return status(StatusCode::INTERNAL_SERVER_ERROR, "error");
        }
    };

    match issue_token(&state.jwt_secret, &user.email, &user.plan, now) {
        Ok(token) => (
            StatusCode::OK,
            Json(
                serde_json::to_value(VerifyResponse {
                    token,
                    email: user.email,
                    plan: user.plan,
                })
                .expect("serialize verify response"),
            ),
        ),
        Err(err) => {
            tracing::error!(%err, "jwt issue failed");
            status(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
    }
}

#[derive(Serialize)]
struct MeResponse {
    email: String,
    plan: String,
}

/// `GET /v1/auth/me`
pub async fn auth_me(
    State(state): State<Option<Arc<AuthState>>>,
    headers: HeaderMap,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status(StatusCode::SERVICE_UNAVAILABLE, "auth_unavailable");
    };
    let Some(token) = bearer(&headers) else {
        return status(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    let Ok(claims) = validate_token(&state.jwt_secret, token) else {
        return status(StatusCode::UNAUTHORIZED, "unauthorized");
    };

    let email = claims.sub.clone();
    let found = {
        let store = state.store.clone();
        tokio::task::spawn_blocking(move || store.find_user(&email)).await
    };
    match found {
        Ok(Ok(Some(user))) => (
            StatusCode::OK,
            Json(
                serde_json::to_value(MeResponse {
                    email: user.email,
                    plan: user.plan,
                })
                .expect("serialize me response"),
            ),
        ),
        Ok(Ok(None)) => status(StatusCode::UNAUTHORIZED, "unauthorized"),
        Ok(Err(err)) => {
            tracing::error!(%err, "me lookup failed");
            status(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
        Err(err) => {
            tracing::error!(%err, "me lookup task panicked");
            status(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
    }
}

/// Extract a `Bearer` token from the `Authorization` header.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Records every code it's asked to send.
    struct MockMailer {
        sent: Mutex<Vec<(String, String)>>,
    }
    impl MockMailer {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                sent: Mutex::new(Vec::new()),
            })
        }
        fn last_code(&self) -> String {
            self.sent.lock().unwrap().last().unwrap().1.clone()
        }
    }
    impl Mailer for MockMailer {
        fn send_otp<'a>(
            &'a self,
            to: &'a str,
            code: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), MailerError>> + Send + 'a>>
        {
            let to = to.to_string();
            let code = code.to_string();
            Box::pin(async move {
                self.sent.lock().unwrap().push((to, code));
                Ok(())
            })
        }
    }

    fn state_with(mailer: Arc<dyn Mailer>) -> Arc<AuthState> {
        Arc::new(AuthState::new(
            Arc::new(AuthStore::open_in_memory().unwrap()),
            mailer,
            "test-secret".into(),
        ))
    }

    #[test]
    fn code_is_six_digits() {
        for _ in 0..100 {
            let c = generate_code();
            assert_eq!(c.len(), 6);
            assert!(c.chars().all(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn hash_is_stable_and_hex() {
        let h = hash_code("123456");
        assert_eq!(h.len(), 64);
        assert_eq!(h, hash_code("123456"));
        assert_ne!(h, hash_code("123457"));
    }

    #[tokio::test]
    async fn request_then_verify_happy_path() {
        let mailer = MockMailer::new();
        let state = state_with(mailer.clone());

        let (sc, _) = otp_request(
            State(Some(state.clone())),
            Json(OtpRequest {
                email: "Joel@Example.com".into(),
            }),
        )
        .await;
        assert_eq!(sc, StatusCode::OK);

        let code = mailer.last_code();
        let (sc, body) = otp_verify(
            State(Some(state.clone())),
            Json(OtpVerify {
                email: "joel@example.com".into(),
                code: code.clone(),
            }),
        )
        .await;
        assert_eq!(sc, StatusCode::OK);
        assert_eq!(body.0["email"], "joel@example.com");
        assert_eq!(body.0["plan"], "free");
        let token = body.0["token"].as_str().unwrap();
        let claims = validate_token("test-secret", token).unwrap();
        assert_eq!(claims.sub, "joel@example.com");
    }

    #[tokio::test]
    async fn wrong_code_rejected() {
        let mailer = MockMailer::new();
        let state = state_with(mailer.clone());
        let _ = otp_request(
            State(Some(state.clone())),
            Json(OtpRequest {
                email: "a@b.co".into(),
            }),
        )
        .await;
        let (sc, body) = otp_verify(
            State(Some(state.clone())),
            Json(OtpVerify {
                email: "a@b.co".into(),
                code: "000000".into(),
            }),
        )
        .await;
        // 000000 is a valid-shaped guess; ensure it's not the stored one.
        if mailer.last_code() != "000000" {
            assert_eq!(sc, StatusCode::UNAUTHORIZED);
            assert_eq!(body.0["status"], "invalid_code");
        }
    }

    #[tokio::test]
    async fn expired_code_rejected() {
        let mailer = MockMailer::new();
        let state = state_with(mailer.clone());
        // Insert directly with an expiry in the past.
        let code = "424242";
        state
            .store
            .store_code("a@b.co", &hash_code(code), 0, 1)
            .unwrap();
        let (sc, body) = otp_verify(
            State(Some(state.clone())),
            Json(OtpVerify {
                email: "a@b.co".into(),
                code: code.into(),
            }),
        )
        .await;
        assert_eq!(sc, StatusCode::UNAUTHORIZED);
        assert_eq!(body.0["status"], "invalid_code");
    }

    #[tokio::test]
    async fn code_is_single_use() {
        let mailer = MockMailer::new();
        let state = state_with(mailer.clone());
        let _ = otp_request(
            State(Some(state.clone())),
            Json(OtpRequest {
                email: "a@b.co".into(),
            }),
        )
        .await;
        let code = mailer.last_code();
        let verify = |c: String| {
            otp_verify(
                State(Some(state.clone())),
                Json(OtpVerify {
                    email: "a@b.co".into(),
                    code: c,
                }),
            )
        };
        let (first, _) = verify(code.clone()).await;
        assert_eq!(first, StatusCode::OK);
        let (second, _) = verify(code).await;
        assert_eq!(second, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn cooldown_returns_429() {
        let mailer = MockMailer::new();
        let state = state_with(mailer.clone());
        let req = || {
            otp_request(
                State(Some(state.clone())),
                Json(OtpRequest {
                    email: "a@b.co".into(),
                }),
            )
        };
        let (first, _) = req().await;
        assert_eq!(first, StatusCode::OK);
        let (second, body) = req().await;
        assert_eq!(second, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body.0["status"], "cooldown");
    }

    #[tokio::test]
    async fn rate_limit_returns_429() {
        let mailer = MockMailer::new();
        let state = state_with(mailer.clone());
        let now = now_unix();
        // Pre-seed 5 requests inside the hour but outside the 60s cooldown.
        for i in 0..MAX_PER_HOUR as i64 {
            let ts = now - HOUR_SECS + 120 + i;
            state
                .store
                .store_code("a@b.co", &hash_code("111111"), ts, ts + CODE_TTL_SECS)
                .unwrap();
        }
        let (sc, body) = otp_request(
            State(Some(state.clone())),
            Json(OtpRequest {
                email: "a@b.co".into(),
            }),
        )
        .await;
        assert_eq!(sc, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body.0["status"], "rate_limited");
    }

    #[tokio::test]
    async fn me_valid_token_returns_plan() {
        let mailer = MockMailer::new();
        let state = state_with(mailer.clone());
        state.store.upsert_user("a@b.co").unwrap();
        let token = issue_token("test-secret", "a@b.co", "free", now_unix()).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        let (sc, body) = auth_me(State(Some(state.clone())), headers).await;
        assert_eq!(sc, StatusCode::OK);
        assert_eq!(body.0["email"], "a@b.co");
        assert_eq!(body.0["plan"], "free");
    }

    #[tokio::test]
    async fn me_missing_or_bad_token_401() {
        let state = state_with(MockMailer::new());
        let (sc, _) = auth_me(State(Some(state.clone())), HeaderMap::new()).await;
        assert_eq!(sc, StatusCode::UNAUTHORIZED);

        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            "Bearer garbage".parse().unwrap(),
        );
        let (sc, _) = auth_me(State(Some(state)), headers).await;
        assert_eq!(sc, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn disabled_state_returns_503() {
        let none: Option<Arc<AuthState>> = None;
        let (sc, _) = otp_request(
            State(none.clone()),
            Json(OtpRequest {
                email: "a@b.co".into(),
            }),
        )
        .await;
        assert_eq!(sc, StatusCode::SERVICE_UNAVAILABLE);
        let (sc, _) = otp_verify(
            State(none.clone()),
            Json(OtpVerify {
                email: "a@b.co".into(),
                code: "000000".into(),
            }),
        )
        .await;
        assert_eq!(sc, StatusCode::SERVICE_UNAVAILABLE);
        let (sc, _) = auth_me(State(none), HeaderMap::new()).await;
        assert_eq!(sc, StatusCode::SERVICE_UNAVAILABLE);
    }
}
