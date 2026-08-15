//! Fixtures shared by this crate's unit tests.
//!
//! Mirrors `tokito-dsvire/fixtures/evidence/tps5430ddar.json` (the slice's real
//! bundle) so a change in the frozen schemas breaks these tests loudly rather
//! than only surfacing during a live demo. Pin data is the published TPS5430
//! DDA pinout; digests are stand-ins, since nothing here reads crop bytes.

use chrono::{TimeZone, Utc};
use tokito_catalog::model::{PinElectrical, PinStyle};
use tokito_catalog::pipeline::evidence::{
    DatasheetIdent, EvidenceBundle, IdentityVerification, IdentityVerificationMethod, Region,
    RegionType, RegionVerification, RetrievalMeta, ScoreSemantics, VerificationMethod,
    VerificationOutcome, SCHEMA_VERSION as EVIDENCE_V2,
};
use tokito_catalog::pipeline::spec::{
    SpecPin, SpecProperties, SpecProvenance, SymbolSpec, SCHEMA_VERSION as SPEC_V1,
};

pub const PINOUT_REGION: &str = "r_pinout_01";
pub const TABLE_REGION: &str = "r_pin_table_01";
pub const PACKAGE_REGION: &str = "r_package_01";

pub fn sample_bundle() -> EvidenceBundle {
    EvidenceBundle {
        schema_version: EVIDENCE_V2.to_string(),
        datasheet: DatasheetIdent {
            id: "ti-slvs632l".into(),
            content_sha256: "83074fc1265c8e5c6639511bdb9f83e96c6e6f993613deadea0d09c3a12a2c07"
                .into(),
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
            evidence_region_ids: vec![PACKAGE_REGION.into()],
        },
        regions: vec![
            region(PINOUT_REGION, RegionType::Pinout, 0.97),
            region(TABLE_REGION, RegionType::Table, 0.94),
            region(PACKAGE_REGION, RegionType::Package, 1.0),
        ],
        retrieval: RetrievalMeta {
            index_version: "fixture@1".into(),
            model_ids: vec!["fixture".into()],
            query_ids: vec!["q_pinout".into(), "q_pin_table".into()],
        },
    }
}

fn region(id: &str, kind: RegionType, confidence: f64) -> Region {
    Region {
        region_id: id.into(),
        kind,
        page: 3,
        bbox_norm: [0.065, 0.126, 0.935, 0.6],
        crop_uri: format!("dsvire://fixture/tps5430ddar/{id}.webp"),
        content_hash: format!("sha256:{}", "5a".repeat(32)),
        verification: RegionVerification {
            method: VerificationMethod::EvidenceGatedVisual,
            policy_version: "fixture.egvv@1.0.0".into(),
            outcome: VerificationOutcome::Accepted,
            score: confidence,
            score_semantics: ScoreSemantics::CalibratedProbability,
        },
        caption: Some("Table 4-1. Pin Functions".into()),
    }
}

/// A spec that passes every gate, tied to `bundle`'s identity and regions.
pub fn sample_spec(bundle: &EvidenceBundle) -> SymbolSpec {
    let pins = [
        ("1", "BOOT", PinElectrical::Passive),
        ("2", "NC", PinElectrical::NoConnect),
        ("3", "NC", PinElectrical::NoConnect),
        ("4", "VSENSE", PinElectrical::Input),
        ("5", "ENA", PinElectrical::Input),
        ("6", "GND", PinElectrical::PowerIn),
        ("7", "VIN", PinElectrical::PowerIn),
        ("8", "PH", PinElectrical::PowerOut),
    ]
    .into_iter()
    .map(|(number, name, electrical)| SpecPin {
        number: number.into(),
        name: name.into(),
        electrical,
        style: PinStyle::Line,
        group: None,
        unit: 1,
        hidden: false,
        confidence: 0.95,
        evidence_region_ids: vec![TABLE_REGION.to_string(), PINOUT_REGION.to_string()],
    })
    .collect();

    SymbolSpec {
        schema_version: SPEC_V1.to_string(),
        manufacturer: bundle.datasheet.manufacturer.clone(),
        mpn: bundle.datasheet.mpn.clone(),
        package: bundle.datasheet.package.clone(),
        reference_prefix: "U".into(),
        pins,
        properties: SpecProperties {
            datasheet: "https://www.ti.com/lit/ds/symlink/tps5430.pdf".into(),
            description: "3-A step-down converter, 5.5 V to 36 V input".into(),
            footprint: String::new(),
            keywords: "buck regulator step-down".into(),
        },
        provenance: SpecProvenance {
            evidence_datasheet_id: bundle.datasheet.id.clone(),
            evidence_content_sha256: bundle.datasheet.content_sha256.clone(),
            extractor_version: "tokito-ai.symbol-extractor@0.4.1".into(),
            model: "claude-sonnet-5".into(),
            extracted_at: Utc.with_ymd_and_hms(2026, 8, 8, 7, 12, 0).unwrap(),
        },
    }
}
