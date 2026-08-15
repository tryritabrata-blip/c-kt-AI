//! Usage metering and plan entitlements for the tokito-ai LLM gateway.
//!
//! Three concerns live here, kept independent of axum and the gateway so they
//! stay unit-testable:
//!
//! * [`MeteringStore`] — records per-user token usage in the same SQLite file
//!   the auth crate uses, and sums a caller's tokens for the current UTC month.
//! * [`Entitlements`] — plan × model-allowlist × monthly-budget decisions,
//!   parsed once from the environment ([`Entitlements::from_env`]) and applied
//!   as pure functions ([`Entitlements::check`]).
//! * [`sse`] — a streaming SSE scanner that extracts token usage from a chunked
//!   response body without buffering or delaying it.

mod entitlements;
mod sse;
mod store;

pub use entitlements::{Denial, Entitlements, Plan};
pub use sse::{usage_from_json_body, ApiKind, SseUsageScanner, Usage};
pub use store::{MeteringStore, RequestAdmission};
