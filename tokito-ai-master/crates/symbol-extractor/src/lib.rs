//! Wave B.1 — turn a DS-ViRe evidence bundle into a `tokito.symbol-spec.v1`.
//!
//! ```text
//! EvidenceBundle ──▶ crop bytes (hash-verified)
//!                 ├─▶ pass 1: pinout drawing  ─┐
//!                 └─▶ pass 2: pin table       ─┴─▶ reconcile ─▶ SymbolSpec
//! ```
//!
//! The product rule this crate lives under (pipeline doc preamble):
//!
//! > Models interpret datasheet evidence. Deterministic code constructs symbols.
//!
//! So the model's entire job is *semantics* — which pin is which, and what it
//! does. Everything that could be wrong in a way nobody notices is taken away
//! from it:
//!
//! - **Identity** (`manufacturer`, `mpn`, `package`) is copied verbatim from the
//!   bundle. A misread part number cannot rename the part.
//! - **Provenance** is stamped here, from the bundle digest and this crate's
//!   version. The model cannot claim evidence it did not read.
//! - **Geometry** does not exist at this layer at all; the compiler derives it.
//! - **Two independent readings** must agree before anything is emitted, and
//!   disagreement is reported rather than resolved — see [`reconcile`].
//!
//! ## Determinism, honestly
//!
//! The slice plan asks for a deterministic extractor "temperature 0, seed set
//! where supported". On the models that support the structured-output contract
//! this crate depends on, sampling parameters are **rejected** (HTTP 400), so
//! there is no temperature or seed to set: the model boundary is not
//! bit-deterministic and this crate does not pretend otherwise. What is
//! guaranteed instead:
//!
//! - two independent readings must agree on every semantic field, so a one-off
//!   misread fails loudly rather than publishing;
//! - the same `SymbolSpec` always compiles to byte-identical `.tokito_sym`
//!   (`tokito-catalog`'s golden gate), so an unchanged reading always lands on
//!   the same `revision_id`.
//!
//! A run whose readings differ is an error, never a coin flip between them.

pub mod anthropic;
pub mod crops;
pub mod reading;
pub mod reconcile;

use chrono::Utc;
use tokito_catalog::pipeline::evidence::{
    EvidenceBundle, Region, RegionType, VerificationMethod, VerificationOutcome,
};
use tokito_catalog::pipeline::spec::{SpecProvenance, SymbolSpec, SCHEMA_VERSION};
use tokito_catalog::PipelineError;

pub use anthropic::{
    AnthropicClient, AnthropicConfig, ApiError, DEFAULT_MAX_TOKENS, DEFAULT_MODEL,
};
pub use crops::{CropError, CropStore, FileCropStore, LoadedCrop};
pub use reading::{PartFraming, Pass, Reading};
pub use reconcile::{reconcile, PassReading, Reconciled};

/// Identifies this extractor in every `SymbolSpec` it emits, and takes part in
/// the ingestion idempotency key.
pub const EXTRACTOR_VERSION: &str =
    concat!("tokito-ai.symbol-extractor@", env!("CARGO_PKG_VERSION"));

