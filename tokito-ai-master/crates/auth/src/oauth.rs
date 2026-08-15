//! Google + GitHub OAuth sign-in for the tokito-ai gateway.
//!
//! An alternative to email + OTP. Because the desktop client is a native egui
//! app (not a browser), this is a *server-mediated confidential client*: the
//! gateway holds the client secret, drives the whole authorization-code
//! exchange, and hands the desktop app a short-lived one-time **pairing code**
//! (format `XXXX-XXXX`) that it swaps for the same 30-day JWT the OTP flow
//! issues.
//!
//! Flow:
//!  1. Desktop opens the system browser at `GET /v1/auth/oauth/{provider}/start`
//!     (optionally `?port=<loopback port>` so we can redirect back to it).
//!     We mint a CSRF `state`, persist it, and 302 to the provider.
//!  2. The provider bounces the browser to
//!     `GET /v1/auth/oauth/{provider}/callback?code&state`. We consume the
//!     state, exchange the code for an access token server-side, read the
//!     user's verified email, upsert the account, and mint a pairing code.
//!     If a loopback port was given we 302 to
//!     `http://127.0.0.1:{port}/oauth/callback?code={pairing}`; otherwise we
//!     render a small page showing the code for the user to copy.
//!  3. Desktop `POST /v1/auth/oauth/exchange {"code":"XXXX-XXXX"}` →
//!     `{"token","email","plan"}` — the exact shape `otp_verify` returns.
//!
//! Each provider is enabled independently: it requires its own client id +
//! secret *and* `TOKITO_AI_JWT_SECRET`. When a requested provider is
//! unconfigured, `/start` and `/callback` answer `503 oauth_unavailable`.

use axum::{
    extract::{Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use rand::RngExt;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::store::AuthStore;
use crate::{hash_code, issue_token, normalize_email};

/// CSRF state lifetime (seconds).
const STATE_TTL_SECS: i64 = 10 * 60;
/// Pairing-code lifetime (seconds).
const LOGIN_CODE_TTL_SECS: i64 = 5 * 60;
/// Unambiguous pairing-code alphabet — no `0/O/1/I`.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Which providers this deployment supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Google,
    Github,
}

impl Provider {
    fn as_str(self) -> &'static str {
        match self {
            Provider::Google => "google",
            Provider::Github => "github",
        }
    }
}

/// Per-provider OAuth app credentials + (test-overridable) endpoints.
#[derive(Clone)]
pub struct ProviderConfig {
    pub client_id: String,
    pub client_secret: String,
    /// Authorization-code exchange endpoint.
    pub token_url: String,
    /// Userinfo (Google) or user-emails (GitHub) endpoint.
    pub api_url: String,
}

/// Everything the OAuth routes need. Held as `Option<Arc<OauthState>>` in the
/// router so OTP keeps working when OAuth env is unset; individual providers
/// may still be `None` here when only one is configured.
pub struct OauthState {
    pub store: Arc<AuthStore>,
    pub jwt_secret: String,
    /// Public base used to build provider `redirect_uri`s.
    pub public_base_url: String,
    pub google: Option<ProviderConfig>,
    pub github: Option<ProviderConfig>,
    http: reqwest::Client,
}

impl OauthState {
    /// Explicit constructor (mirrors `Entitlements::new`/`BillingState::new`)
    /// so tests don't fight over process-global env vars.
    pub fn new(
        store: Arc<AuthStore>,
        jwt_secret: String,
        public_base_url: String,
        google: Option<ProviderConfig>,
        github: Option<ProviderConfig>,
    ) -> Self {
        Self {
            store,
            jwt_secret,
            public_base_url: public_base_url.trim_end_matches('/').to_string(),
            google,
            github,
            http: reqwest::Client::new(),
        }
    }

    fn provider_config(&self, provider: Provider) -> Option<&ProviderConfig> {
        match provider {
            Provider::Google => self.google.as_ref(),
            Provider::Github => self.github.as_ref(),
        }
    }

    fn redirect_uri(&self, provider: Provider) -> String {
        format!(
            "{}/v1/auth/oauth/{}/callback",
            self.public_base_url,
            provider.as_str()
        )
    }
}

