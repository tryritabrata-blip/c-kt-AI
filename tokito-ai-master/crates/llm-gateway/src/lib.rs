//! Multi-provider LLM gateway. Clients speak OpenAI chat-completions shape to
//! `/v1/chat/completions` and `/v1/responses`; the gateway translates to the
//! configured upstream provider's wire format and translates the response
//! (including SSE streaming) back to OpenAI shape. Provider API keys stay on
//! the server.
//!
//! Providers:
//! * **OpenAI-compat** (default) — verbatim passthrough for xAI / OpenAI / Kimi
//!   and any compatible host.
//! * **Azure AI Foundry** — `api-key` auth + `api-version` query + normalized
//!   `/models/chat/completions` path; body and SSE stay OpenAI-shaped.
//! * **Anthropic** — full request/response + SSE translation to and from the
//!   Messages API, ported from the desktop app.

mod anthropic;
mod azure;
mod common;
mod config;
mod error;
mod provider;
mod proxy;

pub use config::GatewayConfig;
pub use error::GatewayError;
pub use provider::Provider;
pub use proxy::{chat_completions, responses, GatewayState};
