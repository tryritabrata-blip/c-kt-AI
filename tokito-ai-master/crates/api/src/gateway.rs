//! Plan entitlements + usage metering wrapped around the two LLM proxy routes.
//!
//! The `llm-gateway` crate stays a dumb, reusable reverse proxy. Everything that
//! needs to know about accounts, plans, and usage lives here in the api crate,
//! which is the only layer that has all three of: the auth JWT secret, the
//! entitlement policy, and the metering store.
//!
//! Request flow (per proxy route):
//!  1. Authenticate. Production enables `require_auth`, making a valid Bearer
//!     JWT mandatory (401 otherwise). Explicit open development mode permits
//!     anonymous requests but still honours a presented valid JWT.
//!  2. For an authenticated caller: parse the body's `"model"`, enforce the
//!     plan's model allowlist (403) and monthly token budget (429).
//!  3. Forward to the existing proxy handler.
//!  4. Tee the response body through a usage scanner and, once it completes,
//!     record the caller's real token usage fire-and-forget.
//!
//! Anonymous requests are never metered and never blocked by plan limits; the
//! gateway's own `TOKITO_AI_GATEWAY_API_KEY` check inside `llm-gateway` still
//! applies to them.

use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use futures::ready;
use http_body::{Body as HttpBody, Frame};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokito_ai_auth::{validate_token, AuthStore};
use tokito_ai_llm_gateway::{chat_completions, responses, GatewayState};
use tokito_ai_metering::{
    usage_from_json_body, ApiKind, Denial, Entitlements, MeteringStore, Plan, RequestAdmission,
    SseUsageScanner, Usage,
};

/// Everything the metered proxy routes need beyond the bare gateway.
pub struct GatewayContext {
    pub gateway: Arc<GatewayState>,
    pub entitlements: Entitlements,
    /// JWT secret + metering store. `None` permits anonymous proxying only when
    /// authentication is explicitly optional. Enforced mode fails closed.
    pub accounts: Option<Accounts>,
}

/// Auth + metering dependencies, present only when both are available.
#[derive(Clone)]
pub struct Accounts {
    pub jwt_secret: String,
    pub store: Arc<MeteringStore>,
    /// Account store, read here for the caller's *current* plan — the JWT's
    /// `plan` claim is baked in at issue time (30-day TTL) and would miss a
    /// plan change until re-login otherwise. One extra SQLite point-read per
    /// proxied request, done via `spawn_blocking` like the other store calls.
    pub accounts_store: Arc<AuthStore>,
}

impl GatewayContext {
    /// Open the metering store under `TOKITO_AI_DATA_DIR` (shared with auth).
    /// Returns `None` for `accounts` on any failure — tolerated, like the
    /// waitlist/auth stores.
    pub fn accounts_from_env() -> Option<Accounts> {
        let jwt_secret = std::env::var("TOKITO_AI_JWT_SECRET")
            .ok()
            .filter(|v| !v.trim().is_empty())?;
        let dir = std::env::var("TOKITO_AI_DATA_DIR").unwrap_or_else(|_| "data".into());
        let dir = PathBuf::from(dir);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            tracing::warn!(?dir, %err, "metering disabled: cannot create data dir");
            return None;
        }
        let store = match MeteringStore::open(&dir.join("tokito-ai.sqlite")) {
            Ok(store) => Arc::new(store),
            Err(err) => {
                tracing::warn!(?dir, %err, "metering disabled: cannot open sqlite store");
                return None;
            }
        };
        let accounts_store = match AuthStore::open(&dir.join("tokito-ai.sqlite")) {
            Ok(store) => Arc::new(store),
            Err(err) => {
                tracing::warn!(?dir, %err, "metering disabled: cannot open accounts store");
                return None;
            }
        };
        Some(Accounts {
            jwt_secret,
            store,
            accounts_store,
        })
    }
}

