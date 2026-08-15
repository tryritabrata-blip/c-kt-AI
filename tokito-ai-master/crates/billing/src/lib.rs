//! Razorpay subscription billing for the Pro plan.
//!
//! Mirrors the auth/waitlist graceful-degradation pattern: billing is enabled
//! only when all required Razorpay environment variables are set. When
//! disabled, routes answer `503 {"status":"billing_unavailable"}`.
//!
//! Storage lives in [`tokito_ai_auth::AuthStore`] (same `tokito-ai.sqlite`
//! file as accounts): a `subscriptions` table plus `AuthStore::set_plan`. A
//! separate `BillingStore` over the same file was considered, but the plan
//! and subscription rows are two views of one fact (does this email have an
//! active paid subscription?) that must never drift apart, so keeping the
//! write path in one struct — the same one that owns `users.plan` — is the
//! pragmatic choice: no second `Mutex<Connection>` on the same file, no
//! cross-store coordination for what is fundamentally one transaction's
//! worth of state.
//!
//! Endpoints (wired in the api crate):
//!  * `POST /v1/billing/subscription` — bearer JWT required; creates a
//!    Razorpay subscription for the caller and returns its checkout URL.
//!  * `GET /v1/billing/status` — bearer JWT required; current plan +
//!    latest subscription.
//!  * `POST /v1/billing/webhook` — no auth header; verified via
//!    `X-Razorpay-Signature` (HMAC-SHA256 of the raw body, hex-encoded).

mod razorpay;
mod webhook;

pub use razorpay::{RazorpayClient, RazorpayError, Subscription as RazorpaySubscription};
pub use webhook::verify_signature;

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokito_ai_auth::{validate_token, AuthStore};

/// Everything the billing routes need: the Razorpay client, config, JWT
/// secret (to authenticate callers), and the shared account store.
pub struct BillingState {
    pub client: RazorpayClient,
    pub plan_id: String,
    pub webhook_secret: String,
    pub jwt_secret: String,
    pub store: Arc<AuthStore>,
}

impl BillingState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: RazorpayClient,
        plan_id: String,
        webhook_secret: String,
        jwt_secret: String,
        store: Arc<AuthStore>,
    ) -> Self {
        Self {
            client,
            plan_id,
            webhook_secret,
            jwt_secret,
            store,
        }
    }
}

