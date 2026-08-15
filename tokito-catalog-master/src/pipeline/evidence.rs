//! `dsvire.symbol-evidence.v2` — CONTRACTS.md §1.
//!
//! Emitted by DS-ViRe retrieval, consumed by the `tokito-ai` symbol extractor.
//! The bundle is deliberately *typed evidence*, never a raw PDF dump: pipeline
//! doc §4 requires the generator to receive bounded, accepted regions so a model
//! cannot be handed unbounded untrusted text.

use serde::{Deserialize, Deserializer, Serialize};

use super::error::PipelineError;
use super::{check_field, is_sha256_hex, is_sha256_prefixed};

pub const SCHEMA_VERSION: &str = "dsvire.symbol-evidence.v2";

/// Upper bound on regions in one bundle.
///
/// **Why:** a bundle is assembled from model output; without a ceiling a
/// pathological retrieval run could hand the extractor thousands of crops and
/// blow its context budget.
pub const MAX_REGIONS: usize = 64;

/// Upper bound on `retrieval.model_ids` / `retrieval.query_ids`.
pub const MAX_RETRIEVAL_IDS: usize = 32;

fn de_schema_version<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    super::expect_schema_version(d, SCHEMA_VERSION)
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EvidenceBundle {
    #[serde(deserialize_with = "de_schema_version")]
    pub schema_version: String,
    pub datasheet: DatasheetIdent,
    pub identity_verification: IdentityVerification,
    pub regions: Vec<Region>,
    pub retrieval: RetrievalMeta,
}

impl EvidenceBundle {
    /// Enforce the semantic rules in CONTRACTS.md §1.
    ///
    /// Deserialization only proves the shape is right. This proves the bundle is
    /// publishable evidence: pipeline doc §4 is explicit that "a single
    /// attractive pinout image is not enough to publish a product symbol".
    ///
    /// **Note on digests:** `content_sha256` / `content_hash` must be full
    /// 64-character lowercase digests. The examples in CONTRACTS.md elide them
    /// (`"b2f1...c3"`), so those documents parse but do not validate — that is
    /// intended, they are illustrations rather than fixtures.
    pub fn validate(&self) -> Result<(), PipelineError> {
        check_field("datasheet.id", &self.datasheet.id)
            .map_err(PipelineError::evidence_rejected)?;
        check_field("datasheet.manufacturer", &self.datasheet.manufacturer)
            .map_err(PipelineError::evidence_rejected)?;
        check_field("datasheet.mpn", &self.datasheet.mpn)
            .map_err(PipelineError::evidence_rejected)?;
        check_field("datasheet.package", &self.datasheet.package)
            .map_err(PipelineError::evidence_rejected)?;

        if !is_sha256_hex(&self.datasheet.content_sha256) {
            return Err(reject(
                "datasheet.content_sha256 must be 64 lowercase hex characters",
            ));
        }

        if self.regions.is_empty() {
            return Err(reject("regions must not be empty"));
        }
        if self.regions.len() > MAX_REGIONS {
            return Err(reject(&format!(
                "regions has {} entries, limit is {MAX_REGIONS}",
                self.regions.len()
            )));
        }

        let mut seen_ids = std::collections::BTreeSet::new();
        for region in &self.regions {
            region.validate()?;
            if !seen_ids.insert(region.region_id.as_str()) {
                return Err(reject(&format!(
                    "duplicate region_id {:?}",
                    region.region_id
                )));
            }
        }

        // CONTRACTS.md §1: at least one accepted pinout and table. The named
        // method and score semantics remain available to publication policy.
        self.identity_verification.validate(&seen_ids)?;

        if !self.has_accepted(RegionType::Pinout) {
            return Err(reject("no accepted region of type 'pinout'"));
        }
        if !self.has_accepted(RegionType::Table) {
            return Err(reject("no accepted region of type 'table'"));
        }
        if !self.has_accepted(RegionType::Package) {
            return Err(reject("no accepted region of type 'package'"));
        }

        if self.retrieval.model_ids.is_empty() {
            return Err(reject(
                "retrieval.model_ids is required for reproducibility",
            ));
        }
        if self.retrieval.model_ids.len() > MAX_RETRIEVAL_IDS
            || self.retrieval.query_ids.len() > MAX_RETRIEVAL_IDS
        {
            return Err(reject(&format!(
                "retrieval id lists exceed the limit of {MAX_RETRIEVAL_IDS}"
            )));
        }
        check_field("retrieval.index_version", &self.retrieval.index_version)
            .map_err(PipelineError::evidence_rejected)?;

        Ok(())
    }

    fn has_accepted(&self, kind: RegionType) -> bool {
        self.regions
            .iter()
            .any(|r| r.kind == kind && r.verification.outcome == VerificationOutcome::Accepted)
    }

    /// Validate required evidence against an explicit publication policy.
    pub fn validate_for_methods(
        &self,
        accepted_methods: &[VerificationMethod],
    ) -> Result<(), PipelineError> {
        self.validate()?;
        for kind in [RegionType::Pinout, RegionType::Table, RegionType::Package] {
            if !self.regions.iter().any(|region| {
                region.kind == kind
                    && region.verification.outcome == VerificationOutcome::Accepted
                    && accepted_methods.contains(&region.verification.method)
            }) {
                return Err(reject(&format!(
                    "no accepted {kind:?} region produced by an allowed verification method"
                )));
            }
        }
        Ok(())
    }