/// The subset of a route needed to shape the usage payload.
#[derive(Clone, Copy)]
enum Route {
    ChatCompletions,
    Responses,
}

impl Route {
    fn api_kind(self) -> ApiKind {
        match self {
            Route::ChatCompletions => ApiKind::ChatCompletions,
            Route::Responses => ApiKind::Responses,
        }
    }
}

/// An OpenAI-style error body, matching `llm-gateway`'s error shape.
fn openai_error(status: StatusCode, message: &str, error_type: &str, code: &str) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": {
                "message": message,
                "type": error_type,
                "code": code,
            }
        })),
    )
        .into_response()
}

/// The authenticated caller for a request, if any.
struct Caller {
    email: String,
    plan: Plan,
}

/// A rejection reason, kept small (an enum, not a full `Response`) so the
/// `Result`s that carry it don't trip clippy's `result_large_err`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reject {
    Unauthorized,
    ModelNotAllowed,
    BudgetExhausted,
    RateLimited { retry_after_seconds: i64 },
}

impl Reject {
    fn into_response(self) -> Response {
        match self {
            Reject::Unauthorized => openai_error(
                StatusCode::UNAUTHORIZED,
                "authentication required",
                "invalid_request_error",
                "unauthorized",
            ),
            Reject::ModelNotAllowed => openai_error(
                StatusCode::FORBIDDEN,
                "model not available on your plan",
                "invalid_request_error",
                "model_not_allowed",
            ),
            Reject::BudgetExhausted => openai_error(
                StatusCode::TOO_MANY_REQUESTS,
                "monthly token budget exhausted",
                "insufficient_quota",
                "budget_exhausted",
            ),
            Reject::RateLimited {
                retry_after_seconds,
            } => {
                let mut response = openai_error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "request rate limit exceeded",
                    "rate_limit_error",
                    "rate_limited",
                );
                if let Ok(value) = HeaderValue::from_str(&retry_after_seconds.to_string()) {
                    response.headers_mut().insert(header::RETRY_AFTER, value);
                }
                response
            }
        }
    }
}

/// Resolve the caller from the `Authorization` header per the require_auth
/// policy. Returns:
///  * `Ok(Some(caller))` — a valid JWT was presented; enforce + meter.
///  * `Ok(None)` — no JWT and auth not required; proceed anonymously.
///  * `Err(Reject::Unauthorized)` — reject with a 401.
///
/// The caller's `plan` is read fresh from the account store rather than
/// taken from the JWT claim: the claim is baked in at issue time (30-day
/// TTL), so a plan change made via billing wouldn't take effect until
/// re-login otherwise. The claim's plan is used only as a fallback if the
/// store lookup errors; if the user row is missing entirely, we fail toward
/// `free` (the stricter tier) rather than trust the claim.
async fn resolve_caller(
    ctx: &GatewayContext,
    headers: &HeaderMap,
) -> Result<Option<Caller>, Reject> {
    let Some(accounts) = ctx.accounts.as_ref() else {
        return if ctx.entitlements.require_auth {
            Err(Reject::Unauthorized)
        } else {
            Ok(None)
        };
    };

    match bearer(headers) {
        Some(token) => match validate_token(&accounts.jwt_secret, token) {
            Ok(claims) => {
                let plan = fresh_plan(accounts, &claims.sub, &claims.plan).await;
                Ok(Some(Caller {
                    plan,
                    email: claims.sub,
                }))
            }
            // Soft rollout: an invalid token on an open gateway is treated as
            // anonymous rather than rejected.
            Err(_) if !ctx.entitlements.require_auth => Ok(None),
            Err(_) => Err(Reject::Unauthorized),
        },
        None if ctx.entitlements.require_auth => Err(Reject::Unauthorized),
        None => Ok(None),
    }
}

