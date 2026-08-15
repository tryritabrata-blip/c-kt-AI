//! Conformance tests for the frozen pipeline schemas.
//!
//! Two things are proven here, per issue #1's acceptance criteria:
//!
//! 1. The example payloads printed in CONTRACTS.md §1 and §2 parse into these
//!    Rust types. The fixtures under `fixtures/` are **verbatim copies** of the
//!    documents — if an edit to CONTRACTS.md makes them diverge, that is a
//!    contract change and this test is where it should be noticed first.
//! 2. Unknown fields and mismatched `schema_version` values are rejected.
//!
//! The doc examples elide their digests (`"b2f1...c3"`), so they parse but do
//! not pass `validate()`. Semantic validation is exercised separately against
//! full-digest payloads built by [`valid_bundle`] / [`valid_spec`].

use super::*;
use crate::model::{PinElectrical, PinStyle};

const CONTRACTS_EVIDENCE: &str = include_str!("fixtures/contracts_evidence_example.json");
const CONTRACTS_SPEC: &str = include_str!("fixtures/contracts_symbol_spec_example.json");

const DIGEST_A: &str = "b2f1c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
const DIGEST_B: &str = "aa11bb22cc33dd44ee55ff6677889900aabbccddeeff00112233445566778899";

// ---------------------------------------------------------------------------
// 1. The CONTRACTS.md examples parse
// ---------------------------------------------------------------------------

#[test]
fn contracts_evidence_example_parses() {
    let bundle: EvidenceBundle =
        serde_json::from_str(CONTRACTS_EVIDENCE).expect("CONTRACTS.md §1 example must parse");

    assert_eq!(bundle.schema_version, EVIDENCE_SCHEMA_VERSION);
    assert_eq!(bundle.datasheet.mpn, "STM32H743VIT6");
    assert_eq!(bundle.datasheet.package, "LQFP100");
    assert_eq!(bundle.regions.len(), 3);

    let pinout = &bundle.regions[0];
    assert_eq!(pinout.region_id, "r_pinout_01");
    assert_eq!(pinout.kind, RegionType::Pinout);
    assert_eq!(pinout.page, 42);
    assert_eq!(pinout.bbox_norm, [0.08, 0.12, 0.92, 0.71]);
    assert_eq!(
        pinout.verification.method,
        VerificationMethod::TextLayoutHeuristic
    );
    assert_eq!(
        pinout.verification.score_semantics,
        ScoreSemantics::HeuristicEvidenceStrength
    );
    assert_eq!(
        pinout.caption.as_deref(),
        Some("Figure 7. LQFP100 pinout (top view)")
    );

    // `caption` is optional and absent on the table region.
    let table = &bundle.regions[1];
    assert_eq!(table.kind, RegionType::Table);
    assert!(table.caption.is_none());

    assert_eq!(bundle.retrieval.index_version, "dsvire-index@0.1.0");
    assert_eq!(bundle.retrieval.model_ids.len(), 2);
    assert_eq!(bundle.retrieval.query_ids, ["q_pinout", "q_pin_table"]);

    assert!(bundle.region("r_pin_table_01").is_some());
    assert!(bundle.region("nope").is_none());
}

#[test]
fn contracts_symbol_spec_example_parses() {
    let spec: SymbolSpec =
        serde_json::from_str(CONTRACTS_SPEC).expect("CONTRACTS.md §2 example must parse");

    assert_eq!(spec.schema_version, SYMBOL_SPEC_SCHEMA_VERSION);
    assert_eq!(spec.manufacturer, "STMicroelectronics");
    assert_eq!(spec.reference_prefix, "U");
    assert_eq!(spec.pins.len(), 1);

    let pin = &spec.pins[0];
    assert_eq!(pin.number, "1");
    assert_eq!(pin.name, "PE2");
    assert_eq!(pin.electrical, PinElectrical::Bidirectional);
    assert_eq!(pin.style, PinStyle::Line);
    assert_eq!(pin.group_key(), "gpio_e");
    assert_eq!(pin.unit, 1);
    assert!(!pin.hidden);
    assert_eq!(pin.evidence_region_ids, ["r_pinout_01", "r_pin_table_01"]);

    assert_eq!(spec.properties.footprint, "");
    assert_eq!(spec.properties.keywords, "mcu cortex-m7 stm32");
    assert_eq!(spec.provenance.model, "claude-sonnet-4-6");
    assert_eq!(
        spec.provenance.extracted_at.to_rfc3339(),
        "2026-08-08T07:12:00+00:00"
    );
    assert_eq!(spec.unit_count(), 1);
}

