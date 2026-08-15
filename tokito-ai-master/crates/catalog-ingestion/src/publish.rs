//! Spec + evidence → a publishable, content-addressed revision.
//!
//! This is the deterministic half of ingestion: no HTTP, no database, no clock
//! except the one passed in. Everything that decides *what gets published* lives
//! here so it can be tested without a server.
//!
//! Order matters and is not an accident:
//!
//! 1. **Evidence first.** A spec is only meaningful relative to the bundle it
//!    claims; validating the spec against unvalidated evidence would let a
//!    malformed bundle define its own success criteria.
//! 2. **Identity must match the bundle.** The spec's `manufacturer`/`mpn`/
//!    `package` are compared to the datasheet's, not trusted. An extractor that
//!    drifted here would publish a correct symbol under the wrong part number —
//!    the single most expensive failure in the catalog.
//! 3. **Compile, then hash.** The revision id is the digest of the compiled
//!    bytes, so it cannot be minted before the bytes exist, and it cannot
//!    disagree with them.

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use tokito_catalog::pipeline::evidence::VerificationMethod;
use tokito_catalog::pipeline::status::{EvidenceRef, PipelineVersions};
use tokito_catalog::symbol_format::symbol_to_library_text;
use tokito_catalog::{
    compile, CompileError, EvidenceBundle, LibraryId, PartId, PipelineError, Provenance,
    PublicationStatus, SymbolRevisionId, SymbolSpec, COMPILER_VERSION, LAYOUT_POLICY_VERSION,
};

use crate::store::NewRevision;

/// Why a publish attempt cannot produce a revision.
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    /// A pipeline-domain rejection: bad evidence, invalid spec, abstention, or
    /// conflicts. Forwarded unchanged so the caller can keep the distinction.
    #[error(transparent)]
    Pipeline(#[from] PipelineError),

    /// The device has multiple functional units.
    ///
    /// Pipeline doc §6.3 requires such a revision to be marked *unavailable for
    /// placement* rather than flattened — and flattening is all the current
    /// `Symbol` type could express, which would drop pins. Since a revision id is
    /// derived from compiled bytes, there are no bytes to publish either, so the
    /// attempt is refused and audited instead of stored in a broken state.
    #[error(
        "{mpn} declares {units} functional units; multi-unit symbols are not \
         placeable yet, so no revision was published"
    )]
    MultiUnit { mpn: String, units: u8 },

    #[error("could not serialize {what}: {source}")]
    Serialize {
        what: &'static str,
        source: serde_json::Error,
    },
}

/// A revision ready to be written, plus the record the catalog will serve.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub revision: NewRevision,
    pub provenance: Provenance,
    pub part_id: PartId,
    pub library_id: LibraryId,
    pub revision_id: SymbolRevisionId,
    pub content_hash: String,
    pub symbol_text: String,
    pub pin_count: usize,
}