/// Build OAuth state from the environment, or `None` if disabled.
///
/// Disabled (returns `None`) unless `TOKITO_AI_JWT_SECRET` is set *and* at
/// least one provider has both its id and secret. A provider missing either
/// half is simply left unconfigured (its routes then 503).
///
/// The store is shared with auth (same `tokito-ai.sqlite`); if it can't be
/// opened OAuth is disabled — same tolerance as auth/billing.
pub fn oauth_from_env(store: Option<Arc<AuthStore>>) -> Option<Arc<OauthState>> {
    let jwt_secret = non_empty_env("TOKITO_AI_JWT_SECRET")?;
    let store = store?;

    let public_base_url = non_empty_env("TOKITO_AI_PUBLIC_BASE_URL")
        .unwrap_or_else(|| "https://api.tokito.dev".to_string());

    let google = provider_from_env(
        "TOKITO_AI_GOOGLE_CLIENT_ID",
        "TOKITO_AI_GOOGLE_CLIENT_SECRET",
        "TOKITO_AI_GOOGLE_TOKEN_URL",
        "https://oauth2.googleapis.com/token",
        "TOKITO_AI_GOOGLE_USERINFO_URL",
        "https://openidconnect.googleapis.com/v1/userinfo",
    );
    let github = provider_from_env(
        "TOKITO_AI_GITHUB_CLIENT_ID",
        "TOKITO_AI_GITHUB_CLIENT_SECRET",
        "TOKITO_AI_GITHUB_TOKEN_URL",
        "https://github.com/login/oauth/access_token",
        "TOKITO_AI_GITHUB_API_URL",
        "https://api.github.com/user/emails",
    );

    if google.is_none() && github.is_none() {
        return None;
    }

    tracing::info!(
        google = google.is_some(),
        github = github.is_some(),
        base = %public_base_url,
        "oauth enabled"
    );

    Some(Arc::new(OauthState::new(
        store,
        jwt_secret,
        public_base_url,
        google,
        github,
    )))
}