/// Everything that can stop an extraction.
#[derive(Debug, thiserror::Error)]
pub enum ExtractError {
    /// A pipeline-domain outcome: rejected evidence, abstention, conflicts, or an
    /// invalid spec. These cross the wire to the ingestion API unchanged.
    #[error(transparent)]
    Pipeline(#[from] PipelineError),

    #[error(transparent)]
    Crop(#[from] CropError),

    #[error(transparent)]
    Api(#[from] ApiError),

    #[error("the {pass} reading was not valid JSON for the requested schema: {source}")]
    Reading {
        pass: &'static str,
        source: serde_json::Error,
    },
}

/// Optional operator-supplied facts the evidence schema cannot carry.
#[derive(Debug, Clone, Default)]
pub struct SpecOverrides {
    /// Canonical datasheet URL.
    ///
    /// **Why an operator input:** `dsvire.symbol-evidence.v2` records the
    /// datasheet's digest and id but not its URL, and a cropped figure does not
    /// contain one. Letting the model supply it would mean shipping a plausible
    /// invented link in a published symbol, so it comes from whoever ran the
    /// retrieval — or stays empty.
    pub datasheet_url: Option<String>,
    /// Footprint reference, when a footprint subsystem has already assigned one.
    pub footprint: Option<String>,
}

/// Reads evidence bundles into specs.
pub struct Extractor<C: CropStore> {
    client: AnthropicClient,
    crops: C,
}

impl<C: CropStore> Extractor<C> {
    pub fn new(client: AnthropicClient, crops: C) -> Self {
        Self { client, crops }
    }

    /// Extract one spec from one bundle.
    pub async fn extract(
        &self,
        bundle: &EvidenceBundle,
        overrides: &SpecOverrides,
    ) -> Result<SymbolSpec, ExtractError> {
        self.extract_with_trace(bundle, overrides, None).await
    }

    pub async fn extract_with_trace(
        &self,
        bundle: &EvidenceBundle,
        overrides: &SpecOverrides,
        traceparent: Option<&str>,
    ) -> Result<SymbolSpec, ExtractError> {
        // Refuse unusable evidence before spending a model call on it.
        bundle.validate_for_methods(&[VerificationMethod::EvidenceGatedVisual])?;

        let pinout_regions =
            accepted_visual_regions(bundle, &[RegionType::Pinout, RegionType::Package]);
        let table_regions = accepted_visual_regions(bundle, &[RegionType::Table]);
        // The policy gate already guarantees one accepted visual region of each required
        // class, so both lists are non-empty here.

        let framing = PartFraming {
            manufacturer: &bundle.datasheet.manufacturer,
            mpn: &bundle.datasheet.mpn,
            package: &bundle.datasheet.package,
        };

        let pinout_reading = self
            .read_pass(Pass::Pinout, &pinout_regions, &framing, traceparent)
            .await?;
        let table_reading = self
            .read_pass(Pass::Table, &table_regions, &framing, traceparent)
            .await?;

        let pinout_ids = region_ids(&pinout_regions);
        let table_ids = region_ids(&table_regions);
        let reconciled = reconcile(
            &PassReading {
                pass: Pass::Pinout,
                reading: &pinout_reading,
                region_ids: &pinout_ids,
            },
            &PassReading {
                pass: Pass::Table,
                reading: &table_reading,
                region_ids: &table_ids,
            },
        )?;

        let mut properties = reconciled.properties;
        if let Some(url) = overrides.datasheet_url.as_deref() {
            properties.datasheet = url.trim().to_string();
        }
        if let Some(footprint) = overrides.footprint.as_deref() {
            properties.footprint = footprint.trim().to_string();
        }

        let spec = SymbolSpec {
            schema_version: SCHEMA_VERSION.to_string(),
            // Identity is the bundle's, verbatim — never the model's reading.
            manufacturer: bundle.datasheet.manufacturer.clone(),
            mpn: bundle.datasheet.mpn.clone(),
            package: bundle.datasheet.package.clone(),
            reference_prefix: reconciled.reference_prefix,
            pins: reconciled.pins,
            properties,
            provenance: SpecProvenance {
                evidence_datasheet_id: bundle.datasheet.id.clone(),
                evidence_content_sha256: bundle.datasheet.content_sha256.clone(),
                extractor_version: EXTRACTOR_VERSION.to_string(),
                model: self.client.model().to_string(),
                extracted_at: Utc::now(),
            },
        };

        // Both gates, not one: `validate` enforces the schema rules and the
        // confidence floor, `validate_against` proves every citation resolves in
        // the bundle this spec claims to come from.
        spec.validate()?;
        spec.validate_against(bundle)?;

        Ok(spec)
    }

    async fn read_pass(
        &self,
        pass: Pass,
        regions: &[&Region],
        framing: &PartFraming<'_>,
        traceparent: Option<&str>,
    ) -> Result<Reading, ExtractError> {
        let mut loaded = Vec::with_capacity(regions.len());
        for region in regions {
            loaded.push(self.crops.load(region)?);
        }

        let ids = region_ids(regions);
        let instruction = reading::pass_instruction(pass, framing, &ids);
        let schema = reading::reading_schema();
        let json = self
            .client
            .read_structured(
                reading::SYSTEM_PROMPT,
                &loaded,
                &instruction,
                &schema,
                traceparent,
            )
            .await?;

        serde_json::from_str::<Reading>(&json).map_err(|source| ExtractError::Reading {
            pass: pass.label(),
            source,
        })
    }
}

/// Accepted EGVV regions of the given classes, in bundle order.
///
/// Unverified regions are carried in a bundle for provenance but must not feed a
/// reading (CONTRACTS.md §1) — an unchecked crop is exactly the input that
/// produces a confident wrong pinout.
fn accepted_visual_regions<'a>(
    bundle: &'a EvidenceBundle,
    kinds: &[RegionType],
) -> Vec<&'a Region> {
    bundle
        .regions
        .iter()
        .filter(|region| {
            region.verification.outcome == VerificationOutcome::Accepted
                && region.verification.method == VerificationMethod::EvidenceGatedVisual
                && kinds.contains(&region.kind)
        })
        .collect()
}

fn region_ids(regions: &[&Region]) -> Vec<String> {
    regions.iter().map(|r| r.region_id.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokito_catalog::pipeline::evidence::{
        DatasheetIdent, IdentityVerification, IdentityVerificationMethod, RegionVerification,
        RetrievalMeta, ScoreSemantics,
    };

    fn region(id: &str, kind: RegionType, accepted: bool) -> Region {
        Region {
            region_id: id.into(),
            kind,
            page: 3,
            bbox_norm: [0.1, 0.1, 0.9, 0.6],
            crop_uri: format!("dsvire://fixture/part/{id}.webp"),
            content_hash: format!("sha256:{}", "a".repeat(64)),
            verification: RegionVerification {
                method: VerificationMethod::EvidenceGatedVisual,
                policy_version: "fixture.egvv@1.0.0".into(),
                outcome: if accepted {
                    VerificationOutcome::Accepted
                } else {
                    VerificationOutcome::Abstained
                },
                score: 0.95,
                score_semantics: ScoreSemantics::CalibratedProbability,
            },
            caption: None,
        }
    }

    fn bundle(regions: Vec<Region>) -> EvidenceBundle {
        EvidenceBundle {
            schema_version: tokito_catalog::pipeline::evidence::SCHEMA_VERSION.to_string(),
            datasheet: DatasheetIdent {
                id: "ti-slvs632l".into(),
                content_sha256: "b".repeat(64),
                manufacturer: "Texas Instruments".into(),
                mpn: "TPS5430DDAR".into(),
                package: "SO-PowerPAD-8".into(),
            },
            identity_verification: IdentityVerification {
                method: IdentityVerificationMethod::ExactTextOrderablePart,
                policy_version: "fixture.identity-text@1.0.0".into(),
                outcome: VerificationOutcome::Accepted,
                manufacturer_observed: true,
                exact_mpn_observed: true,
                package_associated: true,
                evidence_region_ids: vec!["r_package_01".into()],
            },
            regions,
            retrieval: RetrievalMeta {
                index_version: "fixture@1".into(),
                model_ids: vec!["fixture".into()],
                query_ids: vec!["q_pinout".into()],
            },
        }
    }

    #[test]
    fn unaccepted_regions_are_never_read() {
        let b = bundle(vec![
            region("r_pinout_01", RegionType::Pinout, true),
            region("r_pinout_02", RegionType::Pinout, false),
            region("r_pin_table_01", RegionType::Table, true),
            region("r_package_01", RegionType::Package, true),
        ]);
        let picked = accepted_visual_regions(&b, &[RegionType::Pinout]);
        assert_eq!(region_ids(&picked), vec!["r_pinout_01".to_string()]);
    }

    #[test]
    fn package_drawings_count_as_pinout_evidence() {
        let b = bundle(vec![
            region("r_pinout_01", RegionType::Pinout, true),
            region("r_package_01", RegionType::Package, true),
            region("r_timing_01", RegionType::Timing, true),
        ]);
        let picked = accepted_visual_regions(&b, &[RegionType::Pinout, RegionType::Package]);
        assert_eq!(
            region_ids(&picked),
            vec!["r_pinout_01".to_string(), "r_package_01".to_string()]
        );
    }

    #[test]
    fn heuristic_regions_are_not_selected_for_model_context() {
        let mut b = bundle(vec![
            region("r_pinout_01", RegionType::Pinout, true),
            region("r_pin_table_01", RegionType::Table, true),
            region("r_package_01", RegionType::Package, true),
        ]);
        for region in &mut b.regions {
            region.verification.method = VerificationMethod::TextLayoutHeuristic;
            region.verification.score_semantics = ScoreSemantics::HeuristicEvidenceStrength;
        }
        assert!(accepted_visual_regions(&b, &[RegionType::Pinout]).is_empty());
        assert!(b
            .validate_for_methods(&[VerificationMethod::EvidenceGatedVisual])
            .is_err());
    }

    #[test]
    fn extractor_version_is_wire_shaped() {
        assert!(EXTRACTOR_VERSION.starts_with("tokito-ai.symbol-extractor@"));
    }
}