/// Validate, compile, and address one revision.
pub fn prepare(
    spec: &SymbolSpec,
    evidence: &EvidenceBundle,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<Prepared, PublishError> {
    // Automated publication is stricter than structural bundle validation:
    // the accepted evidence must come from calibrated EGVV, never the baseline
    // text/layout heuristic. Changing this allow-list is a publication-policy
    // change and must be reviewed as such.
    evidence.validate_for_methods(&[VerificationMethod::EvidenceGatedVisual])?;
    spec.validate()?;
    spec.validate_against(evidence)?;
    check_identity_matches_evidence(spec, evidence)?;

    let part_id = PartId::new(&spec.manufacturer, &spec.mpn, &spec.package)
        .map_err(PipelineError::Identity)?;
    let library_id = part_id.generated_library_id();

    let symbol = compile(spec).map_err(|error| match error {
        CompileError::MultiUnitUnsupported { units } => PublishError::MultiUnit {
            mpn: spec.mpn.clone(),
            units,
        },
        other => PublishError::Pipeline(PipelineError::from(other)),
    })?;

    let symbol_text = symbol_to_library_text(&symbol);
    let digest = hex::encode(Sha256::digest(symbol_text.as_bytes()));
    let content_hash = format!("sha256:{digest}");
    let revision_id =
        SymbolRevisionId::from_sha256_hex(&digest).map_err(PipelineError::Identity)?;

    let provenance = Provenance {
        revision_id: revision_id.clone(),
        part_id: part_id.clone(),
        library_id: library_id.clone(),
        evidence: EvidenceRef {
            datasheet_id: evidence.datasheet.id.clone(),
            content_sha256: evidence.datasheet.content_sha256.clone(),
            region_ids: cited_regions(spec),
        },
        pipeline: PipelineVersions {
            // The extractor names itself in the spec; ingestion does not get to
            // relabel who produced the reading.
            extractor_version: spec.provenance.extractor_version.clone(),
            compiler_version: COMPILER_VERSION.to_string(),
            layout_policy_version: LAYOUT_POLICY_VERSION.to_string(),
            extractor_model: spec.provenance.model.clone(),
            dsvire_index_version: evidence.retrieval.index_version.clone(),
            dsvire_model_ids: evidence.retrieval.model_ids.clone(),
        },
        // The hackathon slice runs draft → validating → verified → published in
        // one request: every check above is the verification, and there is no
        // human moderation step yet (CONTRACTS.md §4).
        status: PublicationStatus::Published,
        published_at: now,
        content_hash: content_hash.clone(),
    };

    let revision = NewRevision {
        revision_id: revision_id.as_str().to_string(),
        manufacturer_norm: part_id.manufacturer_norm.clone(),
        mpn: part_id.mpn.clone(),
        package: part_id.package.clone(),
        lib: library_id.lib.clone(),
        name: library_id.name.clone(),
        reference_prefix: spec.reference_prefix.clone(),
        description: spec.properties.description.clone(),
        keywords: spec.properties.keywords.clone(),
        datasheet: spec.properties.datasheet.clone(),
        footprint: spec.properties.footprint.clone(),
        pin_count: spec.pins.len() as i64,
        symbol_text: symbol_text.clone(),
        content_hash: content_hash.clone(),
        status: status_str(PublicationStatus::Published).to_string(),
        spec_json: serialize(spec, "spec")?,
        evidence_json: serialize(evidence, "evidence bundle")?,
        provenance_json: serialize(&provenance, "provenance")?,
        idempotency_key: idempotency_key(
            &evidence.datasheet.content_sha256,
            &spec.provenance.extractor_version,
            COMPILER_VERSION,
        ),
        source_hash: evidence.datasheet.content_sha256.clone(),
        extractor_version: spec.provenance.extractor_version.clone(),
        compiler_version: COMPILER_VERSION.to_string(),
        layout_policy_version: LAYOUT_POLICY_VERSION.to_string(),
        published_at: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        ingested_by: actor.to_string(),
    };

    Ok(Prepared {
        revision,
        provenance,
        part_id,
        library_id,
        revision_id,
        content_hash,
        pin_count: spec.pins.len(),
        symbol_text,
    })
}

/// CONTRACTS.md §6 idempotency: the `(source_hash, extractor_version,
/// compiler_version)` triple.
///
/// Hashed rather than concatenated so the key is fixed-width and free of
/// delimiter ambiguity; `v1|` keeps room to change the recipe later without
/// colliding with keys already stored.
pub fn idempotency_key(
    source_hash: &str,
    extractor_version: &str,
    compiler_version: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"v1|");
    hasher.update(source_hash.as_bytes());
    hasher.update(b"|");
    hasher.update(extractor_version.as_bytes());
    hasher.update(b"|");
    hasher.update(compiler_version.as_bytes());
    hex::encode(hasher.finalize())
}

/// The spec's identity must be the datasheet's identity, verbatim.
fn check_identity_matches_evidence(
    spec: &SymbolSpec,
    evidence: &EvidenceBundle,
) -> Result<(), PipelineError> {
    for (field, spec_value, bundle_value) in [
        (
            "manufacturer",
            &spec.manufacturer,
            &evidence.datasheet.manufacturer,
        ),
        ("mpn", &spec.mpn, &evidence.datasheet.mpn),
        ("package", &spec.package, &evidence.datasheet.package),
    ] {
        if spec_value != bundle_value {
            return Err(PipelineError::SpecInvalid {
                field: field.to_string(),
                reason: format!(
                    "{spec_value:?} does not match the evidence bundle's {bundle_value:?}"
                ),
            });
        }
    }
    Ok(())
}