/// Both examples survive a serialize → deserialize round trip. This is what
/// keeps `skip_serializing_if` on optional fields from silently changing shape.
#[test]
fn examples_round_trip_through_serde() {
    let bundle: EvidenceBundle = serde_json::from_str(CONTRACTS_EVIDENCE).unwrap();
    let again: EvidenceBundle =
        serde_json::from_str(&serde_json::to_string(&bundle).unwrap()).unwrap();
    assert_eq!(bundle, again);

    let spec: SymbolSpec = serde_json::from_str(CONTRACTS_SPEC).unwrap();
    let again: SymbolSpec = serde_json::from_str(&serde_json::to_string(&spec).unwrap()).unwrap();
    assert_eq!(spec, again);
}

// ---------------------------------------------------------------------------
// 2. Strictness: unknown fields and version mismatches
// ---------------------------------------------------------------------------

#[test]
fn unknown_field_in_evidence_bundle_is_rejected() {
    let json = CONTRACTS_EVIDENCE.replacen(
        r#""datasheet": {"#,
        r#""surprise": 1,
        "datasheet": {"#,
        1,
    );
    let err = serde_json::from_str::<EvidenceBundle>(&json)
        .expect_err("unknown top-level field must be rejected");
    assert!(err.to_string().contains("surprise"), "got {err}");
}

#[test]
fn unknown_field_in_nested_region_is_rejected() {
    let json = CONTRACTS_EVIDENCE.replacen(
        r#""region_id": "r_pinout_01","#,
        r#""region_id": "r_pinout_01",
      "rotation": 90,"#,
        1,
    );
    let err = serde_json::from_str::<EvidenceBundle>(&json)
        .expect_err("unknown nested field must be rejected");
    assert!(err.to_string().contains("rotation"), "got {err}");
}

#[test]
fn unknown_field_in_symbol_spec_is_rejected() {
    let json = CONTRACTS_SPEC.replacen(
        r#""reference_prefix": "U","#,
        r#""reference_prefix": "U",
  "body_style": 2,"#,
        1,
    );
    let err = serde_json::from_str::<SymbolSpec>(&json)
        .expect_err("unknown top-level field must be rejected");
    assert!(err.to_string().contains("body_style"), "got {err}");
}

/// A hallucinated pin field is the failure mode this rule exists for: without
/// `deny_unknown_fields` an extractor could emit `"x": 12.7` and have the
/// coordinate silently dropped instead of the run failing loudly.
#[test]
fn unknown_field_in_spec_pin_is_rejected() {
    let json = CONTRACTS_SPEC.replacen(
        r#""number": "1","#,
        r#""number": "1",
      "x": 12.7,"#,
        1,
    );
    let err = serde_json::from_str::<SymbolSpec>(&json)
        .expect_err("model-invented geometry must be rejected");
    assert!(err.to_string().contains("unknown field `x`"), "got {err}");
}

#[test]
fn mismatched_schema_version_is_rejected_at_parse_time() {
    let json =
        CONTRACTS_EVIDENCE.replacen("dsvire.symbol-evidence.v2", "dsvire.symbol-evidence.v3", 1);
    let err = serde_json::from_str::<EvidenceBundle>(&json)
        .expect_err("future evidence version must be rejected");
    assert!(
        err.to_string().contains("unsupported schema_version"),
        "got {err}"
    );

    let json = CONTRACTS_SPEC.replacen("tokito.symbol-spec.v1", "tokito.symbol-spec.v1.1", 1);
    let err = serde_json::from_str::<SymbolSpec>(&json)
        .expect_err("future spec version must be rejected");
    assert!(
        err.to_string().contains("unsupported schema_version"),
        "got {err}"
    );
}

#[test]
fn unknown_region_type_is_rejected() {
    let json = CONTRACTS_EVIDENCE.replacen(r#""type": "pinout""#, r#""type": "schematic""#, 1);
    assert!(
        serde_json::from_str::<EvidenceBundle>(&json).is_err(),
        "region types are a closed set"
    );
}

/// `style`, `unit` and `hidden` are required, matching the `required` list in
/// tokito-dsvire's `scripts/schema/symbol_spec_v1.schema.json`.
///
/// **Why not serde defaults**, even though CONTRACTS.md §2 describes `line` and
/// `1` as defaults: that schema is the hand-authored mirror of this module and
/// the Python verifier enforces it. A `#[serde(default)]` here would accept
/// payloads the verifier rejects, so the two halves of the pipeline would
/// disagree about whether a spec is valid. `group` is the one optional pin field
/// in both.
#[test]
fn spec_pin_requires_style_unit_and_hidden() {
    let full_pin = r#"{
          "number": "1",
          "name": "IN",
          "electrical": "input",
          "style": "line",
          "unit": 1,
          "hidden": false,
          "confidence": 0.9,
          "evidence_region_ids": ["r_pinout_01"]
        }"#;
    let spec_with = |pin: &str| {
        format!(
            r#"{{
      "schema_version": "tokito.symbol-spec.v1",
      "manufacturer": "ACME",
      "mpn": "ACME-1",
      "package": "SOT-23",
      "reference_prefix": "U",
      "pins": [{pin}],
      "properties": {{ "datasheet": "", "description": "", "footprint": "", "keywords": "" }},
      "provenance": {{
        "evidence_datasheet_id": "ds-1",
        "evidence_content_sha256": "{DIGEST_A}",
        "extractor_version": "x@0.1.0",
        "model": "m",
        "extracted_at": "2026-08-08T07:12:00Z"
      }}
    }}"#
        )
    };

    // The complete pin parses, validates, and leaves `group` empty.
    let spec: SymbolSpec = serde_json::from_str(&spec_with(full_pin)).expect("full pin parses");
    spec.validate().expect("full pin validates");
    assert_eq!(spec.pins[0].style, PinStyle::Line);
    assert_eq!(spec.pins[0].unit, 1);
    assert!(!spec.pins[0].hidden);
    assert_eq!(spec.pins[0].group_key(), "");

    for missing in ["style", "unit", "hidden"] {
        let stripped: String = full_pin
            .lines()
            .filter(|line| !line.trim_start().starts_with(&format!("\"{missing}\"")))
            .collect::<Vec<_>>()
            .join("\n");
        let err = serde_json::from_str::<SymbolSpec>(&spec_with(&stripped))
            .expect_err("missing required pin field must be rejected");
        assert!(err.to_string().contains(missing), "got {err}");
    }
}

