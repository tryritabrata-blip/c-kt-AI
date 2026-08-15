//! End-to-end extraction against a stub Messages API.
//!
//! Covers the wiring the unit tests cannot: that both passes are actually sent
//! with their crops, that the two readings are reconciled, and that the spec the
//! extractor assembles passes both contract gates. The model is stubbed because
//! the assertion here is about *our* pipeline — a test that needed a live API key
//! would be skipped in CI, which is the same as not having it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::{routing::post, Json, Router};
use sha2::{Digest, Sha256};
use tokito_ai_symbol_extractor::{
    AnthropicClient, AnthropicConfig, Extractor, FileCropStore, SpecOverrides, EXTRACTOR_VERSION,
};
use tokito_catalog::pipeline::evidence::{
    DatasheetIdent, EvidenceBundle, IdentityVerification, IdentityVerificationMethod, Region,
    RegionType, RegionVerification, RetrievalMeta, ScoreSemantics, VerificationMethod,
    VerificationOutcome, SCHEMA_VERSION,
};

const PINOUT_REGION: &str = "r_pinout_01";
const TABLE_REGION: &str = "r_pin_table_01";
const PACKAGE_REGION: &str = "r_package_01";

/// One reading, agreeing across both passes so reconciliation succeeds.
const READING: &str = r#"{
  "abstained": false,
  "abstain_reasons": [],
  "reference_prefix": "U",
  "description": "3-A step-down converter",
  "keywords": "buck regulator",
  "pins": [
    {"number": "7", "name": "VIN", "electrical": "power_in", "style": "line",
     "group": null, "unit": 1, "hidden": false, "confidence": 0.96,
     "evidence_region_ids": ["r_pinout_01", "r_pin_table_01"]},
    {"number": "8", "name": "PH", "electrical": "power_out", "style": "line",
     "group": "power", "unit": 1, "hidden": false, "confidence": 0.91,
     "evidence_region_ids": ["r_pinout_01"]}
  ]
}"#;

struct Stub {
    calls: Arc<AtomicUsize>,
    base_url: String,
}