fn provider_from_env(
    id_var: &str,
    secret_var: &str,
    token_url_var: &str,
    token_url_default: &str,
    api_url_var: &str,
    api_url_default: &str,
) -> Option<ProviderConfig> {
    let client_id = non_empty_env(id_var)?;
    let client_secret = non_empty_env(secret_var)?;
    let token_url = non_empty_env(token_url_var).unwrap_or_else(|| token_url_default.to_string());
    let api_url = non_empty_env(api_url_var).unwrap_or_else(|| api_url_default.to_string());
    Some(ProviderConfig {
        client_id,
        client_secret,
        token_url,
        api_url,
    })
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 32 random bytes as lowercase hex — the CSRF state token.
fn random_state() -> String {
    let mut buf = [0u8; 32];
    rand::rng().fill(&mut buf[..]);
    let mut out = String::with_capacity(64);
    for byte in buf {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// A fresh `XXXX-XXXX` pairing code from the unambiguous alphabet.
fn generate_login_code() -> String {
    let mut rng = rand::rng();
    let mut out = String::with_capacity(9);
    for i in 0..8 {
        if i == 4 {
            out.push('-');
        }
        let idx = rng.random_range(0..CODE_ALPHABET.len());
        out.push(CODE_ALPHABET[idx] as char);
    }
    out
}

/// Canonicalize a pairing code before hashing: uppercase, drop spaces/hyphens.
/// The hash of this canonical form is what we store and look up.
fn canonical_code(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(|c| c.to_uppercase())
        .collect()
}

/// Minimal HTML escaping for text interpolated into our result pages.
fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

// ---- query params -----------------------------------------------------------

#[derive(Deserialize)]
pub struct StartQuery {
    port: Option<u16>,
}

#[derive(Deserialize)]
pub struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct ExchangeRequest {
    code: String,
}

// ---- HTML pages -------------------------------------------------------------

/// Shared page chrome: dark navy, mint accent, monospace — a much simpler echo
/// of the landing page. `body` is trusted (built from escaped parts).
fn page(title: &str, body: &str) -> Html<String> {
    Html(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<title>{title}</title><style>\
:root{{color-scheme:dark}}\
*{{box-sizing:border-box}}\
body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;\
background:#07101E;color:#E6EDF6;font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;padding:24px}}\
.card{{max-width:440px;width:100%;text-align:center;border:1px solid #14263d;border-radius:14px;\
padding:32px 28px;background:linear-gradient(180deg,#0a1626,#07101E)}}\
.mark{{letter-spacing:.28em;font-size:13px;color:#08C9AA;text-transform:uppercase;margin-bottom:20px}}\
h1{{font-size:18px;font-weight:600;margin:0 0 14px;color:#E6EDF6}}\
p{{font-size:13px;line-height:1.6;color:#93a4bd;margin:8px 0}}\
.email{{color:#5456F0}}\
.code{{font-size:34px;letter-spacing:.14em;font-weight:700;color:#08C9AA;margin:22px 0 8px}}\
.muted{{font-size:12px;color:#5f7391}}\
</style></head><body><div class=\"card\"><div class=\"mark\">Tokito</div>{body}</div></body></html>"
    ))
}

fn error_page(status: StatusCode, heading: &str, detail: &str) -> Response {
    let body = format!(
        "<h1>{}</h1><p>{}</p><p class=\"muted\">You can close this window and try again in Tokito.</p>",
        escape_html(heading),
        escape_html(detail)
    );
    (status, page("Sign-in error", &body)).into_response()
}

fn success_page(email: &str, code: &str) -> Response {
    let body = format!(
        "<h1>Signed in as <span class=\"email\">{}</span></h1>\
<p>Enter this code in Tokito to finish signing in:</p>\
<div class=\"code\">{}</div>\
<p class=\"muted\">This code expires in 5 minutes.</p>",
        escape_html(email),
        escape_html(code)
    );
    (StatusCode::OK, page("Signed in", &body)).into_response()
}

// ---- handlers ---------------------------------------------------------------

fn service_unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "status": "oauth_unavailable" })),
    )
        .into_response()
}

/// `GET /v1/auth/oauth/google/start`
pub async fn google_start(
    state: State<Option<Arc<OauthState>>>,
    query: Query<StartQuery>,
) -> Response {
    start(state, Provider::Google, query).await
}

/// `GET /v1/auth/oauth/github/start`
pub async fn github_start(
    state: State<Option<Arc<OauthState>>>,
    query: Query<StartQuery>,
) -> Response {
    start(state, Provider::Github, query).await
}

async fn start(
    State(state): State<Option<Arc<OauthState>>>,
    provider: Provider,
    Query(query): Query<StartQuery>,
) -> Response {
    let Some(state) = state else {
        return service_unavailable();
    };
    let Some(cfg) = state.provider_config(provider) else {
        return service_unavailable();
    };

    // Validate the loopback port; ignore anything outside the ephemeral range.
    let port = query.port.filter(|p| (1024..=65535).contains(p));

    let csrf = random_state();
    let stored = {
        let store = state.store.clone();
        let csrf = csrf.clone();
        let provider = provider.as_str().to_string();
        tokio::task::spawn_blocking(move || {
            store.store_oauth_state(&csrf, &provider, port, now_unix())
        })
        .await
    };
    if flatten(stored).is_err() {
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong",
            "Could not start the sign-in flow.",
        );
    }

    let redirect_uri = state.redirect_uri(provider);
    let auth_url = match provider {
        Provider::Google => {
            let mut u = url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth").unwrap();
            u.query_pairs_mut()
                .append_pair("client_id", &cfg.client_id)
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("response_type", "code")
                .append_pair("scope", "openid email")
                .append_pair("state", &csrf)
                .append_pair("prompt", "select_account");
            u
        }
        Provider::Github => {
            let mut u = url::Url::parse("https://github.com/login/oauth/authorize").unwrap();
            u.query_pairs_mut()
                .append_pair("client_id", &cfg.client_id)
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("scope", "user:email")
                .append_pair("state", &csrf);
            u
        }
    };

    redirect(auth_url.as_str())
}

fn redirect(location: &str) -> Response {
    (
        StatusCode::FOUND,
        [(header::LOCATION, location.to_string())],
    )
        .into_response()
}

/// `GET /v1/auth/oauth/google/callback`
pub async fn google_callback(
    state: State<Option<Arc<OauthState>>>,
    query: Query<CallbackQuery>,
) -> Response {
    callback(state, Provider::Google, query).await
}

/// `GET /v1/auth/oauth/github/callback`
pub async fn github_callback(
    state: State<Option<Arc<OauthState>>>,
    query: Query<CallbackQuery>,
) -> Response {
    callback(state, Provider::Github, query).await
}

async fn callback(
    State(state): State<Option<Arc<OauthState>>>,
    provider: Provider,
    Query(query): Query<CallbackQuery>,
) -> Response {
    let Some(state) = state else {
        return service_unavailable();
    };
    let Some(cfg) = state.provider_config(provider).cloned() else {
        return service_unavailable();
    };

    // Denied consent / provider-side error lands here as `?error=...`.
    if let Some(err) = query.error.as_deref() {
        let detail = if err == "access_denied" {
            "You declined to authorize Tokito.".to_string()
        } else {
            format!("The provider reported an error: {err}.")
        };
        return error_page(StatusCode::BAD_REQUEST, "Sign-in cancelled", &detail);
    }

    let (Some(code), Some(csrf)) = (query.code.as_deref(), query.state.as_deref()) else {
        return error_page(
            StatusCode::BAD_REQUEST,
            "Invalid request",
            "Missing authorization code or state.",
        );
    };

    // Consume the CSRF state (unknown/expired => reject). Also verify it was
    // minted for *this* provider.
    let consumed = {
        let store = state.store.clone();
        let csrf = csrf.to_string();
        let min = now_unix() - STATE_TTL_SECS;
        tokio::task::spawn_blocking(move || store.consume_oauth_state(&csrf, min)).await
    };
    let state_row = match flatten(consumed) {
        Ok(Some(row)) if row.provider == provider.as_str() => row,
        Ok(_) => {
            return error_page(
                StatusCode::BAD_REQUEST,
                "Sign-in expired",
                "This sign-in link is invalid or has expired. Please try again.",
            );
        }
        Err(err) => {
            tracing::error!(%err, "oauth state consume failed");
            return error_page(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Something went wrong",
                "Could not verify the sign-in request.",
            );
        }
    };

    // Exchange the code for a verified email, provider-specific.
    let redirect_uri = state.redirect_uri(provider);
    let email = match provider {
        Provider::Google => exchange_google(&state.http, &cfg, code, &redirect_uri).await,
        Provider::Github => exchange_github(&state.http, &cfg, code).await,
    };
    let email = match email {
        Ok(email) => email,
        Err(EmailError::NoVerifiedEmail(msg)) => {
            return error_page(StatusCode::BAD_REQUEST, "Cannot sign in", &msg);
        }
        Err(EmailError::Upstream(msg)) => {
            tracing::error!(provider = provider.as_str(), %msg, "oauth exchange failed");
            return error_page(
                StatusCode::BAD_GATEWAY,
                "Sign-in failed",
                "Could not complete sign-in with the provider. Please try again.",
            );
        }
    };

    let Some(email) = normalize_email(&email) else {
        return error_page(
            StatusCode::BAD_REQUEST,
            "Cannot sign in",
            "The provider returned an email we can't use.",
        );
    };

    // Upsert the account and mint a pairing code.
    let login_code = generate_login_code();
    let code_hash = hash_code(&canonical_code(&login_code));
    let now = now_unix();
    let minted = {
        let store = state.store.clone();
        let email = email.clone();
        tokio::task::spawn_blocking(move || -> Result<(), rusqlite::Error> {
            store.upsert_user(&email)?;
            store.store_login_code(&email, &code_hash, now, now + LOGIN_CODE_TTL_SECS)?;
            Ok(())
        })
        .await
    };
    if let Err(err) = flatten(minted) {
        tracing::error!(%err, "oauth login-code mint failed");
        return error_page(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong",
            "Could not finish signing you in.",
        );
    }

    // Redirect to the desktop loopback if it asked, else show the code.
    if let Some(port) = state_row.redirect_port {
        let mut loopback = url::Url::parse("http://127.0.0.1/oauth/callback").unwrap();
        loopback.set_port(Some(port)).ok();
        loopback.query_pairs_mut().append_pair("code", &login_code);
        redirect(loopback.as_str())
    } else {
        success_page(&email, &login_code)
    }
}

/// `POST /v1/auth/oauth/exchange`
pub async fn oauth_exchange(
    State(state): State<Option<Arc<OauthState>>>,
    Json(req): Json<ExchangeRequest>,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "status": "oauth_unavailable" })),
        );
    };

    let invalid = || {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "status": "invalid_code" })),
        )
    };

    let code_hash = hash_code(&canonical_code(&req.code));
    let now = now_unix();

    let verified = {
        let store = state.store.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<crate::User>, rusqlite::Error> {
            let Some(pending) = store.active_login_code(&code_hash)? else {
                return Ok(None);
            };
            // Do not distinguish "expired" from "never existed" to the caller.
            if pending.expires_at < now {
                // Consume the stale row so it can't linger.
                store.consume_login_code(pending.id)?;
                return Ok(None);
            }
            store.consume_login_code(pending.id)?;
            let user = store.upsert_user(&pending.email)?;
            Ok(Some(user))
        })
        .await
    };

    let user = match verified {
        Ok(Ok(Some(user))) => user,
        Ok(Ok(None)) => return invalid(),
        Ok(Err(err)) => {
            tracing::error!(%err, "oauth exchange verify failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "status": "error" })),
            );
        }
        Err(err) => {
            tracing::error!(%err, "oauth exchange task panicked");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "status": "error" })),
            );
        }
    };

    match issue_token(&state.jwt_secret, &user.email, &user.plan, now) {
        Ok(token) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "token": token,
                "email": user.email,
                "plan": user.plan,
            })),
        ),
        Err(err) => {
            tracing::error!(%err, "jwt issue failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "status": "error" })),
            )
        }
    }
}

