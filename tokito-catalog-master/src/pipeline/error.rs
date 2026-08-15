//! Pipeline error surface — CONTRACTS.md §6.
//!
//! One enum spans every stage so a failure can be forwarded across a service
//! boundary without being re-encoded. Variants carry structured data (not just
//! a message) wherever a caller might branch on it: the ingestion API maps
//! [`PipelineError::ExtractionAbstained`] to a retry-later response and
//! [`PipelineError::Reconciliation`] to a quarantine record with the conflict
//! list attached.

use serde::{Deserialize, Serialize};

use super::identity::SymbolRevisionId;

/// Every way a pipeline stage can refuse to produce a symbol.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PipelineError {
    /// Required accepted regions missing, disallowed provenance, or a malformed bundle.
    /// CONTRACTS.md §1.
    #[error("evidence rejected: {reason}")]
    EvidenceRejected { reason: String },

    /// The extractor could not reach its confidence/coverage thresholds.
    ///
    /// **Why:** abstaining is a success path for the product — a missing symbol
    /// is recoverable, a confidently wrong pinout is not. Callers must not
    /// treat this as a transport error to retry blindly.
    #[error("extraction abstained: {}", reasons.join("; "))]
    ExtractionAbstained { reasons: Vec<String> },

    /// A `SymbolSpec` field failed validation. CONTRACTS.md §2.
    #[error("spec invalid at {field}: {reason}")]
    SpecInvalid { field: String, reason: String },

    /// Independently extracted pinout and pin-table observations disagree.
    ///
    /// Conflicts stay explicit: pipeline doc §5.1 forbids silently selecting
    /// one side.
    #[error("reconciliation failed with {} conflict(s)", conflicts.len())]
    Reconciliation { conflicts: Vec<Conflict> },

    /// Deterministic layout could not be constructed from a valid spec.
    #[error("compiler failed: {reason}")]
    CompilerFailed { reason: String },

    /// The `(source_hash, extractor_version, compiler_version)` triple is
    /// already published.
    ///
    /// **Why:** this is an *idempotency hit*, not a fault. CONTRACTS.md §6 is
    /// explicit that the API layer returns the existing revision instead of
    /// surfacing an error.
    #[error("identity collision with existing revision {existing_revision}")]
    IdentityCollision { existing_revision: SymbolRevisionId },

    /// Part identity could not be normalized.
    #[error(transparent)]
    Identity(#[from] IdentityError),
}

impl PipelineError {
    /// Build a [`PipelineError::SpecInvalid`] from a `(field, reason)` pair.
    pub(crate) fn spec_invalid((field, reason): (String, String)) -> Self {
        Self::SpecInvalid { field, reason }
    }

    /// Build a [`PipelineError::EvidenceRejected`] from a `(field, reason)` pair.
    pub(crate) fn evidence_rejected((field, reason): (String, String)) -> Self {
        Self::EvidenceRejected {
            reason: format!("{field}: {reason}"),
        }
    }
}

/// One disagreement between two independent readings of the same datasheet.
///
/// Serializable because it crosses the wire in ingestion error bodies and is
/// persisted on quarantined revisions for later adjudication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conflict {
    /// What disagreed — `"pin_count"`, `"pin[12].name"`, `"package"`.
    pub field: String,
    /// Value read from the pinout figure, when that source had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinout_value: Option<String>,
    /// Value read from the pin-description table, when that source had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_value: Option<String>,
    /// Human-readable explanation for the evidence report.
    pub detail: String,
}

/// Failure to build a normalized [`super::identity::PartId`] or
/// [`SymbolRevisionId`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    /// A natural-key component was empty after normalization.
    #[error("identity field {field} must not be empty")]
    EmptyField { field: &'static str },

    /// A natural-key component exceeded [`super::MAX_FIELD_LEN`].
    #[error("identity field {field} is longer than {max} characters")]
    FieldTooLong { field: &'static str, max: usize },

    /// A revision id was built from something that is not a sha256 digest.
    #[error("revision id requires 64 lowercase hex characters, got {found:?}")]
    NotSha256Hex { found: String },
}
