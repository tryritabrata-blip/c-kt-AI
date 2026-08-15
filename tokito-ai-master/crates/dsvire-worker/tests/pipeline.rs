use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::Query;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokito_ai_catalog_ingestion::store::GeneratedStore;
use tokito_ai_dsvire_jobs::{JobStatus, JobStore, NewJob};
use tokito_ai_dsvire_storage::BlobStore;
use tokito_ai_dsvire_worker::{Worker, WorkerConfig};
use tokito_catalog::pipeline::evidence::{
    DatasheetIdent, EvidenceBundle, IdentityVerification, IdentityVerificationMethod, Region,
    RegionType, RegionVerification, RetrievalMeta, ScoreSemantics, VerificationMethod,
    VerificationOutcome, SCHEMA_VERSION,
};

const PINOUT: &str = "r_pinout_01";
const TABLE: &str = "r_pin_table_01";
const PACKAGE: &str = "r_package_01";
const READING: &str = r#"{
  "abstained": false,
  "abstain_reasons": [],
  "reference_prefix": "U",
  "description": "3-A step-down converter",
  "keywords": "buck regulator",
  "pins": [
    {"number":"7","name":"VIN","electrical":"power_in","style":"line",
     "group":null,"unit":1,"hidden":false,"confidence":0.96,
     "evidence_region_ids":["r_pinout_01","r_pin_table_01"]},
    {"number":"8","name":"PH","electrical":"power_out","style":"line",
     "group":"power","unit":1,"hidden":false,"confidence":0.91,
     "evidence_region_ids":["r_pinout_01"]}
  ]
}"#;

#[derive(Deserialize)]
struct RetrievalQuery {
    manufacturer: String,
    mpn: String,
    package: String,
}

