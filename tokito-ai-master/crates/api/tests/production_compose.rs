//! Keep the full and AI-only production manifests aligned for extraction.

use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/api has a workspace root")
        .to_path_buf()
}

fn ai_service(manifest: &str) -> &str {
    let start = manifest
        .find("\n  ai:\n")
        .expect("production manifest must define the ai service");
    let rest = &manifest[start..];
    let end = rest
        .find("\n  cloudflared:")
        .or_else(|| rest.find("\nnetworks:"))
        .unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn every_production_ai_service_can_run_the_dsvire_extractor() {
    let deploy = workspace_root().join("deploy/production");
    for name in ["compose.yml", "compose.ai-only.yml"] {
        let path = deploy.join(name);
        let manifest = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        // Git may materialize checked-out YAML with CRLF on Windows runners.
        let normalized = manifest.replace("\r\n", "\n");
        let ai = ai_service(&normalized);

        for required in [
            "TOKITO_AI_REQUIRE_AUTH: ${TOKITO_AI_REQUIRE_AUTH:-true}",
            "TOKITO_AI_FREE_REQUESTS_PER_WINDOW: ${TOKITO_AI_FREE_REQUESTS_PER_WINDOW:-30}",
            "TOKITO_AI_PRO_REQUESTS_PER_WINDOW: ${TOKITO_AI_PRO_REQUESTS_PER_WINDOW:-120}",
            "TOKITO_AI_REQUEST_WINDOW_SECONDS: ${TOKITO_AI_REQUEST_WINDOW_SECONDS:-60}",
            "TOKITO_AI_DSVIRE_WORKER_ENABLED: ${TOKITO_AI_DSVIRE_WORKER_ENABLED:-true}",
            "TOKITO_AI_EXTRACTOR_API_KEY: ${TOKITO_AI_EXTRACTOR_API_KEY:-}",
            "TOKITO_DSVIRE_CROP_ROOT: ${TOKITO_DSVIRE_CROP_ROOT:-/data/dsvire/packs}",
            "TOKITO_AI_DSVIRE_MAX_UPLOAD_BYTES: ${TOKITO_AI_DSVIRE_MAX_UPLOAD_BYTES:-26214400}",
            "TOKITO_AI_DSVIRE_MAX_ACTIVE_JOBS: ${TOKITO_AI_DSVIRE_MAX_ACTIVE_JOBS:-5}",
            "TOKITO_AI_DSVIRE_MAX_RETAINED_BYTES: ${TOKITO_AI_DSVIRE_MAX_RETAINED_BYTES:-262144000}",
            "TOKITO_AI_DSVIRE_ORPHAN_GRACE_SECONDS: ${TOKITO_AI_DSVIRE_ORPHAN_GRACE_SECONDS:-86400}",
            "TOKITO_AI_DSVIRE_WORKERS: ${TOKITO_AI_DSVIRE_WORKERS:-2}",
            "TOKITO_AI_DSVIRE_LEASE_SECONDS: ${TOKITO_AI_DSVIRE_LEASE_SECONDS:-120}",
            "TOKITO_AI_DSVIRE_HEARTBEAT_SECONDS: ${TOKITO_AI_DSVIRE_HEARTBEAT_SECONDS:-10}",
            "TOKITO_AI_DSVIRE_RETAIN_SOURCES: ${TOKITO_AI_DSVIRE_RETAIN_SOURCES:-false}",
            "- dsvire-data:/data/dsvire:ro",
            "- ai-data:/data",
        ] {
            assert!(
                ai.contains(required),
                "{} ai service is missing {required:?}",
                path.display()
            );
        }
        assert!(
            !ai.contains("TOKITO_AI_EXTRACTOR_API_KEY:?"),
            "{} must permit an administratively disabled worker without an extractor credential",
            path.display()
        );
    }
}

#[test]
fn production_example_requires_gateway_authentication() {
    let path = workspace_root().join("deploy/production/.env.example");
    let env = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));

    assert!(
        env.lines()
            .any(|line| line == "TOKITO_AI_REQUIRE_AUTH=true"),
        "{} must require Tokito Cloud JWT authentication",
        path.display()
    );
}