/// Look up `email`'s current plan in the account store. Falls back to
/// `claim_plan` only if the lookup itself errors (DB hiccup); if the store is
/// reachable but has no row for this user, that's treated as `free`.
async fn fresh_plan(accounts: &Accounts, email: &str, claim_plan: &str) -> Plan {
    let store = accounts.accounts_store.clone();
    let email = email.to_string();
    match tokio::task::spawn_blocking(move || store.find_user(&email)).await {
        Ok(Ok(Some(user))) => Plan::from_claim(&user.plan),
        Ok(Ok(None)) => Plan::Free,
        Ok(Err(err)) => {
            tracing::error!(%err, "plan lookup failed; falling back to claim plan");
            Plan::from_claim(claim_plan)
        }
        Err(err) => {
            tracing::error!(%err, "plan lookup task panicked; falling back to claim plan");
            Plan::from_claim(claim_plan)
        }
    }
}

/// Extract a `Bearer` token from the `Authorization` header.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?
        .trim();
    (!token.is_empty()).then_some(token)
}

/// Pull the `"model"` field out of a request body, if present.
fn model_of(body: &Bytes) -> Option<String> {
    let json: serde_json::Value = serde_json::from_slice(body).ok()?;
    json.get("model")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// Enforce a caller's plan for `model`. `Ok(())` allows; `Err` is the reason.
fn enforce(
    ctx: &GatewayContext,
    accounts: &Accounts,
    caller: &Caller,
    model: &str,
) -> Result<(), Reject> {
    // Only query usage if the plan actually has a finite cap.
    let used = if ctx.entitlements.has_budget_cap(caller.plan) {
        accounts
            .store
            .tokens_this_month(&caller.email)
            .unwrap_or_else(|err| {
                // Fail open on a metering read error: don't block paid traffic
                // because the DB hiccuped. Logged for visibility.
                tracing::error!(%err, "usage lookup failed; allowing request");
                0
            })
    } else {
        0
    };

    match ctx.entitlements.check(caller.plan, model, used) {
        Err(Denial::ModelNotAllowed) => return Err(Reject::ModelNotAllowed),
        Err(Denial::BudgetExhausted) => return Err(Reject::BudgetExhausted),
        Ok(()) => {}
    }

    let request_limit = ctx.entitlements.request_limit(caller.plan);
    match accounts.store.admit_request(
        &caller.email,
        request_limit,
        ctx.entitlements.request_window_seconds(),
    ) {
        Ok(RequestAdmission::Admitted) => Ok(()),
        Ok(RequestAdmission::Limited {
            retry_after_seconds,
        }) => {
            tracing::info!(plan = ?caller.plan, "LLM request rate limited");
            Err(Reject::RateLimited {
                retry_after_seconds,
            })
        }
        Err(err) => {
            tracing::error!(%err, "request-rate admission failed; rejecting request");
            Err(Reject::RateLimited {
                retry_after_seconds: 1,
            })
        }
    }
}

/// Shared body of both metered handlers.
async fn handle(
    ctx: Arc<GatewayContext>,
    route: Route,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let caller = match resolve_caller(&ctx, &headers).await {
        Ok(caller) => caller,
        Err(reject) => return reject.into_response(),
    };

    // Enforce plan limits for authenticated callers before spending upstream.
    let metered = if let (Some(caller), Some(accounts)) = (&caller, ctx.accounts.as_ref()) {
        let model = model_of(&body).unwrap_or_default();
        if let Err(reject) = enforce(&ctx, accounts, caller, &model) {
            return reject.into_response();
        }
        Some((caller.email.clone(), model, accounts.store.clone()))
    } else {
        None
    };

    // Forward to the reusable proxy handler.
    let state = State(ctx.gateway.clone());
    let proxied = match route {
        Route::ChatCompletions => chat_completions(state, headers, body).await,
        Route::Responses => responses(state, headers, body).await,
    };
    let response = match proxied {
        Ok(resp) => resp,
        Err(err) => return err.into_response(),
    };

    // Only wrap the body for authenticated callers we intend to meter, and only
    // for 2xx responses (errors carry no usable usage).
    let Some((email, model, store)) = metered else {
        return response;
    };
    if !response.status().is_success() {
        return response;
    }

    wrap_metered(response, route, email, model, store)
}

/// Replace the response body with one that tees bytes through a usage scanner
/// and records the total once the stream completes.
fn wrap_metered(
    response: Response,
    route: Route,
    email: String,
    model: String,
    store: Arc<MeteringStore>,
) -> Response {
    let is_stream = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.contains("text/event-stream"))
        .unwrap_or(false);

    let (parts, body) = response.into_parts();
    let recorder = Recorder {
        email,
        model,
        store,
    };
    let metered = MeteredBody {
        inner: body,
        scanner: if is_stream {
            Some(SseUsageScanner::new(route.api_kind()))
        } else {
            None
        },
        buffered: if is_stream { None } else { Some(Vec::new()) },
        kind: route.api_kind(),
        recorder: Some(recorder),
    };
    Response::from_parts(parts, Body::new(metered))
}

