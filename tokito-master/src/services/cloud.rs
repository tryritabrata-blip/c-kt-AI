//! Tokito Cloud client + session logic.
//!
//! Talks to the hosted gateway (`https://api.tokito.dev` by default) for
//! passwordless sign-in: email OTP, Google/GitHub OAuth (server-mediated
//! pairing-code flow), and the `/v1/auth/me` account probe. See
//! `tokito-ai/docs/API.md` §Auth for the wire contract.
//!
//! The desktop app is a confidential-client-adjacent native app: the gateway
//! holds provider secrets and hands us a short-lived pairing code over a
//! loopback redirect, which we swap for the same 30-day JWT the OTP flow
//! issues. This module owns the loopback listener + the HTTP calls; the UI
//! state machine lives in `native/`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

use serde::Deserialize;

/// Default Tokito Cloud base URL. Overridable per-install via the
/// `[cloud] base_url` setting or the `TOKITO_CLOUD_BASE_URL` env var (dev).
pub const DEFAULT_CLOUD_BASE: &str = "https://api.tokito.dev";

/// How long the loopback listener waits for the browser redirect before it
/// gives up and the UI falls back to manual paste.
const OAUTH_LOOPBACK_TIMEOUT: Duration = Duration::from_secs(180);

/// Resolve the active cloud base URL: an explicit override wins, else the
/// `TOKITO_CLOUD_BASE_URL` env var, else [`DEFAULT_CLOUD_BASE`]. The returned
/// value never has a trailing slash.
pub fn resolve_base_url(override_base: &str) -> String {
    let raw = if !override_base.trim().is_empty() {
        override_base.trim().to_string()
    } else if let Ok(env) = std::env::var("TOKITO_CLOUD_BASE_URL") {
        if env.trim().is_empty() {
            DEFAULT_CLOUD_BASE.to_string()
        } else {
            env.trim().to_string()
        }
    } else {
        DEFAULT_CLOUD_BASE.to_string()
    };
    raw.trim_end_matches('/').to_string()
}

/// An authenticated Tokito Cloud session. `token` is a 30-day HS256 JWT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudSession {
    pub token: String,
    pub email: String,
    pub plan: String,
}

/// The account fields `/v1/auth/me` returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAccount {
    pub email: String,
    pub plan: String,
}

/// A cloud OAuth provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OauthProvider {
    Google,
    Github,
}

impl OauthProvider {
    pub fn slug(self) -> &'static str {
        match self {
            OauthProvider::Google => "google",
            OauthProvider::Github => "github",
        }
    }
}

/// Failure modes surfaced to the sign-in UI. Distinct variants so the dialog
/// can render calm, specific inline copy (cooldown vs. invalid code vs. a
/// transient network blip).
#[derive(Debug, thiserror::Error)]
pub enum CloudError {
    /// Under the 60s per-email OTP cooldown.
    #[error("wait a moment before requesting another code")]
    Cooldown,
    /// More than 5 OTP requests for this email in the last hour.
    #[error("too many code requests; try again later")]
    RateLimited,
    /// The mailer failed to deliver the code.
    #[error("could not send the code; try again")]
    SendFailed,
    /// Wrong, expired, or already-used OTP / pairing code.
    #[error("that code is invalid or expired")]
    InvalidCode,
    /// Missing/expired bearer — the session is no longer valid.
    #[error("session expired")]
    Unauthorized,
    /// The route is disabled server-side (auth/oauth not configured).
    #[error("this sign-in method is not available right now")]
    Unavailable,
    /// Network / transport failure.
    #[error("network error: {0}")]
    Network(String),
    /// Anything else (unexpected status, malformed body).
    #[error("unexpected server response")]
    Unexpected,
}

#[derive(Deserialize)]
struct SessionBody {
    token: String,
    email: String,
    #[serde(default = "default_plan")]
    plan: String,
}

#[derive(Deserialize)]
struct MeBody {
    email: String,
    #[serde(default = "default_plan")]
    plan: String,
}

fn default_plan() -> String {
    "free".into()
}

/// Build a short-timeout reqwest client for cloud auth calls. Mirrors the
/// per-provider clients in `services/llm/*` (a plain builder with a timeout).
fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .expect("reqwest client builder infallible with default config")
}

/// `POST /v1/auth/otp/request` — ask the gateway to email a sign-in code.
pub async fn otp_request(base: &str, email: &str) -> Result<(), CloudError> {
    let base = resolve_base_url(base);
    let url = format!("{base}/v1/auth/otp/request");
    let resp = client()
        .post(url)
        .json(&serde_json::json!({ "email": email.trim() }))
        .send()
        .await
        .map_err(|e| CloudError::Network(e.to_string()))?;
    match resp.status().as_u16() {
        200 => Ok(()),
        429 => Err(classify_429(resp).await),
        502 => Err(CloudError::SendFailed),
        503 => Err(CloudError::Unavailable),
        _ => Err(CloudError::Unexpected),
    }
}