#[test]
fn production_example_pins_the_deployed_dsvire_pair() {
    let path = workspace_root().join("deploy/production/.env.example");
    let env = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));

    assert!(
        env.lines()
            .any(|line| { line == "TOKITO_DSVIRE_IMAGE=ghcr.io/tokitoai/tokito-dsvire:v0.5.0" }),
        "{} must pin the deployed fail-closed DS-ViRe v0.5.0 release",
        path.display()
    );
    assert!(
        env.lines()
            .any(|line| line == "TOKITO_AI_IMAGE=ghcr.io/tokitoai/tokito-ai:v0.9.4"),
        "{} must pin the deployed tokito-ai v0.9.4 consumer",
        path.display()
    );
    assert!(
        !env.lines().any(|line| line.ends_with(":latest")),
        "{} must not consume mutable latest images",
        path.display()
    );
}

#[test]
fn deployment_runbook_uses_the_released_dsvire_routes() {
    let path = workspace_root().join("docs/DEPLOYMENT.md");
    let docs = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));

    for route in [
        "/v1/ready",
        "/v1/evidence/symbol?",
        "/v1/dsvire/health",
        "/v1/dsvire/jobs",
    ] {
        assert!(
            docs.contains(route),
            "{} must smoke the released DS-ViRe route {route}",
            path.display()
        );
    }
    for obsolete in ["/readyz", "/v1/extract"] {
        assert!(
            !docs.contains(obsolete),
            "{} still references nonexistent DS-ViRe route {obsolete}",
            path.display()
        );
    }
}

#[test]
fn production_image_and_runbook_ship_verified_recovery_tooling() {
    let root = workspace_root();
    let dockerfile = std::fs::read_to_string(root.join("Dockerfile")).expect("read Dockerfile");
    let docs =
        std::fs::read_to_string(root.join("docs/DEPLOYMENT.md")).expect("read deployment runbook");

    for required in [
        "cargo build --release -p tokito-ai-api -p tokito-ai-symbol-extractor -p tokito-ai-backup",
        "COPY --from=builder /work/target/release/tokito-ai-backup /usr/local/bin/tokito-ai-backup",
    ] {
        assert!(
            dockerfile.contains(required),
            "production image is missing {required:?}"
        );
    }
    for required in [
        "tokito-ai-backup",
        "create /data",
        "verify /backup/",
        "restore /backup/",
        "must be mounted read-write",
        "RPO 24h",
        "RTO 2h",
        "not encrypted",
    ] {
        assert!(
            docs.contains(required),
            "recovery runbook is missing {required:?}"
        );
    }
}

#[test]
fn source_storage_contract_is_documented_and_persisted_by_every_manifest() {
    let root = workspace_root();
    let storage = std::fs::read_to_string(root.join("docs/DSVIRE_SOURCE_STORAGE.md"))
        .expect("read source storage contract");
    for required in [
        "Tokito Cloud owns",
        "authenticated Tokito account is the durable job owner",
        "objects/<job-id>.pdf",
        "Atomic per-owner admission",
        "Terminal success, abstention, failure, or cancellation",
        "TOKITO_AI_DSVIRE_RETAIN_SOURCES=true",
        "TOKITO_AI_DSVIRE_ORPHAN_GRACE_SECONDS",
        "persistent `ai-data`",
        "versioned per-file SHA-256 manifest",
        "DSV-012",
        "never as a stub",
    ] {
        assert!(
            storage.contains(required),
            "storage contract is missing {required:?}"
        );
    }
    for manifest in ["compose.yml", "compose.ai-only.yml"] {
        let compose = std::fs::read_to_string(root.join("deploy/production").join(manifest))
            .unwrap_or_else(|_| panic!("read {manifest}"));
        for required in ["TOKITO_AI_DATA_DIR: /data", "ai-data:/data"] {
            assert!(
                compose.contains(required),
                "{manifest} is missing {required:?}"
            );
        }
    }
}