/// Carries the identity needed to persist usage, fire-and-forget.
struct Recorder {
    email: String,
    model: String,
    store: Arc<MeteringStore>,
}

impl Recorder {
    fn record(self, usage: Usage) {
        if usage.prompt_tokens == 0 && usage.completion_tokens == 0 {
            tracing::debug!(email = %self.email, model = %self.model, "no usage to record");
            return;
        }
        // Never block or fail the client response on metering. spawn_blocking
        // because the store is synchronous SQLite.
        tokio::task::spawn_blocking(move || {
            if let Err(err) = self.store.record(
                &self.email,
                &self.model,
                usage.prompt_tokens,
                usage.completion_tokens,
            ) {
                tracing::error!(%err, "usage record failed");
            }
        });
    }
}

pin_project_lite::pin_project! {
    /// Body adapter that observes token usage as bytes pass through.
    ///
    /// Streaming: `scanner` is fed every data frame; `buffered` is `None`.
    /// Non-streaming: bytes are copied into `buffered` and parsed once at end.
    /// Either way, `recorder` fires exactly once when the inner body ends.
    struct MeteredBody {
        #[pin]
        inner: Body,
        scanner: Option<SseUsageScanner>,
        buffered: Option<Vec<u8>>,
        kind: ApiKind,
        recorder: Option<Recorder>,
    }
}

impl HttpBody for MeteredBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let mut this = self.project();
        match ready!(this.inner.as_mut().poll_frame(cx)) {
            Some(Ok(frame)) => {
                if let Some(data) = frame.data_ref() {
                    if let Some(scanner) = this.scanner.as_mut() {
                        scanner.push(data);
                    } else if let Some(buf) = this.buffered.as_mut() {
                        buf.extend_from_slice(data);
                    }
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Some(Err(err)) => Poll::Ready(Some(Err(err))),
            None => {
                // Stream ended cleanly — resolve usage and record it once.
                if let Some(recorder) = this.recorder.take() {
                    let usage = if let Some(scanner) = this.scanner.take() {
                        scanner.finish()
                    } else if let Some(buf) = this.buffered.take() {
                        usage_from_json_body(*this.kind, &buf)
                    } else {
                        None
                    };
                    if let Some(usage) = usage {
                        recorder.record(usage);
                    } else {
                        tracing::debug!("no usage found in response body");
                    }
                }
                Poll::Ready(None)
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// `POST /v1/chat/completions` with entitlement enforcement + metering.
pub async fn metered_chat_completions(
    State(ctx): State<Arc<GatewayContext>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle(ctx, Route::ChatCompletions, headers, body).await
}

/// `POST /v1/responses` with entitlement enforcement + metering.
pub async fn metered_responses(
    State(ctx): State<Arc<GatewayContext>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle(ctx, Route::Responses, headers, body).await
}