/// Build billing state from the environment, or `None` if disabled.
///
/// Requires `TOKITO_AI_RAZORPAY_KEY_ID`, `TOKITO_AI_RAZORPAY_KEY_SECRET`,
/// `TOKITO_AI_RAZORPAY_PLAN_ID`, and `TOKITO_AI_RAZORPAY_WEBHOOK_SECRET`; also
/// `TOKITO_AI_JWT_SECRET` since the subscription/status routes require a
/// valid bearer JWT. `TOKITO_AI_RAZORPAY_BASE_URL` overrides the Razorpay API
/// base (defaults to `https://api.razorpay.com`) so tests can point at a fake
/// upstream.
///
/// The account store is shared with auth: same `TOKITO_AI_DATA_DIR`,
/// `tokito-ai.sqlite`. If it can't be opened, billing is disabled — same
/// tolerance as auth/waitlist so a bad volume never takes the gateway down.
pub fn billing_from_env(store: Option<Arc<AuthStore>>) -> Option<Arc<BillingState>> {
    let key_id = non_empty_env("TOKITO_AI_RAZORPAY_KEY_ID")?;
    let key_secret = non_empty_env("TOKITO_AI_RAZORPAY_KEY_SECRET")?;
    let plan_id = non_empty_env("TOKITO_AI_RAZORPAY_PLAN_ID")?;
    let webhook_secret = non_empty_env("TOKITO_AI_RAZORPAY_WEBHOOK_SECRET")?;
    let jwt_secret = non_empty_env("TOKITO_AI_JWT_SECRET")?;
    let base_url = std::env::var("TOKITO_AI_RAZORPAY_BASE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "https://api.razorpay.com".to_string());
    let store = store?;

    let client = match RazorpayClient::new(base_url, key_id, key_secret) {
        Ok(client) => client,
        Err(err) => {
            tracing::warn!(%err, "billing disabled: cannot build razorpay client");
            return None;
        }
    };

    Some(Arc::new(BillingState::new(
        client,
        plan_id,
        webhook_secret,
        jwt_secret,
        store,
    )))
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

fn status_json(code: StatusCode, status: &'static str) -> (StatusCode, Json<serde_json::Value>) {
    (code, Json(serde_json::json!({ "status": status })))
}

/// Extract a `Bearer` token from the `Authorization` header.
fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?
        .trim();
    (!token.is_empty()).then_some(token)
}

/// Authenticate the caller from the `Authorization` header. Returns the
/// normalized email from the JWT `sub` claim.
fn authenticate(state: &BillingState, headers: &HeaderMap) -> Result<String, StatusCode> {
    let token = bearer(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let claims = validate_token(&state.jwt_secret, token).map_err(|_| StatusCode::UNAUTHORIZED)?;
    Ok(claims.sub)
}

#[derive(Serialize)]
struct SubscriptionResponse {
    subscription_id: String,
    short_url: String,
}

/// `POST /v1/billing/subscription`
pub async fn create_subscription(
    State(state): State<Option<Arc<BillingState>>>,
    headers: HeaderMap,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };

    let created = state
        .client
        .create_subscription(&state.plan_id, &email)
        .await;
    let subscription = match created {
        Ok(sub) => sub,
        Err(err) => {
            tracing::error!(%err, %email, "razorpay subscription create failed");
            return status_json(StatusCode::BAD_GATEWAY, "provider_error");
        }
    };

    let stored = {
        let store = state.store.clone();
        let email = email.clone();
        let subscription_id = subscription.id.clone();
        let status = subscription.status.clone();
        tokio::task::spawn_blocking(move || {
            store.upsert_subscription(&email, &subscription_id, &status, now_unix())
        })
        .await
    };
    if let Err(err) = flatten(stored) {
        tracing::error!(%err, %email, "subscription store failed");
        return status_json(StatusCode::INTERNAL_SERVER_ERROR, "error");
    }

    (
        StatusCode::OK,
        Json(
            serde_json::to_value(SubscriptionResponse {
                subscription_id: subscription.id,
                short_url: subscription.short_url,
            })
            .expect("serialize subscription response"),
        ),
    )
}

#[derive(Serialize)]
struct StatusResponse {
    email: String,
    plan: String,
    subscription_id: Option<String>,
    subscription_status: Option<String>,
}

/// `GET /v1/billing/status`
pub async fn billing_status(
    State(state): State<Option<Arc<BillingState>>>,
    headers: HeaderMap,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable");
    };
    let email = match authenticate(&state, &headers) {
        Ok(email) => email,
        Err(code) => return status_json(code, "unauthorized"),
    };

    let result = {
        let store = state.store.clone();
        let email = email.clone();
        tokio::task::spawn_blocking(move || {
            let user = store.find_user(&email)?;
            let subscription = store.latest_subscription_for_email(&email)?;
            Ok::<_, rusqlite::Error>((user, subscription))
        })
        .await
    };

    match flatten(result) {
        Ok((user, subscription)) => {
            let plan = user.map(|u| u.plan).unwrap_or_else(|| "free".to_string());
            (
                StatusCode::OK,
                Json(
                    serde_json::to_value(StatusResponse {
                        email,
                        plan,
                        subscription_id: subscription.as_ref().map(|s| s.subscription_id.clone()),
                        subscription_status: subscription.map(|s| s.status),
                    })
                    .expect("serialize status response"),
                ),
            )
        }
        Err(err) => {
            tracing::error!(%err, %email, "billing status lookup failed");
            status_json(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
    }
}

/// Razorpay webhook payload shapes we care about — just enough to route the
/// event and resolve the subscription + fallback email.
#[derive(Deserialize)]
struct WebhookPayload {
    event: String,
    payload: WebhookEntityPayload,
}

#[derive(Deserialize)]
struct WebhookEntityPayload {
    subscription: Option<WebhookSubscription>,
}

#[derive(Deserialize)]
struct WebhookSubscription {
    entity: WebhookSubscriptionEntity,
}

#[derive(Deserialize)]
struct WebhookSubscriptionEntity {
    id: String,
    notes: Option<WebhookNotes>,
}

#[derive(Deserialize)]
struct WebhookNotes {
    email: Option<String>,
}

/// Map a Razorpay subscription event to the plan it implies, or `None` if the
/// event type isn't one we act on.
fn plan_for_event(event: &str) -> Option<&'static str> {
    match event {
        "subscription.activated" | "subscription.charged" => Some("pro"),
        "subscription.cancelled"
        | "subscription.completed"
        | "subscription.expired"
        | "subscription.halted"
        | "subscription.paused" => Some("free"),
        _ => None,
    }
}

/// `POST /v1/billing/webhook`
pub async fn billing_webhook(
    State(state): State<Option<Arc<BillingState>>>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<serde_json::Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "billing_unavailable");
    };

    let Some(signature) = headers
        .get("X-Razorpay-Signature")
        .and_then(|v| v.to_str().ok())
    else {
        return status_json(StatusCode::BAD_REQUEST, "missing_signature");
    };

    if !verify_signature(&state.webhook_secret, &body, signature) {
        tracing::warn!("razorpay webhook signature verification failed");
        return status_json(StatusCode::BAD_REQUEST, "invalid_signature");
    }

    let Ok(parsed) = serde_json::from_slice::<WebhookPayload>(&body) else {
        return status_json(StatusCode::BAD_REQUEST, "malformed_body");
    };

    let Some(subscription) = parsed.payload.subscription.as_ref() else {
        // Verified event with no subscription entity (e.g. payment-only
        // events). Nothing to do; Razorpay must not retry forever.
        return status_json(StatusCode::OK, "ok");
    };

    let subscription_id = subscription.entity.id.clone();
    let notes_email = subscription
        .entity
        .notes
        .as_ref()
        .and_then(|n| n.email.clone());

    let Some(new_plan) = plan_for_event(&parsed.event) else {
        tracing::warn!(event = %parsed.event, %subscription_id, "unhandled razorpay webhook event");
        return status_json(StatusCode::OK, "ok");
    };

    // Razorpay's event-name-to-status mapping is intentionally the same
    // string used for `plan_for_event`'s match arms, minus the
    // "subscription." prefix, which is also a reasonable persisted status.
    let status = parsed
        .event
        .strip_prefix("subscription.")
        .unwrap_or(parsed.event.as_str())
        .to_string();

    let resolved_email = {
        let store = state.store.clone();
        let subscription_id = subscription_id.clone();
        tokio::task::spawn_blocking(move || store.find_email_by_subscription(&subscription_id))
            .await
    };

    let email = match flatten(resolved_email) {
        Ok(Some(email)) => Some(email),
        Ok(None) => notes_email,
        Err(err) => {
            tracing::error!(%err, %subscription_id, "subscription lookup failed");
            None
        }
    };

    let Some(email) = email else {
        tracing::warn!(%subscription_id, event = %parsed.event, "webhook for unknown subscription with no notes.email fallback");
        return status_json(StatusCode::OK, "ok");
    };

    let apply = {
        let store = state.store.clone();
        let email = email.clone();
        let subscription_id = subscription_id.clone();
        let status = status.clone();
        let new_plan = new_plan.to_string();
        tokio::task::spawn_blocking(move || {
            store.upsert_subscription(&email, &subscription_id, &status, now_unix())?;
            store.set_plan(&email, &new_plan)?;
            Ok::<_, rusqlite::Error>(())
        })
        .await
    };

    if let Err(err) = flatten(apply) {
        tracing::error!(%err, %email, %subscription_id, "failed to apply webhook update");
        // Razorpay retries on non-2xx; a transient DB error is worth a retry.
        return status_json(StatusCode::INTERNAL_SERVER_ERROR, "error");
    }

    status_json(StatusCode::OK, "ok")
}

/// Collapse a `spawn_blocking` join result and its inner `Result` into one
/// error type, logging the join failure distinctly from the store error.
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

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
