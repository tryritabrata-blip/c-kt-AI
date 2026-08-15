//! OTP email delivery.
//!
//! Two implementations selected at startup: [`MailgunMailer`] posts to the
//! Mailgun HTTP API when `TOKITO_AI_MAILGUN_API_KEY` and
//! `TOKITO_AI_MAILGUN_DOMAIN` are set; otherwise [`LogMailer`] logs the code
//! for local development. A send failure from a real mailer surfaces as 502
//! so a user is never told "check your inbox" when nothing was sent — the
//! log mailer never fails.

use std::fmt;

/// Async email sender. Object-safe so the app can hold `Arc<dyn Mailer>`.
pub trait Mailer: Send + Sync {
    /// Deliver the plain-text OTP `code` to `to`.
    fn send_otp<'a>(
        &'a self,
        to: &'a str,
        code: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), MailerError>> + Send + 'a>>;
}

/// Delivery failure — always mapped to 502 by the request handler.
#[derive(Debug)]
pub struct MailerError(pub String);

impl fmt::Display for MailerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for MailerError {}

/// Dev mailer: logs the recipient + code, never fails.
pub struct LogMailer;

impl Mailer for LogMailer {
    fn send_otp<'a>(
        &'a self,
        to: &'a str,
        code: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), MailerError>> + Send + 'a>>
    {
        Box::pin(async move {
            tracing::info!(%to, %code, "otp code (LogMailer — dev only)");
            Ok(())
        })
    }
}

/// Production mailer: posts to the Mailgun HTTP API
/// (`POST {base}/v3/{domain}/messages`, HTTP basic auth `api:<key>`).
pub struct MailgunMailer {
    client: reqwest::Client,
    api_key: String,
    domain: String,
    base_url: String,
    from: String,
}

impl MailgunMailer {
    pub fn new(api_key: String, domain: String, base_url: String, from: String) -> Self {
        Self {
            client: reqwest::Client::new(),
            api_key,
            domain,
            base_url: base_url.trim_end_matches('/').to_string(),
            from,
        }
    }
}

impl Mailer for MailgunMailer {
    fn send_otp<'a>(
        &'a self,
        to: &'a str,
        code: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), MailerError>> + Send + 'a>>
    {
        Box::pin(async move {
            let text = format!(
                "Your Tokito sign-in code is {code}. It expires in 10 minutes.\n\nIf you didn't request this, you can ignore this email."
            );
            let form = [
                ("from", self.from.as_str()),
                ("to", to),
                ("subject", "Your Tokito sign-in code"),
                ("text", text.as_str()),
            ];
            let url = format!("{}/v3/{}/messages", self.base_url, self.domain);
            let resp = self
                .client
                .post(url)
                .basic_auth("api", Some(&self.api_key))
                .form(&form)
                .send()
                .await
                .map_err(|e| MailerError(format!("mailgun request failed: {e}")))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let detail = resp.text().await.unwrap_or_default();
                return Err(MailerError(format!("mailgun returned {status}: {detail}")));
            }
            Ok(())
        })
    }
}

/// Default `from` address when `TOKITO_AI_EMAIL_FROM` is unset.
pub const DEFAULT_FROM: &str = "Tokito <login@tokito.dev>";

/// Default Mailgun API base. EU-region domains use
/// `https://api.eu.mailgun.net` via `TOKITO_AI_MAILGUN_BASE_URL`.
pub const DEFAULT_MAILGUN_BASE_URL: &str = "https://api.mailgun.net";

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.trim().is_empty())
}

/// Select a mailer from the environment. `Mailgun` when both an API key and a
/// sending domain are present, otherwise the dev `LogMailer`.
pub fn mailer_from_env() -> std::sync::Arc<dyn Mailer> {
    match (
        env_nonempty("TOKITO_AI_MAILGUN_API_KEY"),
        env_nonempty("TOKITO_AI_MAILGUN_DOMAIN"),
    ) {
        (Some(api_key), Some(domain)) => {
            let base_url = env_nonempty("TOKITO_AI_MAILGUN_BASE_URL")
                .unwrap_or_else(|| DEFAULT_MAILGUN_BASE_URL.to_string());
            let from =
                env_nonempty("TOKITO_AI_EMAIL_FROM").unwrap_or_else(|| DEFAULT_FROM.to_string());
            tracing::info!(%from, %domain, "auth mailer: Mailgun");
            std::sync::Arc::new(MailgunMailer::new(api_key, domain, base_url, from))
        }
        _ => {
            tracing::info!(
                "auth mailer: LogMailer (dev — set TOKITO_AI_MAILGUN_API_KEY + TOKITO_AI_MAILGUN_DOMAIN for email)"
            );
            std::sync::Arc::new(LogMailer)
        }
    }
}