    /// Look up a region by its id — used to check `SymbolSpec` pin citations.
    pub fn region(&self, region_id: &str) -> Option<&Region> {
        self.regions.iter().find(|r| r.region_id == region_id)
    }
}

fn reject(reason: &str) -> PipelineError {
    PipelineError::EvidenceRejected {
        reason: reason.to_string(),
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DatasheetIdent {
    pub id: String,
    /// Bare sha256 hex of the source PDF (no `sha256:` prefix here).
    pub content_sha256: String,
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
}

/// Provenance for the bundle-level exact identity gate.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IdentityVerification {
    pub method: IdentityVerificationMethod,
    pub policy_version: String,
    pub outcome: VerificationOutcome,
    pub manufacturer_observed: bool,
    pub exact_mpn_observed: bool,
    pub package_associated: bool,
    pub evidence_region_ids: Vec<String>,
}

impl IdentityVerification {
    fn validate(&self, region_ids: &std::collections::BTreeSet<&str>) -> Result<(), PipelineError> {
        check_field("identity_verification.policy_version", &self.policy_version)
            .map_err(PipelineError::evidence_rejected)?;
        if self.outcome != VerificationOutcome::Accepted
            || !self.manufacturer_observed
            || !self.exact_mpn_observed
            || !self.package_associated
        {
            return Err(reject("exact datasheet identity was not accepted"));
        }
        if self.evidence_region_ids.is_empty() {
            return Err(reject(
                "identity_verification.evidence_region_ids must not be empty",
            ));
        }
        for id in &self.evidence_region_ids {
            if !region_ids.contains(id.as_str()) {
                return Err(reject(&format!(
                    "identity verification cites unknown region {id:?}"
                )));
            }
        }
        Ok(())
    }
}

/// One retrieved, bounded figure or table crop.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub region_id: String,
    /// `type` on the wire; `kind` in Rust because `type` is a keyword.
    #[serde(rename = "type")]
    pub kind: RegionType,
    pub page: u32,
    /// `[x0, y0, x1, y1]` normalized to `[0, 1]`, origin top-left.
    pub bbox_norm: [f64; 4],
    /// Opaque to the extractor; passed straight through to provenance.
    pub crop_uri: String,
    /// `sha256:<hex>` of the crop bytes — the per-region provenance anchor.
    pub content_hash: String,
    pub verification: RegionVerification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

impl Region {
    fn validate(&self) -> Result<(), PipelineError> {
        check_field("region_id", &self.region_id).map_err(PipelineError::evidence_rejected)?;
        check_field("crop_uri", &self.crop_uri).map_err(PipelineError::evidence_rejected)?;

        if !is_sha256_prefixed(&self.content_hash) {
            return Err(reject(&format!(
                "region {:?} content_hash must be 'sha256:<64 hex>'",
                self.region_id
            )));
        }

        let [x0, y0, x1, y1] = self.bbox_norm;
        let in_unit = |v: f64| v.is_finite() && (0.0..=1.0).contains(&v);
        if !(in_unit(x0) && in_unit(y0) && in_unit(x1) && in_unit(y1)) {
            return Err(reject(&format!(
                "region {:?} bbox_norm must lie in [0, 1]",
                self.region_id
            )));
        }
        if !(x0 < x1 && y0 < y1) {
            return Err(reject(&format!(
                "region {:?} bbox_norm must satisfy x0 < x1 and y0 < y1",
                self.region_id
            )));
        }

        self.verification.validate(&self.region_id)?;

        if let Some(caption) = &self.caption {
            check_field("caption", caption).map_err(PipelineError::evidence_rejected)?;
        }

        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RegionVerification {
    pub method: VerificationMethod,
    pub policy_version: String,
    pub outcome: VerificationOutcome,
    pub score: f64,
    pub score_semantics: ScoreSemantics,
}

impl RegionVerification {
    fn validate(&self, region_id: &str) -> Result<(), PipelineError> {
        check_field("verification.policy_version", &self.policy_version)
            .map_err(PipelineError::evidence_rejected)?;
        if !self.score.is_finite() || !(0.0..=1.0).contains(&self.score) {
            return Err(reject(&format!(
                "region {region_id:?} verification.score must lie in [0, 1]"
            )));
        }
        let semantics_match = matches!(
            (self.method, self.score_semantics),
            (
                VerificationMethod::TextLayoutHeuristic,
                ScoreSemantics::HeuristicEvidenceStrength
            ) | (
                VerificationMethod::EvidenceGatedVisual,
                ScoreSemantics::CalibratedProbability
            )
        );
        if !semantics_match {
            return Err(reject(&format!(
                "region {region_id:?} verification method and score semantics disagree"
            )));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum IdentityVerificationMethod {
    ExactTextOrderablePart,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum VerificationMethod {
    TextLayoutHeuristic,
    EvidenceGatedVisual,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum VerificationOutcome {
    Accepted,
    Rejected,
    Abstained,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ScoreSemantics {
    HeuristicEvidenceStrength,
    CalibratedProbability,
}

/// Region classes DS-ViRe can retrieve. CONTRACTS.md §1.
///
/// Deliberately closed: an unknown region type is rejected at parse time rather
/// than being treated as `Other`, so a producer that starts emitting a new class
/// is forced through a schema bump.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum RegionType {
    Pinout,
    Package,
    Timing,
    Curve,
    Block,
    AppCircuit,
    Table,
    Other,
}

/// Retrieval reproducibility metadata, persisted into symbol provenance.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RetrievalMeta {
    pub index_version: String,
    pub model_ids: Vec<String>,
    pub query_ids: Vec<String>,
}
