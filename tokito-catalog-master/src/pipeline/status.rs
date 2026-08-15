//! Publication lifecycle and the provenance record — CONTRACTS.md §4, §5.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::identity::{LibraryId, PartId, SymbolRevisionId};

/// Where a generated revision sits in the publication lifecycle.
///
/// Pipeline doc §8.3:
///
/// ```text
/// draft -> validating -> verified -> published -> superseded
///                     \-> quarantined
/// ```
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PublicationStatus {
    /// Extraction complete but not trusted.
    Draft,
    /// Deterministic and integration checks are running.
    Validating,
    /// Checks passed; eligible for policy or human approval.
    Verified,
    /// Visible through normal catalog resolution.
    Published,
    /// Retained for reproducibility but no longer the default revision.
    Superseded,
    /// Conflicting, malformed, unsafe, or revoked.
    Quarantined,
}

impl PublicationStatus {
    /// Whether normal catalog resolution should serve this revision.
    ///
    /// **Why only `Published`:** `Superseded` revisions stay resolvable *by
    /// explicit revision id* so already-saved schematics keep rendering
    /// (pipeline doc §8.3), but they must never win a fresh lookup.
    pub fn is_resolvable_by_default(self) -> bool {
        matches!(self, Self::Published)
    }

    /// Whether the revision is retained for reproducibility rather than use.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Superseded | Self::Quarantined)
    }
}

/// The record persisted alongside every published generated revision, returned
/// by the `get_symbol_provenance` MCP tool. CONTRACTS.md §5.
///
/// This is what makes product completion gate 10 auditable: from a placed part,
/// a user can reach the exact datasheet regions that justified every pin.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub revision_id: SymbolRevisionId,
    pub part_id: PartId,
    pub library_id: LibraryId,
    pub evidence: EvidenceRef,
    pub pipeline: PipelineVersions,
    pub status: PublicationStatus,
    pub published_at: DateTime<Utc>,
    /// `sha256:<hex>` of the canonical serialized symbol body.
    ///
    /// **Why timestamps are excluded from the hash:** CONTRACTS.md §5 requires
    /// two runs on the same evidence to produce the same `content_hash`. The
    /// compiler therefore emits no time-varying property — see
    /// [`crate::compiler`].
    pub content_hash: String,
}

/// The evidence a revision was built from.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceRef {
    pub datasheet_id: String,
    /// Bare sha256 hex of the source PDF.
    pub content_sha256: String,
    /// Every region cited by any pin in the compiled symbol.
    pub region_ids: Vec<String>,
}

/// Exact versions of every stage that produced a revision.
///
/// **Why all of them:** the determinism gate is "same spec, same layout policy
/// and same compiler ⇒ same bytes". Reproducing a revision later requires
/// knowing each version that fed it, so they are stored rather than inferred.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PipelineVersions {
    pub extractor_version: String,
    pub compiler_version: String,
    pub layout_policy_version: String,
    pub extractor_model: String,
    pub dsvire_index_version: String,
    pub dsvire_model_ids: Vec<String>,
}
