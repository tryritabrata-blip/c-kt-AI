//! Minimal Razorpay Subscriptions API client — just the one call this
//! service needs (`POST /v1/subscriptions`), authenticated with HTTP basic
//! auth (`key_id:key_secret`), matching Razorpay's server-side API docs.

use serde::{Deserialize, Serialize};
use std::fmt;

/// The subset of a Razorpay subscription response we consume.
#[derive(Debug, Clone, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub status: String,
    pub short_url: String,
}

#[derive(Serialize)]
struct CreateSubscriptionRequest<'a> {
    plan_id: &'a str,
    total_count: u32,
    customer_notify: u8,
    notes: Notes<'a>,
}

#[derive(Serialize)]
struct Notes<'a> {
    email: &'a str,
}

/// Total billing cycles requested when creating a subscription. Razorpay
/// requires a bound; 120 monthly cycles (10 years) is effectively
/// "until cancelled" for a monthly Pro plan.
const TOTAL_COUNT: u32 = 120;

pub struct RazorpayClient {
    http: reqwest::Client,
    base_url: String,
    key_id: String,
    key_secret: String,
}

impl RazorpayClient {
    pub fn new(
        base_url: String,
        key_id: String,
        key_secret: String,
    ) -> Result<Self, RazorpayError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| RazorpayError(format!("failed to build http client: {e}")))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            key_id,
            key_secret,
        })
    }

    /// `POST /v1/subscriptions` — create a subscription for `plan_id`,
    /// tagged with the caller's `email` in `notes` (also used as a webhook
    /// fallback lookup key).
    pub async fn create_subscription(
        &self,
        plan_id: &str,
        email: &str,
    ) -> Result<Subscription, RazorpayError> {
        let url = format!("{}/v1/subscriptions", self.base_url);
        let body = CreateSubscriptionRequest {
            plan_id,
            total_count: TOTAL_COUNT,
            customer_notify: 1,
            notes: Notes { email },
        };

        let response = self
            .http
            .post(&url)
            .basic_auth(&self.key_id, Some(&self.key_secret))
            .json(&body)
            .send()
            .await
            .map_err(|e| RazorpayError(format!("request failed: {e}")))?;

        if !response.status().is_success() {
            let status = response.status();
            let detail = response.text().await.unwrap_or_default();
            return Err(RazorpayError(format!(
                "razorpay returned {status}: {detail}"
            )));
        }

        response
            .json::<Subscription>()
            .await
            .map_err(|e| RazorpayError(format!("failed to parse razorpay response: {e}")))
    }
}

#[derive(Debug)]
pub struct RazorpayError(pub String);

impl fmt::Display for RazorpayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for RazorpayError {}