// ---- provider token exchange ------------------------------------------------

/// Failure modes worth distinguishing to the browser.
enum EmailError {
    /// The account has no usable verified email (friendly, user-facing).
    NoVerifiedEmail(String),
    /// Network / provider / parse failure (logged, generic to the user).
    Upstream(String),
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
}

async fn exchange_google(
    http: &reqwest::Client,
    cfg: &ProviderConfig,
    code: &str,
    redirect_uri: &str,
) -> Result<String, EmailError> {
    let token: TokenResponse = http
        .post(&cfg.token_url)
        .form(&[
            ("code", code),
            ("client_id", cfg.client_id.as_str()),
            ("client_secret", cfg.client_secret.as_str()),
            ("redirect_uri", redirect_uri),
            ("grant_type", "authorization_code"),
        ])
        .send()
        .await
        .map_err(|e| EmailError::Upstream(format!("token request failed: {e}")))?
        .error_for_status()
        .map_err(|e| EmailError::Upstream(format!("token endpoint: {e}")))?
        .json()
        .await
        .map_err(|e| EmailError::Upstream(format!("token parse failed: {e}")))?;

    let access_token = token
        .access_token
        .ok_or_else(|| EmailError::Upstream("no access_token in response".into()))?;

    #[derive(Deserialize)]
    struct Userinfo {
        email: Option<String>,
        #[serde(default)]
        email_verified: EmailVerified,
    }

    let info: Userinfo = http
        .get(&cfg.api_url)
        .bearer_auth(&access_token)
        .send()
        .await
        .map_err(|e| EmailError::Upstream(format!("userinfo request failed: {e}")))?
        .error_for_status()
        .map_err(|e| EmailError::Upstream(format!("userinfo endpoint: {e}")))?
        .json()
        .await
        .map_err(|e| EmailError::Upstream(format!("userinfo parse failed: {e}")))?;

    if !info.email_verified.0 {
        return Err(EmailError::NoVerifiedEmail(
            "This Google account's email is not verified.".into(),
        ));
    }
    info.email
        .ok_or_else(|| EmailError::NoVerifiedEmail("No email on this Google account.".into()))
}

