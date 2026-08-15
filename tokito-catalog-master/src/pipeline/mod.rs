//! Frozen wire types for the datasheet-to-symbol pipeline.
//!
//! This module is the single Rust home for the schemas defined in
//! [`CONTRACTS.md`][contracts]. Every stage — DS-ViRe (evidence), the
//! `tokito-ai` extractor (`SymbolSpec`), the [`crate::compiler`], the
//! ingestion service, and the `tokito-mcp` read surface — depends on these
//! definitions rather than re-declaring its own.
//!
//! [contracts]: https://github.com/TokitoAI/tokito-dsvire/blob/main/docs/CONTRACTS.md
//!
//! ## Strictness rules (CONTRACTS.md §Preamble, §7)
//!
//! - Every type is `#[serde(deny_unknown_fields)]`. A producer that adds a
//!   field without bumping `schema_version` fails to parse rather than having
//!   the field silently dropped.
//! - `schema_version` is validated **at deserialization time** against the
//!   module's `SCHEMA_VERSION` constant, so an unknown version can never reach
//!   business logic. See [`expect_schema_version`].
//! - Timestamps are `chrono::DateTime<Utc>` (RFC 3339 on the wire).
//! - Strings and collections are bounded — see each module's `MAX_*` constants.
//!   Bounds are enforced by `validate()`, not by serde, so a caller can inspect
//!   an oversized payload before rejecting it.
//!
//! ## Validation is explicit
//!
//! Deserializing proves a payload is *well-formed*. It does not prove the
//! payload is *usable*: that requires [`evidence::EvidenceBundle::validate`]
//! and [`spec::SymbolSpec::validate`], which enforce the semantic rules in
//! CONTRACTS.md §1 and §2. Call them before acting on a bundle or spec.

use serde::de::{Deserializer, Error as _};
use serde::Deserialize;

pub mod error;
pub mod evidence;
pub mod identity;
pub mod spec;
pub mod status;

#[cfg(test)]
mod tests;

pub use error::{Conflict, IdentityError, PipelineError};
pub use evidence::{
    DatasheetIdent, EvidenceBundle, IdentityVerification, IdentityVerificationMethod, Region,
    RegionType, RegionVerification, RetrievalMeta, ScoreSemantics, VerificationMethod,
    VerificationOutcome,
};
pub use identity::{LibraryId, PartId, SymbolRevisionId};
pub use spec::{SpecPin, SpecProperties, SpecProvenance, SymbolSpec};
pub use status::{EvidenceRef, PipelineVersions, Provenance, PublicationStatus};

/// `dsvire.symbol-evidence.v2` — see [`evidence`].
pub const EVIDENCE_SCHEMA_VERSION: &str = evidence::SCHEMA_VERSION;
/// `tokito.symbol-spec.v1` — see [`spec`].
pub const SYMBOL_SPEC_SCHEMA_VERSION: &str = spec::SCHEMA_VERSION;

/// Longest accepted value for a single free-text field across the pipeline.
///
/// **Why:** every string on this wire originates from a model reading an
/// untrusted PDF. A shared ceiling keeps one hostile field from ballooning a
/// payload, and keeps the bound visible in one place instead of per-struct.
pub const MAX_FIELD_LEN: usize = 512;

/// Deserialize a `schema_version` field, rejecting anything but `expected`.
///
/// **Why:** CONTRACTS.md §7 requires consumers to pin exact versions and reject
/// unknown ones. Doing the check inside `Deserialize` (rather than in
/// `validate()`) means no code path can observe a mismatched version at all.
///
/// **How to apply:** in each schema module, add a thin wrapper and point serde
/// at it:
///
/// ```ignore
/// fn de_schema_version<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
///     crate::pipeline::expect_schema_version(d, SCHEMA_VERSION)
/// }
/// ```
pub(crate) fn expect_schema_version<'de, D>(
    deserializer: D,
    expected: &str,
) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let found = String::deserialize(deserializer)?;
    if found == expected {
        Ok(found)
    } else {
        Err(D::Error::custom(format!(
            "unsupported schema_version {found:?}, expected {expected:?}"
        )))
    }
}

/// Reject a string that is empty (after trimming) or over [`MAX_FIELD_LEN`].
///
/// Returns the field-specific reason so callers can build a
/// [`PipelineError::SpecInvalid`] / [`PipelineError::EvidenceRejected`].
pub(crate) fn check_field(field: &str, value: &str) -> Result<(), (String, String)> {
    if value.trim().is_empty() {
        return Err((field.to_string(), "must not be empty".to_string()));
    }
    if value.chars().count() > MAX_FIELD_LEN {
        return Err((
            field.to_string(),
            format!("longer than {MAX_FIELD_LEN} characters"),
        ));
    }
    Ok(())
}

/// True when `hash` is a lowercase `sha256:<64 hex>` digest.
pub(crate) fn is_sha256_prefixed(hash: &str) -> bool {
    match hash.strip_prefix("sha256:") {
        Some(hex) => is_sha256_hex(hex),
        None => false,
    }
}

/// True when `hex` is exactly 64 lowercase hex digits.
pub(crate) fn is_sha256_hex(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