/// Serve a canned structured-output response, counting how many passes ran.
async fn stub_api() -> Stub {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();

    let app = Router::new().route(
        "/v1/messages",
        post(move |body: Json<serde_json::Value>| {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                // The request must carry the schema and at least one image block.
                assert_eq!(body.0["output_config"]["format"]["type"], "json_schema");
                let content = body.0["messages"][0]["content"]
                    .as_array()
                    .expect("content blocks");
                assert!(
                    content.iter().any(|b| b["type"] == "image"),
                    "each pass must send its crops"
                );
                Json(serde_json::json!({
                    "content": [{"type": "text", "text": READING}],
                    "stop_reason": "end_turn",
                    "usage": {"output_tokens": 128},
                }))
            }
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    Stub {
        calls,
        base_url: format!("http://{addr}"),
    }
}

/// Write crop files whose digests match what the bundle will declare.
fn write_crops(root: &std::path::Path) -> String {
    let dir = root.join("tps5430ddar");
    std::fs::create_dir_all(&dir).unwrap();
    let bytes = b"stub-crop-bytes";
    for region in [PINOUT_REGION, TABLE_REGION, PACKAGE_REGION] {
        std::fs::write(dir.join(format!("{region}.webp")), bytes).unwrap();
    }
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn bundle(content_hash: &str) -> EvidenceBundle {
    let region = |id: &str, kind: RegionType| Region {
        region_id: id.into(),
        kind,
        page: 3,
        bbox_norm: [0.065, 0.126, 0.935, 0.6],
        crop_uri: format!("dsvire://fixture/tps5430ddar/{id}.webp"),
        content_hash: content_hash.to_string(),
        verification: RegionVerification {
            method: VerificationMethod::EvidenceGatedVisual,
            policy_version: "fixture.egvv@1.0.0".into(),
            outcome: VerificationOutcome::Accepted,
            score: 0.95,
            score_semantics: ScoreSemantics::CalibratedProbability,
        },
        caption: None,
    };

    EvidenceBundle {
        schema_version: SCHEMA_VERSION.to_string(),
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
            region(PINOUT_REGION, RegionType::Pinout),
            region(TABLE_REGION, RegionType::Table),
            region(PACKAGE_REGION, RegionType::Package),
        ],
        retrieval: RetrievalMeta {
            index_version: "fixture@1".into(),
            model_ids: vec!["fixture".into()],
            query_ids: vec!["q_pinout".into(), "q_pin_table".into()],
        },
    }
}

#[tokio::test]
async fn extracts_a_valid_spec_from_two_agreeing_passes() {
    let stub = stub_api().await;
    let crops = tempfile::tempdir().unwrap();
    let content_hash = write_crops(crops.path());

    let mut config = AnthropicConfig::new("test-key");
    config.base_url = stub.base_url.clone();
    let extractor = Extractor::new(
        AnthropicClient::new(config).unwrap(),
        FileCropStore::new(crops.path()),
    );

    let bundle = bundle(&content_hash);
    let overrides = SpecOverrides {
        datasheet_url: Some("https://www.ti.com/lit/ds/symlink/tps5430.pdf".into()),
        footprint: None,
    };

    let spec = extractor
        .extract(&bundle, &overrides)
        .await
        .expect("readings agree, so a spec is produced");

    // One call per evidence class — the two readings are independent.
    assert_eq!(stub.calls.load(Ordering::SeqCst), 2);

    // Identity comes from the bundle, never from the reading.
    assert_eq!(spec.manufacturer, "Texas Instruments");
    assert_eq!(spec.mpn, "TPS5430DDAR");
    assert_eq!(spec.package, "SO-PowerPAD-8");

    // Provenance is stamped locally.
    assert_eq!(spec.provenance.extractor_version, EXTRACTOR_VERSION);
    assert_eq!(spec.provenance.model, "claude-sonnet-5");
    assert_eq!(spec.provenance.evidence_datasheet_id, bundle.datasheet.id);
    assert_eq!(
        spec.provenance.evidence_content_sha256,
        bundle.datasheet.content_sha256
    );

    // Reconciled body.
    assert_eq!(spec.reference_prefix, "U");
    let numbers: Vec<&str> = spec.pins.iter().map(|p| p.number.as_str()).collect();
    assert_eq!(numbers, vec!["7", "8"]);
    assert_eq!(spec.pins[1].group.as_deref(), Some("power"));
    // Citations are narrowed per pass, then unioned: pin 8 cited only the pinout
    // region in the table pass, so the table pass contributes its own region.
    assert_eq!(
        spec.pins[1].evidence_region_ids,
        vec![TABLE_REGION.to_string(), PINOUT_REGION.to_string()]
    );

    // The datasheet URL is operator-supplied; the model never sees or sets it.
    assert_eq!(
        spec.properties.datasheet,
        "https://www.ti.com/lit/ds/symlink/tps5430.pdf"
    );
    assert_eq!(spec.properties.description, "3-A step-down converter");

    // Both contract gates hold.
    spec.validate().expect("spec is valid");
    spec.validate_against(&bundle).expect("citations resolve");
}

#[tokio::test]
async fn a_crop_whose_digest_does_not_match_is_refused() {
    let stub = stub_api().await;
    let crops = tempfile::tempdir().unwrap();
    write_crops(crops.path());

    let mut config = AnthropicConfig::new("test-key");
    config.base_url = stub.base_url.clone();
    let extractor = Extractor::new(
        AnthropicClient::new(config).unwrap(),
        FileCropStore::new(crops.path()),
    );

    // Declare a digest the files on disk do not have.
    let bundle = bundle(&format!("sha256:{}", "0".repeat(64)));

    let error = extractor
        .extract(&bundle, &SpecOverrides::default())
        .await
        .expect_err("tampered evidence must not be read");
    assert!(
        error.to_string().contains("hashes to"),
        "expected a digest mismatch, got: {error}"
    );
    assert_eq!(
        stub.calls.load(Ordering::SeqCst),
        0,
        "no model call may happen once the evidence fails its digest check"
    );
}