#[test]
fn staging_recovery_drill_uses_exact_image_and_disposable_state() {
    let root = workspace_root();
    let workflow =
        std::fs::read_to_string(root.join(".github/workflows/dsvire-staging-recovery.yml"))
            .expect("read staging recovery workflow");
    let evidence = std::fs::read_to_string(root.join("deploy/staging/recovery_evidence.py"))
        .expect("read staging recovery evidence writer");
    for required in [
        "group: tokito-ai-staging",
        "time.monotonic_ns() // 1000000",
        "gh release view",
        "docker compose stop -t 30 ai",
        "tokito-staging_ai-data:/data",
        "--entrypoint tokito-ai-backup",
        "verify /backup/staging.tar.gz",
        "restore /backup/staging.tar.gz /restore/data",
        "127.0.0.1:18082:8080",
        "TOKITO_AI_DATA_DIR=/restore/data",
        "-v \"$restore_volume\":/restore",
        "deploy/staging/smoke.py\" reconcile",
        "docker volume rm -f",
        "docker compose up -d --no-deps ai",
    ] {
        assert!(
            workflow.contains(required),
            "staging recovery workflow is missing {required:?}"
        );
    }
    for required in [
        "tokito.staging-recovery.v1",
        "archive_verified_before_restore",
        "restored_companion_projection_verified",
        "restored_generated_revision_verified",
        "restored_idempotent_replay_verified",
        "not production-data recovery or encrypted off-host replication evidence",
    ] {
        assert!(
            evidence.contains(required),
            "recovery evidence contract is missing {required:?}"
        );
    }
    for forbidden in ["subject", "job_id", "revision_id", "datasheet"] {
        assert!(
            !evidence.contains(forbidden),
            "aggregate recovery evidence must omit {forbidden:?}"
        );
    }
}

#[test]
fn staging_schema_recovery_drill_proves_migration_and_rollback() {
    let workflow =
        std::fs::read_to_string("../../.github/workflows/dsvire-staging-schema-recovery.yml")
            .unwrap();
    for required in [
        "v0.8.0",
        "v0.9.4",
        "legacy.tar.gz",
        "schema_probe.py",
        " 4 present",
        " 3 absent",
        "TOKITO_STAGING_KEEP_STATE=1",
        "TOKITO_STAGING_SKIP_RATE_LIMIT=1",
        "reconcile",
        "18081/v1/dsvire/health",
        "staging-schema-recovery-evidence.json",
        "if-no-files-found: error",
    ] {
        assert!(
            workflow.contains(required),
            "missing schema-recovery contract: {required}"
        );
    }
}

#[test]
fn staging_is_isolated_and_smokes_release_gates() {
    let root = workspace_root();
    let compose = std::fs::read_to_string(root.join("deploy/staging/compose.yml"))
        .expect("read staging compose");
    let workflow = std::fs::read_to_string(root.join(".github/workflows/deploy-staging.yml"))
        .expect("read staging workflow");
    let smoke =
        std::fs::read_to_string(root.join("deploy/staging/smoke.py")).expect("read staging smoke");

    for required in [
        "name: tokito-staging",
        "init-ai-data:",
        "entrypoint: [\"chown\", \"10001:10001\", \"/data\"]",
        "cap_add: [CHOWN]",
        "condition: service_completed_successfully",
        "127.0.0.1:18081:8080",
        "TOKITO_AI_REQUIRE_AUTH: \"true\"",
        "orchestration-fixture:",
        "TOKITO_AI_DSVIRE_WORKER_ENABLED: \"true\"",
        "TOKITO_DSVIRE_CROP_ROOT: /data/orchestration-fixture",
        "orchestration-fixture-data:/data/orchestration-fixture:ro",
        "ANTHROPIC_BASE_URL: http://orchestration-fixture:8090",
        "condition: service_healthy",
        "- /tmp:size=64m,noexec,nosuid",
        "- /tmp:size=16m,noexec,nosuid",
    ] {
        assert!(
            compose.contains(required),
            "staging is missing {required:?}"
        );
    }
    for forbidden in ["tokito-edge", "127.0.0.1:8080:8080", "127.0.0.1:18080:8080"] {
        assert!(
            !compose.contains(forbidden),
            "staging must not share production setting {forbidden:?}"
        );
    }
    for required in [
        "environment: staging",
        "gh release view",
        "cp /opt/tokito-staging/.env /opt/tokito-staging/.env.pre-deploy",
        "cp .env.pre-deploy .env",
        "--force-recreate ai",
        "TOKITO_AI_IMAGE=\"$previous_image\" docker compose up",
        "expected_version=${{ inputs.release_tag }}",
        "docker compose pull",
        "deploy/staging/smoke.py",
        "deploy/staging/orchestration_fixture.py",
        "docker compose restart ai",
        "docker inspect tokito-staging-ai-1",
    ] {
        assert!(
            workflow.contains(required),
            "workflow is missing {required:?}"
        );
    }
    for required in [
        "/v1/health",
        "/v1/chat/completions",
        "/v1/companion/projects",
        "/v1/dsvire/health",
        "/v1/dsvire/jobs",
        "/v1/generated/",
        "/v1/companion/bootstrap",
        "Idempotency-Key",
        "Retry-After",
    ] {
        assert!(
            smoke.contains(required),
            "staging smoke is missing {required:?}"
        );
    }
}