/// `POST /v1/auth/otp/verify` — swap `(email, code)` for a session.
pub async fn otp_verify(base: &str, email: &str, code: &str) -> Result<CloudSession, CloudError> {
    let base = resolve_base_url(base);
    let url = format!("{base}/v1/auth/otp/verify");
    let resp = client()
        .post(url)
        .json(&serde_json::json!({ "email": email.trim(), "code": code.trim() }))
        .send()
        .await
        .map_err(|e| CloudError::Network(e.to_string()))?;
    session_from_response(resp).await
}

/// `POST /v1/auth/oauth/exchange` — swap an OAuth pairing code for a session.
pub async fn oauth_exchange(base: &str, code: &str) -> Result<CloudSession, CloudError> {
    let base = resolve_base_url(base);
    let url = format!("{base}/v1/auth/oauth/exchange");
    let resp = client()
        .post(url)
        .json(&serde_json::json!({ "code": code.trim() }))
        .send()
        .await
        .map_err(|e| CloudError::Network(e.to_string()))?;
    session_from_response(resp).await
}

/// `GET /v1/auth/me` — probe the account behind a bearer token.
pub async fn me(base: &str, token: &str) -> Result<CloudAccount, CloudError> {
    let base = resolve_base_url(base);
    let url = format!("{base}/v1/auth/me");
    let resp = client()
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| CloudError::Network(e.to_string()))?;
    match resp.status().as_u16() {
        200 => {
            let body: MeBody = resp.json().await.map_err(|_| CloudError::Unexpected)?;
            Ok(CloudAccount {
                email: body.email,
                plan: body.plan,
            })
        }
        401 => Err(CloudError::Unauthorized),
        503 => Err(CloudError::Unavailable),
        _ => Err(CloudError::Unexpected),
    }
}

/// Build the provider `/start` URL the system browser is pointed at. Public
/// so the UI can `open` it after the loopback listener is bound.
pub fn oauth_start_url(base: &str, provider: OauthProvider, port: u16) -> String {
    let base = resolve_base_url(base);
    format!("{base}/v1/auth/oauth/{}/start?port={port}", provider.slug())
}

async fn session_from_response(resp: reqwest::Response) -> Result<CloudSession, CloudError> {
    match resp.status().as_u16() {
        200 => {
            let body: SessionBody = resp.json().await.map_err(|_| CloudError::Unexpected)?;
            Ok(CloudSession {
                token: body.token,
                email: body.email,
                plan: body.plan,
            })
        }
        401 => Err(CloudError::InvalidCode),
        503 => Err(CloudError::Unavailable),
        _ => Err(CloudError::Unexpected),
    }
}

/// The gateway distinguishes cooldown from rate_limited in the 429 JSON
/// body's `status` field; fall back to [`CloudError::Cooldown`] when the body
/// is unreadable or unrecognised.
async fn classify_429(resp: reqwest::Response) -> CloudError {
    match resp.json::<serde_json::Value>().await {
        Ok(body) => match body.get("status").and_then(|s| s.as_str()) {
            Some("rate_limited") => CloudError::RateLimited,
            _ => CloudError::Cooldown,
        },
        Err(_) => CloudError::Cooldown,
    }
}

// ---------------------------------------------------------------------------
// OAuth loopback listener
// ---------------------------------------------------------------------------

/// A bound loopback listener waiting for the browser's `/oauth/callback`
/// redirect. Bind it (learning the ephemeral `port`), open the browser at
/// [`oauth_start_url`] with that port, then call [`Self::wait_for_code`].
pub struct OauthLoopback {
    listener: TcpListener,
    port: u16,
}

impl OauthLoopback {
    /// Bind `127.0.0.1` on an OS-chosen ephemeral port.
    pub fn bind() -> Result<Self, CloudError> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| CloudError::Network(e.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|e| CloudError::Network(e.to_string()))?
            .port();
        Ok(Self { listener, port })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Serve exactly one `GET /oauth/callback?code=...`, respond with a
    /// branded "return to Tokito" page, and return the pairing code. Blocks
    /// up to [`OAUTH_LOOPBACK_TIMEOUT`]; call from a blocking context (a
    /// spawned thread or `spawn_blocking`), not the egui frame thread.
    pub fn wait_for_code(self) -> Result<String, CloudError> {
        self.listener
            .set_nonblocking(false)
            .map_err(|e| CloudError::Network(e.to_string()))?;
        let deadline = std::time::Instant::now() + OAUTH_LOOPBACK_TIMEOUT;
        // A short accept timeout so we can re-check the overall deadline and
        // not block a whole process shutdown on a dangling browser tab.
        self.listener
            .set_nonblocking(true)
            .map_err(|e| CloudError::Network(e.to_string()))?;

        loop {
            if std::time::Instant::now() >= deadline {
                return Err(CloudError::Network("oauth loopback timed out".into()));
            }
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    if let Some(code) = handle_callback(stream) {
                        return Ok(code);
                    }
                    // A stray request without a code (favicon, preflight) —
                    // keep listening for the real redirect.
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(CloudError::Network(e.to_string())),
            }
        }
    }
}