#[tokio::test]
async fn worker_streams_verifies_extracts_publishes_and_cleans_source() {
    let root = tempfile::tempdir().unwrap();
    let crop_root = root.path().join("crops");
    let crop_dir = crop_root.join("fixture-part");
    std::fs::create_dir_all(&crop_dir).unwrap();
    let crop = b"deterministic-test-crop";
    for region in [PINOUT, TABLE, PACKAGE] {
        std::fs::write(crop_dir.join(format!("{region}.webp")), crop).unwrap();
    }
    let crop_digest = format!("sha256:{:x}", Sha256::digest(crop));
    let source = b"%PDF-1.7\nproduction worker integration fixture";
    let source_digest = format!("{:x}", Sha256::digest(source));
    let evidence = bundle(&source_digest, &crop_digest);

    let retrieval_calls = Arc::new(AtomicUsize::new(0));
    let model_calls = Arc::new(AtomicUsize::new(0));
    let retrieval_counter = Arc::clone(&retrieval_calls);
    let model_counter = Arc::clone(&model_calls);
    let evidence_response = evidence.clone();
    let app = Router::new()
        .route(
            "/v1/evidence/symbol",
            post(
                move |headers: HeaderMap, Query(query): Query<RetrievalQuery>, body: Bytes| {
                    let evidence = evidence_response.clone();
                    let counter = Arc::clone(&retrieval_counter);
                    async move {
                        assert_eq!(
                            headers.get(header::AUTHORIZATION).unwrap(),
                            "Bearer service-secret"
                        );
                        assert_eq!(
                            headers.get(header::CONTENT_TYPE).unwrap(),
                            "application/pdf"
                        );
                        assert!(tokito_ai_dsvire_jobs::TraceContext::parse(
                            headers.get("traceparent").unwrap().to_str().unwrap()
                        )
                        .is_some());
                        assert_eq!(query.manufacturer, "Texas Instruments");
                        assert_eq!(query.mpn, "TPS5430DDAR");
                        assert_eq!(query.package, "SO-PowerPAD-8");
                        assert_eq!(body.as_ref(), source);
                        counter.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::OK, Json(evidence))
                    }
                },
            ),
        )
        .route(
            "/v1/messages",
            post(
                move |headers: HeaderMap, Json(body): Json<serde_json::Value>| {
                    let counter = Arc::clone(&model_counter);
                    async move {
                        assert!(tokito_ai_dsvire_jobs::TraceContext::parse(
                            headers.get("traceparent").unwrap().to_str().unwrap()
                        )
                        .is_some());
                        assert_eq!(body["output_config"]["format"]["type"], "json_schema");
                        assert!(body["messages"][0]["content"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|block| block["type"] == "image"));
                        counter.fetch_add(1, Ordering::SeqCst);
                        Json(serde_json::json!({
                            "content": [{"type": "text", "text": READING}],
                            "stop_reason": "end_turn",
                            "usage": {"output_tokens": 128}
                        }))
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let jobs = Arc::new(JobStore::open(&root.path().join("jobs.sqlite3")).unwrap());
    let blobs = BlobStore::open(root.path().join("uploads")).unwrap();
    let mut staged = blobs.stage("job-0001").await.unwrap();
    staged.file.write_all(source).await.unwrap();
    let blob_path = blobs.publish(staged).await.unwrap();
    jobs.enqueue(&NewJob {
        id: "job-0001".into(),
        trace: tokito_ai_dsvire_jobs::TraceContext::generate(),
        owner_email: "owner@example.com".into(),
        project_id: "project-1".into(),
        design_id: "design-1".into(),
        manufacturer: "Texas Instruments".into(),
        mpn: "TPS5430DDAR".into(),
        package: "SO-PowerPAD-8".into(),
        datasheet_url: Some("https://www.ti.com/lit/ds/symlink/tps5430.pdf".into()),
        source_sha256: source_digest.clone(),
        source_bytes: i64::try_from(source.len()).unwrap(),
        blob_path: blob_path.clone(),
        idempotency_key: "request-0001".into(),
        max_attempts: 3,
        now: chrono::Utc::now().timestamp(),
    })
    .unwrap();
    let generated = Arc::new(GeneratedStore::open(&root.path().join("generated.sqlite3")).unwrap());
    let runtime = Worker::new(
        WorkerConfig {
            dsvire_url: base_url.clone(),
            service_token: "service-secret".into(),
            crop_root,
            extractor_api_key: "model-secret".into(),
            extractor_base_url: base_url,
            extractor_model: "test-model".into(),
            extractor_max_tokens: 16_000,
            request_timeout: Duration::from_secs(5),
            pool_size: 1,
            lease_duration: Duration::from_secs(15),
            heartbeat_interval: Duration::from_millis(100),
            poll_interval: Duration::from_millis(10),
            retry_base: Duration::from_millis(10),
            retry_max: Duration::from_millis(100),
            max_source_bytes: 1_024,
            max_evidence_bytes: 1_024 * 1_024,
            retain_sources: false,
        },
        Arc::clone(&jobs),
        blobs.clone(),
        Arc::clone(&generated),
    )
    .unwrap()
    .start();

    let completed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let job = jobs.get("owner@example.com", "job-0001").unwrap().unwrap();
            if job.status.is_terminal() {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("worker should reach a terminal result");
    let mut duplicate_staged = blobs.stage("job-0008").await.unwrap();
    duplicate_staged.file.write_all(source).await.unwrap();
    let duplicate_blob_path = blobs.publish(duplicate_staged).await.unwrap();
    jobs.enqueue(&NewJob {
        id: "job-0008".into(),
        trace: tokito_ai_dsvire_jobs::TraceContext::generate(),
        owner_email: "owner@example.com".into(),
        project_id: "project-1".into(),
        design_id: "design-1".into(),
        manufacturer: "Texas Instruments".into(),
        mpn: "TPS5430DDAR".into(),
        package: "SO-PowerPAD-8".into(),
        datasheet_url: Some("https://www.ti.com/lit/ds/symlink/tps5430.pdf".into()),
        source_sha256: source_digest,
        source_bytes: i64::try_from(source.len()).unwrap(),
        blob_path: duplicate_blob_path.clone(),
        idempotency_key: "request-0008".into(),
        max_attempts: 3,
        now: chrono::Utc::now().timestamp(),
    })
    .unwrap();
    let duplicate = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let job = jobs.get("owner@example.com", "job-0008").unwrap().unwrap();
            if job.status.is_terminal() {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("duplicate delivery should be idempotent");
    let metrics = runtime.snapshot();
    runtime.shutdown().await;
    server.abort();

    assert_eq!(completed.status, JobStatus::Succeeded, "{completed:?}");
    assert!(completed.evidence_json.is_some());
    assert!(completed.blob_released_at.is_some());
    assert_eq!(duplicate.status, JobStatus::Succeeded, "{duplicate:?}");
    assert_eq!(retrieval_calls.load(Ordering::SeqCst), 2);
    assert_eq!(model_calls.load(Ordering::SeqCst), 4);
    assert_eq!(metrics.attempts_total, 2);
    assert_eq!(metrics.succeeded_total, 2);
    assert_eq!(metrics.retries_total, 0);
    assert_eq!(metrics.stage_completions, [2, 2, 2, 2]);
    let revision_id = completed.revision_id.unwrap();
    assert_eq!(duplicate.revision_id.as_deref(), Some(revision_id.as_str()));
    assert!(generated.revision(&revision_id).unwrap().is_some());
    assert!(blobs
        .open_verified(
            &blob_path,
            source.len() as i64,
            &completed.source_sha256,
            1_024
        )
        .await
        .is_err());
    assert!(blobs
        .open_verified(
            &duplicate_blob_path,
            source.len() as i64,
            &duplicate.source_sha256,
            1_024
        )
        .await
        .is_err());
}

#[tokio::test]
async fn transient_retrieval_retries_then_abstains_without_calling_the_model() {
    let root = tempfile::tempdir().unwrap();
    let crop_root = root.path().join("crops");
    std::fs::create_dir_all(&crop_root).unwrap();
    let source = b"%PDF-1.7\nretry fixture";
    let source_digest = format!("{:x}", Sha256::digest(source));
    let calls = Arc::new(AtomicUsize::new(0));
    let request_counter = Arc::clone(&calls);
    let app = Router::new().route(
        "/v1/evidence/symbol",
        post(move |body: Bytes| {
            let counter = Arc::clone(&request_counter);
            async move {
                assert_eq!(body.as_ref(), source);
                if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({"detail": "admission full"})),
                    )
                } else {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({"detail": "identity not proven"})),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let jobs = Arc::new(JobStore::open(&root.path().join("jobs.sqlite3")).unwrap());
    let blobs = BlobStore::open(root.path().join("uploads")).unwrap();
    let mut staged = blobs.stage("job-0002").await.unwrap();
    staged.file.write_all(source).await.unwrap();
    let blob_path = blobs.publish(staged).await.unwrap();
    jobs.enqueue(&NewJob {
        id: "job-0002".into(),
        trace: tokito_ai_dsvire_jobs::TraceContext::generate(),
        owner_email: "owner@example.com".into(),
        project_id: "project-1".into(),
        design_id: "design-1".into(),
        manufacturer: "Texas Instruments".into(),
        mpn: "TPS5430DDAR".into(),
        package: "SO-PowerPAD-8".into(),
        datasheet_url: None,
        source_sha256: source_digest,
        source_bytes: i64::try_from(source.len()).unwrap(),
        blob_path: blob_path.clone(),
        idempotency_key: "request-0002".into(),
        max_attempts: 3,
        now: chrono::Utc::now().timestamp(),
    })
    .unwrap();
    let generated = Arc::new(GeneratedStore::open(&root.path().join("generated.sqlite3")).unwrap());
    let runtime = Worker::new(
        WorkerConfig {
            dsvire_url: base_url.clone(),
            service_token: "service-secret".into(),
            crop_root,
            extractor_api_key: "model-secret".into(),
            extractor_base_url: base_url,
            extractor_model: "test-model".into(),
            extractor_max_tokens: 16_000,
            request_timeout: Duration::from_secs(5),
            pool_size: 1,
            lease_duration: Duration::from_secs(15),
            heartbeat_interval: Duration::from_millis(100),
            poll_interval: Duration::from_millis(10),
            retry_base: Duration::from_secs(1),
            retry_max: Duration::from_secs(1),
            max_source_bytes: 1_024,
            max_evidence_bytes: 1_024 * 1_024,
            retain_sources: false,
        },
        Arc::clone(&jobs),
        blobs.clone(),
        generated,
    )
    .unwrap()
    .start();

    let completed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let job = jobs.get("owner@example.com", "job-0002").unwrap().unwrap();
            if job.status.is_terminal() {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("retry should reach a terminal result");
    let metrics = runtime.snapshot();
    runtime.shutdown().await;
    server.abort();

    assert_eq!(completed.status, JobStatus::Abstained);
    assert_eq!(completed.attempt_count, 2);
    assert_eq!(completed.error_code.as_deref(), Some("retrieval_abstained"));
    assert!(completed.blob_released_at.is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(metrics.attempts_total, 2);
    assert_eq!(metrics.retries_total, 1);
    assert_eq!(metrics.abstained_total, 1);
    assert!(blobs
        .open_verified(
            &blob_path,
            source.len() as i64,
            &completed.source_sha256,
            1_024
        )
        .await
        .is_err());
}

#[tokio::test]
async fn running_job_cancellation_aborts_upstream_and_releases_source() {
    let root = tempfile::tempdir().unwrap();
    let crop_root = root.path().join("crops");
    std::fs::create_dir_all(&crop_root).unwrap();
    let source = b"%PDF-1.7\ncancellation fixture";
    let source_digest = format!("{:x}", Sha256::digest(source));
    let app = Router::new().route(
        "/v1/evidence/symbol",
        post(move |body: Bytes| async move {
            assert_eq!(body.as_ref(), source);
            tokio::time::sleep(Duration::from_secs(30)).await;
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(serde_json::json!({"detail": "should be cancelled"})),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let jobs = Arc::new(JobStore::open(&root.path().join("jobs.sqlite3")).unwrap());
    let blobs = BlobStore::open(root.path().join("uploads")).unwrap();
    let mut staged = blobs.stage("job-0003").await.unwrap();
    staged.file.write_all(source).await.unwrap();
    let blob_path = blobs.publish(staged).await.unwrap();
    jobs.enqueue(&NewJob {
        id: "job-0003".into(),
        trace: tokito_ai_dsvire_jobs::TraceContext::generate(),
        owner_email: "owner@example.com".into(),
        project_id: "project-1".into(),
        design_id: "design-1".into(),
        manufacturer: "Texas Instruments".into(),
        mpn: "TPS5430DDAR".into(),
        package: "SO-PowerPAD-8".into(),
        datasheet_url: None,
        source_sha256: source_digest,
        source_bytes: i64::try_from(source.len()).unwrap(),
        blob_path: blob_path.clone(),
        idempotency_key: "request-0003".into(),
        max_attempts: 3,
        now: chrono::Utc::now().timestamp(),
    })
    .unwrap();
    let generated = Arc::new(GeneratedStore::open(&root.path().join("generated.sqlite3")).unwrap());
    let runtime = Worker::new(
        WorkerConfig {
            dsvire_url: base_url.clone(),
            service_token: "service-secret".into(),
            crop_root,
            extractor_api_key: "model-secret".into(),
            extractor_base_url: base_url,
            extractor_model: "test-model".into(),
            extractor_max_tokens: 16_000,
            request_timeout: Duration::from_secs(60),
            pool_size: 1,
            lease_duration: Duration::from_secs(15),
            heartbeat_interval: Duration::from_millis(50),
            poll_interval: Duration::from_millis(10),
            retry_base: Duration::from_secs(1),
            retry_max: Duration::from_secs(1),
            max_source_bytes: 1_024,
            max_evidence_bytes: 1_024 * 1_024,
            retain_sources: false,
        },
        Arc::clone(&jobs),
        blobs.clone(),
        generated,
    )
    .unwrap()
    .start();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let job = jobs.get("owner@example.com", "job-0003").unwrap().unwrap();
            if job.status == JobStatus::Running {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("worker should claim the job");
    jobs.cancel(
        "owner@example.com",
        "job-0003",
        chrono::Utc::now().timestamp(),
    )
    .unwrap();
    let cancelled = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let job = jobs.get("owner@example.com", "job-0003").unwrap().unwrap();
            if job.status.is_terminal() {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("heartbeat should observe cancellation promptly");
    runtime.shutdown().await;
    server.abort();

    assert_eq!(cancelled.status, JobStatus::Cancelled);
    assert!(cancelled.blob_released_at.is_some());
    assert!(blobs
        .open_verified(
            &blob_path,
            source.len() as i64,
            &cancelled.source_sha256,
            1_024
        )
        .await
        .is_err());
}

#[tokio::test]
async fn graceful_shutdown_requeues_inflight_work_for_restart() {
    let root = tempfile::tempdir().unwrap();
    let crop_root = root.path().join("crops");
    std::fs::create_dir_all(&crop_root).unwrap();
    let source = b"%PDF-1.7\nrestart fixture";
    let source_digest = format!("{:x}", Sha256::digest(source));
    let calls = Arc::new(AtomicUsize::new(0));
    let request_counter = Arc::clone(&calls);
    let app = Router::new().route(
        "/v1/evidence/symbol",
        post(move |body: Bytes| {
            let counter = Arc::clone(&request_counter);
            async move {
                assert_eq!(body.as_ref(), source);
                if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({"detail": "interrupted"})),
                    )
                } else {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(serde_json::json!({"detail": "safe abstention"})),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let jobs = Arc::new(JobStore::open(&root.path().join("jobs.sqlite3")).unwrap());
    let blobs = BlobStore::open(root.path().join("uploads")).unwrap();
    let mut staged = blobs.stage("job-0004").await.unwrap();
    staged.file.write_all(source).await.unwrap();
    let blob_path = blobs.publish(staged).await.unwrap();
    jobs.enqueue(&NewJob {
        id: "job-0004".into(),
        trace: tokito_ai_dsvire_jobs::TraceContext::generate(),
        owner_email: "owner@example.com".into(),
        project_id: "project-1".into(),
        design_id: "design-1".into(),
        manufacturer: "Texas Instruments".into(),
        mpn: "TPS5430DDAR".into(),
        package: "SO-PowerPAD-8".into(),
        datasheet_url: None,
        source_sha256: source_digest,
        source_bytes: i64::try_from(source.len()).unwrap(),
        blob_path: blob_path.clone(),
        idempotency_key: "request-0004".into(),
        max_attempts: 3,
        now: chrono::Utc::now().timestamp(),
    })
    .unwrap();
    let generated = Arc::new(GeneratedStore::open(&root.path().join("generated.sqlite3")).unwrap());
    let config = WorkerConfig {
        dsvire_url: base_url.clone(),
        service_token: "service-secret".into(),
        crop_root,
        extractor_api_key: "model-secret".into(),
        extractor_base_url: base_url,
        extractor_model: "test-model".into(),
        extractor_max_tokens: 16_000,
        request_timeout: Duration::from_secs(60),
        pool_size: 1,
        lease_duration: Duration::from_secs(15),
        heartbeat_interval: Duration::from_millis(50),
        poll_interval: Duration::from_millis(10),
        retry_base: Duration::from_secs(1),
        retry_max: Duration::from_secs(1),
        max_source_bytes: 1_024,
        max_evidence_bytes: 1_024 * 1_024,
        retain_sources: false,
    };
    let runtime = Worker::new(
        config.clone(),
        Arc::clone(&jobs),
        blobs.clone(),
        Arc::clone(&generated),
    )
    .unwrap()
    .start();
    wait_for_status(&jobs, "job-0004", JobStatus::Running).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while calls.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first worker should enter the upstream request");
    runtime.shutdown().await;
    let requeued = jobs.get("owner@example.com", "job-0004").unwrap().unwrap();
    assert_eq!(requeued.status, JobStatus::Queued);
    assert_eq!(requeued.stage, "retry_wait");
    assert_eq!(requeued.error_code.as_deref(), Some("shutdown"));
    assert!(requeued.blob_released_at.is_none());

    let restarted = Worker::new(config, Arc::clone(&jobs), blobs.clone(), generated)
        .unwrap()
        .start();
    let completed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let job = jobs.get("owner@example.com", "job-0004").unwrap().unwrap();
            if job.status.is_terminal() {
                break job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("restarted worker should reclaim interrupted work");
    restarted.shutdown().await;
    server.abort();

    assert_eq!(completed.status, JobStatus::Abstained);
    assert_eq!(completed.attempt_count, 2);
    assert!(completed.blob_released_at.is_some());
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(blobs
        .open_verified(
            &blob_path,
            source.len() as i64,
            &completed.source_sha256,
            1_024
        )
        .await
        .is_err());
}

#[tokio::test]
async fn timeout_exhaustion_malformed_json_and_digest_drift_fail_closed() {
    let root = tempfile::tempdir().unwrap();
    let crop_root = root.path().join("crops");
    std::fs::create_dir_all(&crop_root).unwrap();
    let source = b"%PDF-1.7\nfail-closed fixture";
    let source_digest = format!("{:x}", Sha256::digest(source));
    let wrong_digest = "0".repeat(64);
    let digest_bundle = bundle_for(
        &wrong_digest,
        &format!("sha256:{}", "1".repeat(64)),
        "DIGEST-DRIFT",
    );
    let app = Router::new().route(
        "/v1/evidence/symbol",
        post(move |Query(query): Query<RetrievalQuery>, body: Bytes| {
            let digest_bundle = digest_bundle.clone();
            async move {
                assert_eq!(body.as_ref(), source);
                match query.mpn.as_str() {
                    "TIMEOUT" => {
                        // Keep the intentionally slow response well beyond the
                        // client deadline without making ordinary loopback
                        // responses depend on sub-50 ms CI scheduling.
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        (StatusCode::OK, "late").into_response()
                    }
                    "MALFORMED" => (StatusCode::OK, "{not-json").into_response(),
                    "DIGEST-DRIFT" => (StatusCode::OK, Json(digest_bundle)).into_response(),
                    other => panic!("unexpected MPN {other}"),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let jobs = Arc::new(JobStore::open(&root.path().join("jobs.sqlite3")).unwrap());
    let blobs = BlobStore::open(root.path().join("uploads")).unwrap();
    for (sequence, mpn) in [(5, "TIMEOUT"), (6, "MALFORMED"), (7, "DIGEST-DRIFT")] {
        let id = format!("job-{sequence:04}");
        let mut staged = blobs.stage(&id).await.unwrap();
        staged.file.write_all(source).await.unwrap();
        let blob_path = blobs.publish(staged).await.unwrap();
        jobs.enqueue(&NewJob {
            id,
            trace: tokito_ai_dsvire_jobs::TraceContext::generate(),
            owner_email: "owner@example.com".into(),
            project_id: "project-1".into(),
            design_id: "design-1".into(),
            manufacturer: "Texas Instruments".into(),
            mpn: mpn.into(),
            package: "SO-PowerPAD-8".into(),
            datasheet_url: None,
            source_sha256: source_digest.clone(),
            source_bytes: i64::try_from(source.len()).unwrap(),
            blob_path,
            idempotency_key: format!("request-{sequence:04}"),
            max_attempts: 1,
            now: chrono::Utc::now().timestamp(),
        })
        .unwrap();
    }
    let generated = Arc::new(GeneratedStore::open(&root.path().join("generated.sqlite3")).unwrap());
    let runtime = Worker::new(
        WorkerConfig {
            dsvire_url: base_url.clone(),
            service_token: "service-secret".into(),
            crop_root,
            extractor_api_key: "model-secret".into(),
            extractor_base_url: base_url,
            extractor_model: "test-model".into(),
            extractor_max_tokens: 16_000,
            request_timeout: Duration::from_millis(500),
            pool_size: 3,
            lease_duration: Duration::from_secs(15),
            heartbeat_interval: Duration::from_millis(20),
            poll_interval: Duration::from_millis(10),
            retry_base: Duration::from_secs(1),
            retry_max: Duration::from_secs(1),
            max_source_bytes: 1_024,
            max_evidence_bytes: 1_024 * 1_024,
            retain_sources: false,
        },
        Arc::clone(&jobs),
        blobs,
        generated,
    )
    .unwrap()
    .start();

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if (5..=7).all(|sequence| {
                jobs.get("owner@example.com", &format!("job-{sequence:04}"))
                    .unwrap()
                    .unwrap()
                    .status
                    .is_terminal()
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all fail-closed cases should terminate");
    runtime.shutdown().await;
    server.abort();

    let timeout = jobs.get("owner@example.com", "job-0005").unwrap().unwrap();
    let malformed = jobs.get("owner@example.com", "job-0006").unwrap().unwrap();
    let digest = jobs.get("owner@example.com", "job-0007").unwrap().unwrap();
    assert_eq!(timeout.status, JobStatus::Failed);
    assert_eq!(timeout.error_code.as_deref(), Some("attempts_exhausted"));
    assert_eq!(malformed.status, JobStatus::Failed);
    assert_eq!(
        malformed.error_code.as_deref(),
        Some("invalid_evidence_response")
    );
    assert_eq!(digest.status, JobStatus::Failed);
    assert_eq!(
        digest.error_code.as_deref(),
        Some("evidence_identity_mismatch")
    );
    assert!(timeout.blob_released_at.is_some());
    assert!(malformed.blob_released_at.is_some());
    assert!(digest.blob_released_at.is_some());
}

async fn wait_for_status(jobs: &JobStore, id: &str, expected: JobStatus) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let job = jobs.get("owner@example.com", id).unwrap().unwrap();
            if job.status == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("job did not reach expected status");
}

fn bundle(source_digest: &str, crop_digest: &str) -> EvidenceBundle {
    bundle_for(source_digest, crop_digest, "TPS5430DDAR")
}

fn bundle_for(source_digest: &str, crop_digest: &str, mpn: &str) -> EvidenceBundle {
    let region = |id: &str, kind: RegionType| Region {
        region_id: id.into(),
        kind,
        page: 3,
        bbox_norm: [0.1, 0.1, 0.9, 0.9],
        crop_uri: format!("dsvire://fixture/fixture-part/{id}.webp"),
        content_hash: crop_digest.into(),
        verification: RegionVerification {
            method: VerificationMethod::EvidenceGatedVisual,
            policy_version: "test.egvv@1".into(),
            outcome: VerificationOutcome::Accepted,
            score: 0.99,
            score_semantics: ScoreSemantics::CalibratedProbability,
        },
        caption: None,
    };
    EvidenceBundle {
        schema_version: SCHEMA_VERSION.into(),
        datasheet: DatasheetIdent {
            id: "ti-slvs632l".into(),
            content_sha256: source_digest.into(),
            manufacturer: "Texas Instruments".into(),
            mpn: mpn.into(),
            package: "SO-PowerPAD-8".into(),
        },
        identity_verification: IdentityVerification {
            method: IdentityVerificationMethod::ExactTextOrderablePart,
            policy_version: "test.identity@1".into(),
            outcome: VerificationOutcome::Accepted,
            manufacturer_observed: true,
            exact_mpn_observed: true,
            package_associated: true,
            evidence_region_ids: vec![PACKAGE.into()],
        },
        regions: vec![
            region(PINOUT, RegionType::Pinout),
            region(TABLE, RegionType::Table),
            region(PACKAGE, RegionType::Package),
        ],
        retrieval: RetrievalMeta {
            index_version: "test-index@1".into(),
            model_ids: vec!["test-model".into()],
            query_ids: vec!["pinout".into(), "table".into()],
        },
    }
}