/// Region citations follow `^r_[a-z0-9_]+$` per the schema mirror.
#[test]
fn evidence_region_ids_must_be_well_formed() {
    for bad in ["pinout_01", "R_PINOUT_01", "r_", "r_pinout-01", ""] {
        let mut spec = valid_spec();
        spec.pins[0].evidence_region_ids = vec![bad.to_string()];
        let err = spec.validate().unwrap_err();
        assert!(
            err.to_string().contains("evidence_region_ids"),
            "{bad:?} should be rejected, got {err}"
        );
    }
}

// ---------------------------------------------------------------------------
// 3. Semantic validation
// ---------------------------------------------------------------------------

/// A bundle that satisfies every CONTRACTS.md §1 rule.
fn valid_bundle() -> EvidenceBundle {
    let region = |id: &str, kind: RegionType| Region {
        region_id: id.to_string(),
        kind,
        page: 3,
        bbox_norm: [0.1, 0.1, 0.9, 0.9],
        crop_uri: format!("dsvire://pack/deadbeef/{id}.webp"),
        content_hash: format!("sha256:{DIGEST_B}"),
        verification: RegionVerification {
            method: VerificationMethod::TextLayoutHeuristic,
            policy_version: "dsvire-baseline@0.2.0".to_string(),
            outcome: VerificationOutcome::Accepted,
            score: 0.95,
            score_semantics: ScoreSemantics::HeuristicEvidenceStrength,
        },
        caption: None,
    };
    EvidenceBundle {
        schema_version: EVIDENCE_SCHEMA_VERSION.to_string(),
        datasheet: DatasheetIdent {
            id: "ti-ds-tps5430".to_string(),
            content_sha256: DIGEST_A.to_string(),
            manufacturer: "Texas Instruments".to_string(),
            mpn: "TPS5430DDAR".to_string(),
            package: "SO-PowerPAD-8".to_string(),
        },
        identity_verification: IdentityVerification {
            method: IdentityVerificationMethod::ExactTextOrderablePart,
            policy_version: "identity-text@1.0.0".to_string(),
            outcome: VerificationOutcome::Accepted,
            manufacturer_observed: true,
            exact_mpn_observed: true,
            package_associated: true,
            evidence_region_ids: vec!["r_package_01".to_string()],
        },
        regions: vec![
            region("r_pinout_01", RegionType::Pinout),
            region("r_pin_table_01", RegionType::Table),
            region("r_package_01", RegionType::Package),
        ],
        retrieval: RetrievalMeta {
            index_version: "dsvire-index@0.1.0".to_string(),
            model_ids: vec!["colqwen2-v1.0".to_string()],
            query_ids: vec!["q_pinout".to_string()],
        },
    }
}