/// Google's `email_verified` may arrive as a JSON bool or a `"true"` string.
#[derive(Default)]
struct EmailVerified(bool);

impl<'de> Deserialize<'de> for EmailVerified {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error;
        let v = serde_json::Value::deserialize(deserializer)?;
        match v {
            serde_json::Value::Bool(b) => Ok(EmailVerified(b)),
            serde_json::Value::String(s) => Ok(EmailVerified(s == "true")),
            serde_json::Value::Null => Ok(EmailVerified(false)),
            other => Err(D::Error::custom(format!(
                "unexpected email_verified: {other}"
            ))),
        }
    }
}

async fn exchange_github(
    http: &reqwest::Client,
    cfg: &ProviderConfig,
    code: &str,
) -> Result<String, EmailError> {
    let token: TokenResponse = http
        .post(&cfg.token_url)
        .header(header::ACCEPT, "application/json")
        .form(&[
            ("code", code),
            ("client_id", cfg.client_id.as_str()),
            ("client_secret", cfg.client_secret.as_str()),
        ])
        .send()
        .await
        .map_err(|e| EmailError::Upstream(format!("token request failed: {e}")))?
        .error_for_status()
        .map_err(|e| EmailError::Upstream(format!("token endpoint: {e}")))?
        .json()
        .await
        .map_err(|e| EmailError::Upstream(format!("token parse failed: {e}")))?;

    let access_token = token
        .access_token
        .ok_or_else(|| EmailError::Upstream("no access_token in response".into()))?;

    #[derive(Deserialize)]
    struct GithubEmail {
        email: String,
        primary: bool,
        verified: bool,
    }

    // GitHub requires a User-Agent header on API requests.
    let emails: Vec<GithubEmail> = http
        .get(&cfg.api_url)
        .bearer_auth(&access_token)
        .header(header::USER_AGENT, "tokito-ai")
        .header(header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| EmailError::Upstream(format!("emails request failed: {e}")))?
        .error_for_status()
        .map_err(|e| EmailError::Upstream(format!("emails endpoint: {e}")))?
        .json()
        .await
        .map_err(|e| EmailError::Upstream(format!("emails parse failed: {e}")))?;

    // Prefer primary+verified, else first verified.
    let chosen = emails
        .iter()
        .find(|e| e.primary && e.verified)
        .or_else(|| emails.iter().find(|e| e.verified));

    match chosen {
        Some(e) => Ok(e.email.clone()),
        None => Err(EmailError::NoVerifiedEmail(
            "No verified email on this GitHub account.".into(),
        )),
    }
}