/// Read one HTTP request off `stream`, extract `code` from
/// `GET /oauth/callback?code=...`, and write the branded response. Returns
/// `Some(code)` only for a well-formed callback carrying a code.
fn handle_callback(mut stream: TcpStream) -> Option<String> {
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).ok()?;
    let request = String::from_utf8_lossy(&buf[..n]);
    let request_line = request.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    let code = extract_code(target);
    let (status, body) = match &code {
        Some(_) => ("200 OK", success_page()),
        None => ("400 Bad Request", error_page()),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    code
}

/// Pull the `code` query parameter out of a request target like
/// `/oauth/callback?code=ABCD-1234`. Only accepts the `/oauth/callback` path.
fn extract_code(target: &str) -> Option<String> {
    let (path, query) = target.split_once('?')?;
    if path != "/oauth/callback" {
        return None;
    }
    for pair in query.split('&') {
        if let Some(value) = pair.strip_prefix("code=") {
            let decoded = percent_decode(value);
            let trimmed = decoded.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Minimal percent-decoding for the pairing code (`XXXX-XXXX` — only `%2D`
/// for the hyphen is plausible, but decode generally to be safe).
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn success_page() -> String {
    // Dark navy Tokito brand tile (#07101E), matching the app-icon lockup.
    r#"<!doctype html><html><head><meta charset="utf-8"><title>Tokito</title>
<style>
  html,body{height:100%;margin:0}
  body{display:flex;align-items:center;justify-content:center;
    background:#07101E;color:#E8ECF2;
    font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif}
  .card{text-align:center;padding:48px}
  .dot{width:44px;height:44px;border-radius:12px;background:#08C9AA;margin:0 auto 20px}
  h1{font-size:20px;font-weight:600;margin:0 0 8px}
  p{font-size:14px;color:#9AA5B4;margin:0}
</style></head><body><div class="card">
  <div class="dot"></div>
  <h1>Signed in</h1>
  <p>You can return to Tokito.</p>
</div></body></html>"#
        .to_string()
}

fn error_page() -> String {
    r#"<!doctype html><html><head><meta charset="utf-8"><title>Tokito</title>
<style>
  html,body{height:100%;margin:0}
  body{display:flex;align-items:center;justify-content:center;
    background:#07101E;color:#E8ECF2;
    font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif}
  .card{text-align:center;padding:48px}
  h1{font-size:20px;font-weight:600;margin:0 0 8px}
  p{font-size:14px;color:#9AA5B4;margin:0}
</style></head><body><div class="card">
  <h1>Sign-in failed</h1>
  <p>Return to Tokito and try again.</p>
</div></body></html>"#
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::net::SocketAddr;
    use tokio::net::TcpListener as TokioListener;

    /// Spin up a local fake gateway; returns its base URL + a shutdown guard.
    async fn spawn_fake(router: Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TokioListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn resolve_base_trims_trailing_slash() {
        assert_eq!(resolve_base_url("https://x.dev/"), "https://x.dev");
        assert_eq!(resolve_base_url("  https://x.dev  "), "https://x.dev");
    }

    #[test]
    fn resolve_base_falls_back_to_default() {
        // No override, and the env var is unlikely to be set in CI. Only
        // assert the shape when the env is absent to avoid flakiness.
        if std::env::var("TOKITO_CLOUD_BASE_URL").is_err() {
            assert_eq!(resolve_base_url(""), DEFAULT_CLOUD_BASE);
        }
    }

    #[test]
    fn oauth_start_url_carries_port_and_provider() {
        let url = oauth_start_url("https://api.tokito.dev", OauthProvider::Github, 54321);
        assert_eq!(
            url,
            "https://api.tokito.dev/v1/auth/oauth/github/start?port=54321"
        );
    }

    #[test]
    fn extract_code_only_accepts_callback_path() {
        assert_eq!(
            extract_code("/oauth/callback?code=ABCD-1234"),
            Some("ABCD-1234".to_string())
        );
        assert_eq!(
            extract_code("/oauth/callback?state=x&code=WXYZ-5678&foo=1"),
            Some("WXYZ-5678".to_string())
        );
        assert_eq!(extract_code("/favicon.ico"), None);
        assert_eq!(extract_code("/oauth/callback?state=x"), None);
        assert_eq!(extract_code("/other?code=ABCD-1234"), None);
    }

    #[test]
    fn percent_decode_handles_hyphen_escape() {
        assert_eq!(percent_decode("ABCD%2D1234"), "ABCD-1234");
        assert_eq!(percent_decode("plain"), "plain");
    }

    #[tokio::test]
    async fn otp_verify_happy_path() {
        let router = Router::new().route(
            "/v1/auth/otp/verify",
            post(|| async {
                Json(serde_json::json!({
                    "token": "jwt-abc", "email": "a@b.dev", "plan": "pro"
                }))
            }),
        );
        let (base, _h) = spawn_fake(router).await;
        let session = otp_verify(&base, "a@b.dev", "123456").await.unwrap();
        assert_eq!(session.token, "jwt-abc");
        assert_eq!(session.email, "a@b.dev");
        assert_eq!(session.plan, "pro");
    }

    #[tokio::test]
    async fn otp_verify_invalid_code_maps_to_invalid() {
        let router = Router::new().route(
            "/v1/auth/otp/verify",
            post(|| async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({ "status": "invalid_code" })),
                )
            }),
        );
        let (base, _h) = spawn_fake(router).await;
        let err = otp_verify(&base, "a@b.dev", "000000").await.unwrap_err();
        assert!(matches!(err, CloudError::InvalidCode));
    }

    #[tokio::test]
    async fn otp_request_cooldown_maps_to_cooldown() {
        let router = Router::new().route(
            "/v1/auth/otp/request",
            post(|| async {
                (
                    axum::http::StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({ "status": "cooldown" })),
                )
            }),
        );
        let (base, _h) = spawn_fake(router).await;
        let err = otp_request(&base, "a@b.dev").await.unwrap_err();
        assert!(matches!(
            err,
            CloudError::Cooldown | CloudError::RateLimited
        ));
    }

    #[tokio::test]
    async fn oauth_exchange_happy_and_401() {
        let router = Router::new().route(
            "/v1/auth/oauth/exchange",
            post(|| async {
                Json(serde_json::json!({
                    "token": "jwt-x", "email": "o@b.dev", "plan": "free"
                }))
            }),
        );
        let (base, _h) = spawn_fake(router).await;
        let session = oauth_exchange(&base, "ABCD-1234").await.unwrap();
        assert_eq!(session.token, "jwt-x");
        assert_eq!(session.plan, "free");

        let router401 = Router::new().route(
            "/v1/auth/oauth/exchange",
            post(|| async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({ "status": "invalid_code" })),
                )
            }),
        );
        let (base401, _h2) = spawn_fake(router401).await;
        let err = oauth_exchange(&base401, "NOPE-0000").await.unwrap_err();
        assert!(matches!(err, CloudError::InvalidCode));
    }

    #[tokio::test]
    async fn me_happy_and_401_expiry() {
        let router = Router::new().route(
            "/v1/auth/me",
            get(|| async { Json(serde_json::json!({ "email": "m@b.dev", "plan": "pro" })) }),
        );
        let (base, _h) = spawn_fake(router).await;
        let acct = me(&base, "jwt").await.unwrap();
        assert_eq!(acct.email, "m@b.dev");
        assert_eq!(acct.plan, "pro");

        let router401 = Router::new().route(
            "/v1/auth/me",
            get(|| async {
                (
                    axum::http::StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({ "status": "unauthorized" })),
                )
            }),
        );
        let (base401, _h2) = spawn_fake(router401).await;
        let err = me(&base401, "expired").await.unwrap_err();
        assert!(matches!(err, CloudError::Unauthorized));
    }

    #[tokio::test]
    async fn loopback_captures_code_and_serves_html() {
        let loopback = OauthLoopback::bind().unwrap();
        let port = loopback.port();
        // Drive the blocking listener on a thread; hit it with a client GET.
        let listener_task = tokio::task::spawn_blocking(move || loopback.wait_for_code());

        // Small delay so the listener is accepting before we connect.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let resp = reqwest::Client::new()
            .get(format!(
                "http://127.0.0.1:{port}/oauth/callback?code=ABCD-1234"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let html = resp.text().await.unwrap();
        assert!(html.contains("return to Tokito"));

        let code = listener_task.await.unwrap().unwrap();
        assert_eq!(code, "ABCD-1234");
    }
}