/// A spec that satisfies every CONTRACTS.md §2 rule and matches [`valid_bundle`].
fn valid_spec() -> SymbolSpec {
    SymbolSpec {
        schema_version: SYMBOL_SPEC_SCHEMA_VERSION.to_string(),
        manufacturer: "Texas Instruments".to_string(),
        mpn: "TPS5430DDAR".to_string(),
        package: "SO-PowerPAD-8".to_string(),
        reference_prefix: "U".to_string(),
        pins: vec![
            SpecPin {
                number: "1".to_string(),
                name: "BOOT".to_string(),
                electrical: PinElectrical::Passive,
                style: PinStyle::Line,
                group: Some("bootstrap".to_string()),
                unit: 1,
                hidden: false,
                confidence: 0.98,
                evidence_region_ids: vec!["r_pinout_01".to_string()],
            },
            SpecPin {
                number: "2".to_string(),
                name: "VIN".to_string(),
                electrical: PinElectrical::PowerIn,
                style: PinStyle::Line,
                group: None,
                unit: 1,
                hidden: false,
                confidence: 0.99,
                evidence_region_ids: vec!["r_pin_table_01".to_string()],
            },
        ],
        properties: SpecProperties {
            datasheet: "https://www.ti.com/lit/ds/symlink/tps5430.pdf".to_string(),
            description: "3 A step-down converter".to_string(),
            footprint: String::new(),
            keywords: "buck regulator switching".to_string(),
        },
        provenance: SpecProvenance {
            evidence_datasheet_id: "ti-ds-tps5430".to_string(),
            evidence_content_sha256: DIGEST_A.to_string(),
            extractor_version: "tokito-ai.symbol-extractor@0.1.0".to_string(),
            model: "claude-sonnet-4-6".to_string(),
            extracted_at: "2026-08-08T07:12:00Z".parse().unwrap(),
        },
    }
}

#[test]
fn valid_payloads_validate() {
    let bundle = valid_bundle();
    bundle.validate().expect("bundle should validate");
    let spec = valid_spec();
    spec.validate().expect("spec should validate");
    spec.validate_against(&bundle)
        .expect("spec should match its bundle");
}

/// The doc examples are illustrations with elided digests — they parse, but must
/// not be mistaken for publishable evidence.
#[test]
fn contracts_examples_parse_but_do_not_validate() {
    let bundle: EvidenceBundle = serde_json::from_str(CONTRACTS_EVIDENCE).unwrap();
    assert!(matches!(
        bundle.validate(),
        Err(PipelineError::EvidenceRejected { .. })
    ));

    let spec: SymbolSpec = serde_json::from_str(CONTRACTS_SPEC).unwrap();
    assert!(matches!(
        spec.validate(),
        Err(PipelineError::SpecInvalid { .. })
    ));
}

#[test]
fn evidence_requires_an_accepted_pinout_and_table() {
    let mut bundle = valid_bundle();
    bundle.regions[0].verification.outcome = VerificationOutcome::Abstained;
    let err = bundle.validate().unwrap_err();
    assert!(err.to_string().contains("pinout"), "got {err}");

    let mut bundle = valid_bundle();
    bundle.regions.truncate(1);
    bundle.identity_verification.evidence_region_ids = vec!["r_pinout_01".to_string()];
    let err = bundle.validate().unwrap_err();
    assert!(err.to_string().contains("table"), "got {err}");

    let mut bundle = valid_bundle();
    bundle
        .regions
        .retain(|region| region.kind != RegionType::Package);
    bundle.identity_verification.evidence_region_ids = vec!["r_pinout_01".to_string()];
    let err = bundle.validate().unwrap_err();
    assert!(err.to_string().contains("package"), "got {err}");
}