/// Collapse a `spawn_blocking` join result and its inner `Result`.
fn flatten<T, E>(result: Result<Result<T, E>, tokio::task::JoinError>) -> Result<T, String>
where
    E: std::fmt::Display,
{
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(err.to_string()),
        Err(err) => Err(format!("task panicked: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_code_shape_and_alphabet() {
        for _ in 0..200 {
            let c = generate_login_code();
            assert_eq!(c.len(), 9);
            assert_eq!(&c[4..5], "-");
            let body: String = c.chars().filter(|&ch| ch != '-').collect();
            assert_eq!(body.len(), 8);
            assert!(body.bytes().all(|b| CODE_ALPHABET.contains(&b)));
            // Unambiguous alphabet excludes 0/O/1/I.
            assert!(!body.contains('0') && !body.contains('1'));
        }
    }

    #[test]
    fn canonical_code_uppercases_and_strips() {
        assert_eq!(canonical_code(" ab2c-9xyz "), "AB2C9XYZ");
        assert_eq!(canonical_code("AB2C9XYZ"), "AB2C9XYZ");
        // Same canonical form => same hash.
        assert_eq!(
            hash_code(&canonical_code("ab2c-9xyz")),
            hash_code(&canonical_code("AB2C 9XYZ"))
        );
    }

    #[test]
    fn escape_html_escapes_specials() {
        let out = escape_html("a+x<script>@ex.com");
        assert!(!out.contains("<script>"));
        assert!(out.contains("&lt;script&gt;"));
    }

    #[test]
    fn random_state_is_64_hex() {
        let s = random_state();
        assert_eq!(s.len(), 64);
        assert!(s.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(s, random_state());
    }
}