/// Every region cited by any pin, deduplicated and ordered.
fn cited_regions(spec: &SymbolSpec) -> Vec<String> {
    let mut ids: Vec<String> = spec
        .pins
        .iter()
        .flat_map(|pin| pin.evidence_region_ids.iter().cloned())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

fn serialize<T: serde::Serialize>(value: &T, what: &'static str) -> Result<String, PublishError> {
    serde_json::to_string(value).map_err(|source| PublishError::Serialize { what, source })
}

/// Wire spelling of a status, matching the `CHECK` constraint in the schema.
pub fn status_str(status: PublicationStatus) -> &'static str {
    match status {
        PublicationStatus::Draft => "draft",
        PublicationStatus::Validating => "validating",
        PublicationStatus::Verified => "verified",
        PublicationStatus::Published => "published",
        PublicationStatus::Superseded => "superseded",
        PublicationStatus::Quarantined => "quarantined",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{sample_bundle, sample_spec};
    use tokito_catalog::pipeline::evidence::ScoreSemantics;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-08-08T07:15:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn prepares_a_content_addressed_revision() {
        let bundle = sample_bundle();
        let spec = sample_spec(&bundle);
        let prepared = prepare(&spec, &bundle, "engineer@example.com", now()).expect("publishable");

        assert!(prepared.revision_id.as_str().starts_with("gen_sha256_"));
        assert_eq!(
            prepared.content_hash,
            format!(
                "sha256:{}",
                &prepared.revision_id.as_str()["gen_sha256_".len()..]
            )
        );
        assert_eq!(prepared.library_id.lib, "generated:texas-instruments");
        assert_eq!(prepared.library_id.name, "TPS5430DDAR");
        assert_eq!(prepared.part_id.manufacturer_norm, "texas instruments");
        assert_eq!(prepared.pin_count, spec.pins.len());
        assert_eq!(prepared.revision.status, "published");
        assert_eq!(prepared.revision.published_at, "2026-08-08T07:15:00Z");
        assert!(prepared.symbol_text.contains("TPS5430DDAR"));
        // Provenance cites exactly the regions the pins cite.
        assert_eq!(
            prepared.provenance.evidence.region_ids,
            vec!["r_pin_table_01".to_string(), "r_pinout_01".to_string()]
        );
    }

    #[test]
    fn heuristic_evidence_cannot_enter_automated_publication() {
        let mut bundle = sample_bundle();
        for region in &mut bundle.regions {
            region.verification.method = VerificationMethod::TextLayoutHeuristic;
            region.verification.score_semantics = ScoreSemantics::HeuristicEvidenceStrength;
        }
        let spec = sample_spec(&bundle);
        match prepare(&spec, &bundle, "engineer@example.com", now()) {
            Err(PublishError::Pipeline(PipelineError::EvidenceRejected { reason })) => {
                assert!(reason.contains("allowed verification method"), "{reason}");
            }
            other => panic!("expected a verification-policy rejection, got {other:?}"),
        }
    }

    /// The determinism gate as ingestion sees it: same inputs, same address.
    #[test]
    fn the_same_spec_addresses_the_same_revision() {
        let bundle = sample_bundle();
        let spec = sample_spec(&bundle);
        let a = prepare(&spec, &bundle, "a@example.com", now()).unwrap();
        let b = prepare(
            &spec,
            &bundle,
            "b@example.com",
            now() + chrono::Duration::hours(9),
        )
        .unwrap();

        assert_eq!(
            a.revision_id, b.revision_id,
            "publish time must not move the id"
        );
        assert_eq!(a.symbol_text, b.symbol_text);
        assert_eq!(
            a.revision.idempotency_key, b.revision.idempotency_key,
            "the triple does not include the clock or the actor"
        );
    }

    #[test]
    fn a_spec_that_renames_the_part_is_rejected() {
        let bundle = sample_bundle();
        let mut spec = sample_spec(&bundle);
        spec.mpn = "TPS5430DDA".into();

        match prepare(&spec, &bundle, "a@example.com", now()) {
            Err(PublishError::Pipeline(PipelineError::SpecInvalid { field, .. })) => {
                assert_eq!(field, "mpn");
            }
            other => panic!("expected an identity rejection, got {other:?}"),
        }
    }

    #[test]
    fn a_low_confidence_pin_aborts_the_whole_publish() {
        let bundle = sample_bundle();
        let mut spec = sample_spec(&bundle);
        spec.pins[0].confidence = 0.4;

        match prepare(&spec, &bundle, "a@example.com", now()) {
            Err(PublishError::Pipeline(PipelineError::ExtractionAbstained { reasons })) => {
                assert!(reasons[0].contains("confidence"));
            }
            other => panic!("expected abstention, got {other:?}"),
        }
    }

    #[test]
    fn a_citation_outside_the_bundle_is_rejected() {
        let bundle = sample_bundle();
        let mut spec = sample_spec(&bundle);
        spec.pins[0].evidence_region_ids = vec!["r_not_in_bundle".into()];

        match prepare(&spec, &bundle, "a@example.com", now()) {
            Err(PublishError::Pipeline(PipelineError::SpecInvalid { field, .. })) => {
                assert!(field.contains("evidence_region_ids"));
            }
            other => panic!("expected a citation rejection, got {other:?}"),
        }
    }

    #[test]
    fn multi_unit_parts_are_refused_rather_than_flattened() {
        let bundle = sample_bundle();
        let mut spec = sample_spec(&bundle);
        spec.pins[1].unit = 2;

        match prepare(&spec, &bundle, "a@example.com", now()) {
            Err(PublishError::MultiUnit { units, mpn }) => {
                assert_eq!(units, 2);
                assert_eq!(mpn, "TPS5430DDAR");
            }
            other => panic!("expected a multi-unit refusal, got {other:?}"),
        }
    }

    #[test]
    fn idempotency_key_covers_the_contract_triple_only() {
        let base = idempotency_key("abc", "extractor@1", "compiler@1");
        assert_eq!(base, idempotency_key("abc", "extractor@1", "compiler@1"));
        assert_ne!(base, idempotency_key("abd", "extractor@1", "compiler@1"));
        assert_ne!(base, idempotency_key("abc", "extractor@2", "compiler@1"));
        assert_ne!(base, idempotency_key("abc", "extractor@1", "compiler@2"));
    }
}