#[test]
fn publication_policy_must_explicitly_allow_the_verification_method() {
    let bundle = valid_bundle();
    bundle
        .validate_for_methods(&[VerificationMethod::TextLayoutHeuristic])
        .expect("an explicitly allowed heuristic policy is accepted");

    let err = bundle
        .validate_for_methods(&[VerificationMethod::EvidenceGatedVisual])
        .expect_err("heuristic evidence must not masquerade as visual verification");
    assert!(err.to_string().contains("allowed verification method"));
}

#[test]
fn verification_method_and_score_semantics_cannot_disagree() {
    let mut bundle = valid_bundle();
    bundle.regions[0].verification.score_semantics = ScoreSemantics::CalibratedProbability;
    let err = bundle.validate().unwrap_err();
    assert!(err.to_string().contains("score semantics disagree"));
}

#[test]
fn identity_verification_must_cite_a_real_region() {
    let mut bundle = valid_bundle();
    bundle.identity_verification.evidence_region_ids = vec!["r_missing".to_string()];
    let err = bundle.validate().unwrap_err();
    assert!(err.to_string().contains("unknown region"));
}

#[test]
fn v1_ambiguous_verification_fields_are_rejected() {
    let json = CONTRACTS_EVIDENCE.replacen(
        r#""verification": {"#,
        r#""verified": true,
      "verify_confidence": 0.9,
      "verification": {"#,
        1,
    );
    let err = serde_json::from_str::<EvidenceBundle>(&json).unwrap_err();
    assert!(err.to_string().contains("unknown field `verified`"));
}

#[test]
fn evidence_rejects_degenerate_and_out_of_range_bboxes() {
    for bbox in [
        [0.9, 0.1, 0.1, 0.9], // x0 > x1
        [0.1, 0.9, 0.9, 0.1], // y0 > y1
        [0.1, 0.1, 0.1, 0.9], // zero width
        [-0.1, 0.1, 0.9, 0.9],
        [0.1, 0.1, 1.5, 0.9],
    ] {
        let mut bundle = valid_bundle();
        bundle.regions[0].bbox_norm = bbox;
        assert!(
            bundle.validate().is_err(),
            "bbox {bbox:?} should be rejected"
        );
    }
}

#[test]
fn evidence_rejects_duplicate_region_ids() {
    let mut bundle = valid_bundle();
    bundle.regions[1].region_id = bundle.regions[0].region_id.clone();
    let err = bundle.validate().unwrap_err();
    assert!(err.to_string().contains("duplicate region_id"), "got {err}");
}

#[test]
fn low_confidence_pin_abstains_the_whole_spec() {
    let mut spec = valid_spec();
    spec.pins[1].confidence = 0.42;
    match spec.validate() {
        Err(PipelineError::ExtractionAbstained { reasons }) => {
            assert_eq!(reasons.len(), 1);
            assert!(reasons[0].contains("VIN"), "got {:?}", reasons[0]);
        }
        other => panic!("expected abstention, got {other:?}"),
    }
}

#[test]
fn duplicate_pin_numbers_are_rejected_in_schema_v1() {
    let mut spec = valid_spec();
    spec.pins[1].number = "1".to_string();
    let err = spec.validate().unwrap_err();
    assert!(
        err.to_string().contains("duplicate pin number"),
        "got {err}"
    );
}

#[test]
fn pin_must_cite_evidence() {
    let mut spec = valid_spec();
    spec.pins[0].evidence_region_ids.clear();
    let err = spec.validate().unwrap_err();
    assert!(err.to_string().contains("evidence region"), "got {err}");
}

#[test]
fn spec_citations_must_exist_in_the_bundle() {
    let bundle = valid_bundle();
    let mut spec = valid_spec();
    spec.pins[0].evidence_region_ids = vec!["r_invented_99".to_string()];
    let err = spec.validate_against(&bundle).unwrap_err();
    assert!(err.to_string().contains("r_invented_99"), "got {err}");
}

#[test]
fn spec_must_descend_from_the_bundle_it_cites() {
    let bundle = valid_bundle();

    let mut spec = valid_spec();
    spec.provenance.evidence_datasheet_id = "other-datasheet".to_string();
    assert!(spec.validate_against(&bundle).is_err());

    let mut spec = valid_spec();
    spec.provenance.evidence_content_sha256 = DIGEST_B.to_string();
    assert!(spec.validate_against(&bundle).is_err());
}

/// `^[A-Z]+$`, at most 4 characters — the schema mirror's constraint.
///
/// Note this excludes `#PWR`: a power port is not something the extractor
/// produces from a datasheet, so the generated namespace has no use for it.
#[test]
fn reference_prefix_is_uppercase_letters_only() {
    for prefix in ["U", "Q", "SW", "RV"] {
        let mut spec = valid_spec();
        spec.reference_prefix = prefix.to_string();
        assert!(spec.validate().is_ok(), "{prefix} should be accepted");
    }

    for prefix in ["U 1", "u", "U1", "#PWR", "UUUUU", ""] {
        let mut spec = valid_spec();
        spec.reference_prefix = prefix.to_string();
        assert!(spec.validate().is_err(), "{prefix:?} should be rejected");
    }
}

/// Pin names carry `minLength: 1` in the schema mirror — a blank name means the
/// extractor did not understand the pin.
#[test]
fn pin_name_must_not_be_blank() {
    let mut spec = valid_spec();
    spec.pins[0].name = "  ".to_string();
    let err = spec.validate().unwrap_err();
    assert!(err.to_string().contains("pins[0].name"), "got {err}");
}

#[test]
fn unit_count_reflects_multi_unit_specs() {
    let mut spec = valid_spec();
    assert_eq!(spec.unit_count(), 1);
    spec.pins[1].unit = 3;
    assert_eq!(spec.unit_count(), 3);
    spec.pins[1].unit = 0;
    assert!(spec.validate().is_err(), "unit 0 is invalid");
}

// ---------------------------------------------------------------------------
// 4. Provenance record
// ---------------------------------------------------------------------------

#[test]
fn provenance_record_round_trips_the_contracts_shape() {
    let json = format!(
        r#"{{
      "revision_id": "gen_sha256_{DIGEST_A}",
      "part_id": {{
        "manufacturer_norm": "stmicroelectronics",
        "mpn": "STM32H743VIT6",
        "package": "LQFP100"
      }},
      "library_id": {{
        "lib": "generated:stmicroelectronics",
        "name": "STM32H743VIT6"
      }},
      "evidence": {{
        "datasheet_id": "st-ds-h743-r09",
        "content_sha256": "{DIGEST_A}",
        "region_ids": ["r_pinout_01", "r_pin_table_01"]
      }},
      "pipeline": {{
        "extractor_version": "tokito-ai.symbol-extractor@0.1.0",
        "compiler_version": "tokito-catalog.compiler@0.1.0",
        "layout_policy_version": "layout@0.1.0",
        "extractor_model": "claude-sonnet-4-6",
        "dsvire_index_version": "dsvire-index@0.1.0",
        "dsvire_model_ids": ["colqwen2-v1.0", "doclayout-yolo@abcd"]
      }},
      "status": "published",
      "published_at": "2026-08-08T07:15:00Z",
      "content_hash": "sha256:{DIGEST_B}"
    }}"#
    );

    let record: Provenance = serde_json::from_str(&json).expect("CONTRACTS.md §5 shape must parse");
    assert_eq!(record.status, PublicationStatus::Published);
    assert!(record.status.is_resolvable_by_default());
    assert!(!record.status.is_terminal());
    assert!(record.library_id.is_generated());
    assert_eq!(record.evidence.region_ids.len(), 2);
    assert_eq!(
        record.revision_id,
        SymbolRevisionId::from_sha256_hex(DIGEST_A).unwrap()
    );

    let again: Provenance = serde_json::from_str(&serde_json::to_string(&record).unwrap()).unwrap();
    assert_eq!(record, again);
}

#[test]
fn publication_status_tokens_are_snake_case() {
    for (status, token) in [
        (PublicationStatus::Draft, "draft"),
        (PublicationStatus::Validating, "validating"),
        (PublicationStatus::Verified, "verified"),
        (PublicationStatus::Published, "published"),
        (PublicationStatus::Superseded, "superseded"),
        (PublicationStatus::Quarantined, "quarantined"),
    ] {
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            format!("\"{token}\"")
        );
    }

    // Superseded stays reproducible but must never win a fresh lookup.
    assert!(!PublicationStatus::Superseded.is_resolvable_by_default());
    assert!(PublicationStatus::Superseded.is_terminal());
    assert!(PublicationStatus::Quarantined.is_terminal());
}