#[test]
fn staging_load_gate_is_bounded_source_free_and_restart_aware() {
    let root = workspace_root();
    let workflow = std::fs::read_to_string(root.join(".github/workflows/dsvire-staging-load.yml"))
        .expect("read staging load workflow");
    let load = std::fs::read_to_string(root.join("deploy/staging/load.py"))
        .expect("read staging load harness");
    for required in [
        "environment: staging",
        "group: tokito-ai-staging",
        "TOKITO_STAGING_FIXTURE_DELAY_MS=1000",
        "docker compose restart ai",
        "deploy/staging/load.py\" prepare",
        "deploy/staging/load.py\" reconcile",
        "actions/upload-artifact@043fb46d1a93c77aae656e7c1c64a875d1fc6a0a",
    ] {
        assert!(
            workflow.contains(required),
            "staging load workflow is missing {required:?}"
        );
    }
    for required in [
        "TENANTS = 4",
        "ATTEMPTS_PER_TENANT = 8",
        "ACTIVE_QUOTA = 5",
        "active_job_quota_exceeded",
        "cross_tenant_reads_denied",
        "source_blobs_released",
        "worker_has_error_final",
        "missing_referenced_blobs_final",
        "not vendor/provider capacity or Technical Bible query SLO evidence",
    ] {
        assert!(
            load.contains(required),
            "staging load harness is missing {required:?}"
        );
    }
    assert!(!load.contains("datasheet_content"));
}

#[test]
fn staging_soak_repeats_restart_gate_and_publishes_only_aggregates() {
    let root = workspace_root();
    let workflow = std::fs::read_to_string(root.join(".github/workflows/dsvire-staging-soak.yml"))
        .expect("read staging soak workflow");
    let soak = std::fs::read_to_string(root.join("deploy/staging/soak.py"))
        .expect("read staging soak aggregator");
    for required in [
        "group: tokito-ai-staging",
        "TOKITO_STAGING_FIXTURE_DELAY_MS=250",
        "for round in $(seq 1 4)",
        "docker compose restart ai",
        "docker stats --no-stream",
        "deploy/staging/load.py\" prepare",
        "deploy/staging/load.py\" reconcile",
        "deploy/staging/soak.py",
    ] {
        assert!(
            workflow.contains(required),
            "staging soak workflow is missing {required:?}"
        );
    }
    for required in [
        "ROUNDS = 4",
        "resource_samples",
        "cloud_memory_bytes",
        "source_blobs_released",
        "cross_tenant_reads_denied",
        "not vendor/provider capacity, availability, retrieval quality",
    ] {
        assert!(
            soak.contains(required),
            "staging soak aggregator is missing {required:?}"
        );
    }
    for forbidden in ["job_id", "subject", "project", "design", "datasheet"] {
        assert!(
            !soak.contains(forbidden),
            "aggregate evidence must omit {forbidden:?}"
        );
    }
}
