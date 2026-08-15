//! Wave C.1 — the authenticated generated-symbol ingestion surface.
//!
//! ```text
//! POST /v1/generated/ingest      { spec, evidence } -> a published revision
//! GET  /v1/generated/{revision}  the revision manifest + its .tokito_sym bytes
//! ```
//!
//! Ingestion is the only writer in the pipeline, so it is where every "must be
//! true before this reaches a schematic" check is enforced:
//!
//! - **Auth** on both routes via the existing Tokito Cloud JWT.
//! - **Bounded payloads** (`MAX_INGEST_BYTES`) — the body is model output
//!   derived from an untrusted PDF.
//! - **Per-subject rate limiting**, because each accepted call writes an
//!   immutable catalog row.
//! - **Validation, compilation and content addressing** in [`publish`], which
//!   holds no HTTP or database concerns.
//! - **Idempotency** on the CONTRACTS.md §6 triple, so re-running the slice
//!   returns the existing revision instead of duplicating it.
//! - **An audit row per attempt**, including rejections.
//!
//! Enabled when `TOKITO_AI_JWT_SECRET` is set and `generated.sqlite` can be
//! opened under `TOKITO_AI_DATA_DIR`; otherwise the routes answer
//! `503 {"status":"ingestion_unavailable"}`, matching the companion surface.

pub mod publish;
pub mod rate_limit;
pub mod store;

#[cfg(test)]
pub(crate) mod testing;

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::Json;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokito_ai_auth::validate_token;
use tokito_catalog::{EvidenceBundle, PipelineError, SymbolSpec};

use crate::publish::{prepare, PublishError};
use crate::rate_limit::RateLimiter;
use crate::store::{GeneratedStore, InsertOutcome};

/// Maximum accepted ingest body.
///
/// A `SymbolSpec` for a 1000-ball BGA plus its evidence bundle is a few hundred
/// KiB; 4 MiB leaves generous headroom while keeping a hostile payload from
/// pinning memory.
pub const MAX_INGEST_BYTES: usize = 4 * 1024 * 1024;

pub struct IngestionState {
    pub jwt_secret: String,
    pub store: Arc<GeneratedStore>,
    pub limiter: RateLimiter,
}

impl IngestionState {
    pub fn new(jwt_secret: String, store: Arc<GeneratedStore>) -> Self {
        Self {
            jwt_secret,
            store,
            limiter: RateLimiter::default(),
        }
    }
}

/// Build ingestion state from the environment, or `None` if disabled.
pub fn ingestion_from_env() -> Option<Arc<IngestionState>> {
    let jwt_secret = std::env::var("TOKITO_AI_JWT_SECRET")
        .ok()
        .filter(|v| !v.trim().is_empty())?;
    let data_dir = std::env::var("TOKITO_AI_DATA_DIR").unwrap_or_else(|_| "data".into());
    let path = PathBuf::from(data_dir).join("generated.sqlite");
    if let Some(parent) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            tracing::warn!(%error, "catalog ingestion disabled: cannot create data dir");
            return None;
        }
    }
    let store = match GeneratedStore::open(&path) {
        Ok(store) => Arc::new(store),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "catalog ingestion disabled: cannot open store");
            return None;
        }
    };
    Some(Arc::new(IngestionState::new(jwt_secret, store)))
}

/// `{ "spec": <tokito.symbol-spec.v1>, "evidence": <dsvire.symbol-evidence.v2> }`
///
/// Both halves are required: a spec without the bundle it was read from cannot be
/// audited back to the datasheet, which is the whole point of the provenance
/// record.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngestRequest {
    pub spec: SymbolSpec,
    pub evidence: EvidenceBundle,
}

/// The published (or already-published) revision.
#[derive(Debug, Serialize)]
pub struct IngestResponse {
    pub revision_id: String,
    pub status: String,
    pub content_hash: String,
    /// False when the request was an idempotency hit.
    pub created: bool,
    pub lib: String,
    pub name: String,
    pub pin_count: usize,
    pub provenance: Value,
}

/// `POST /v1/generated/ingest`
pub async fn ingest_generated(
    State(state): State<Option<Arc<IngestionState>>>,
    headers: HeaderMap,
    Json(body): Json<IngestRequest>,
) -> (StatusCode, Json<Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "ingestion_unavailable");
    };
    let actor = match authenticate(&state, &headers) {
        Ok(actor) => actor,
        Err(code) => return status_json(code, "unauthorized"),
    };
    if let Err(retry) = state.limiter.check(&actor) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "status": "rate_limited",
                "retry_after_seconds": retry.secs(),
            })),
        );
    }

    let now = Utc::now();
    let source_hash = body.evidence.datasheet.content_sha256.clone();
    let prepared = match prepare(&body.spec, &body.evidence, &actor, now) {
        Ok(prepared) => prepared,
        Err(error) => {
            let (code, payload) = publish_error_response(&error);
            state.store.audit(
                &rfc3339(now),
                &actor,
                "rejected",
                None,
                &source_hash,
                &error.to_string(),
            );
            return (code, Json(payload));
        }
    };

    let store = state.store.clone();
    let revision = prepared.revision.clone();
    let outcome = tokio::task::spawn_blocking(move || store.insert_revision(&revision)).await;

    let outcome = match outcome {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(error)) => {
            tracing::error!(%error, "generated store insert failed");
            return status_json(StatusCode::INTERNAL_SERVER_ERROR, "error");
        }
        Err(error) => {
            tracing::error!(%error, "generated store task panicked");
            return status_json(StatusCode::INTERNAL_SERVER_ERROR, "error");
        }
    };

    let revision_id = prepared.revision_id.as_str().to_string();
    let provenance = serde_json::to_value(&prepared.provenance).unwrap_or(Value::Null);

    match outcome {
        InsertOutcome::DeterminismConflict {
            existing_revision_id,
        } => {
            state.store.audit(
                &rfc3339(now),
                &actor,
                "rejected",
                Some(&revision_id),
                &source_hash,
                "determinism conflict: the idempotency triple already published different bytes",
            );
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "status": "determinism_conflict",
                    "revision_id": revision_id,
                    "existing_revision_id": existing_revision_id,
                    "detail": "identical inputs through identical versions must compile to \
                               identical bytes; this triple already published a different revision",
                })),
            )
        }
        created_or_hit => {
            let created = created_or_hit == InsertOutcome::Created;
            state.store.audit(
                &rfc3339(now),
                &actor,
                if created {
                    "published"
                } else {
                    "idempotent_hit"
                },
                Some(&revision_id),
                &source_hash,
                &format!(
                    "{} ({} pins) as {}",
                    prepared.part_id.mpn, prepared.pin_count, prepared.library_id.lib
                ),
            );
            let response = IngestResponse {
                revision_id,
                status: publish::status_str(prepared.provenance.status).to_string(),
                content_hash: prepared.content_hash.clone(),
                created,
                lib: prepared.library_id.lib.clone(),
                name: prepared.library_id.name.clone(),
                pin_count: prepared.pin_count,
                provenance,
            };
            let code = if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (
                code,
                Json(serde_json::to_value(response).unwrap_or(Value::Null)),
            )
        }
    }
}

/// `GET /v1/generated/{revision_id}`
///
/// Carries the `.tokito_sym` text as well as the manifest so the sync step
/// (`tokito-mcp-pack --generated`) and diagnostics can work over HTTP instead of
/// reaching into the SQLite file.
pub async fn get_generated_revision(
    State(state): State<Option<Arc<IngestionState>>>,
    headers: HeaderMap,
    Path(revision_id): Path<String>,
) -> (StatusCode, Json<Value>) {
    let Some(state) = state else {
        return status_json(StatusCode::SERVICE_UNAVAILABLE, "ingestion_unavailable");
    };
    if let Err(code) = authenticate(&state, &headers) {
        return status_json(code, "unauthorized");
    }

    let store = state.store.clone();
    let found = tokio::task::spawn_blocking(move || store.revision(&revision_id)).await;

    match found {
        Ok(Ok(Some(revision))) => (
            StatusCode::OK,
            Json(json!({
                "revision_id": revision.revision_id,
                "status": revision.status,
                "content_hash": revision.content_hash,
                "part_id": {
                    "manufacturer_norm": revision.manufacturer_norm,
                    "mpn": revision.mpn,
                    "package": revision.package,
                },
                "library_id": { "lib": revision.lib, "name": revision.name },
                "reference_prefix": revision.reference_prefix,
                "description": revision.description,
                "keywords": revision.keywords,
                "datasheet": revision.datasheet,
                "footprint": revision.footprint,
                "pin_count": revision.pin_count,
                "published_at": revision.published_at,
                "symbol_tokito_sym": revision.symbol_text,
                "provenance": serde_json::from_str::<Value>(&revision.provenance_json)
                    .unwrap_or(Value::Null),
            })),
        ),
        Ok(Ok(None)) => status_json(StatusCode::NOT_FOUND, "not_found"),
        Ok(Err(error)) => {
            tracing::error!(%error, "generated store read failed");
            status_json(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
        Err(error) => {
            tracing::error!(%error, "generated store task panicked");
            status_json(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
    }
}

/// Domain rejections are 422 with a machine-readable `status`, so a caller can
/// tell "your evidence is unusable" from "the service is broken" without
/// scraping prose.
fn publish_error_response(error: &PublishError) -> (StatusCode, Value) {
    match error {
        PublishError::Pipeline(PipelineError::EvidenceRejected { reason }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "status": "evidence_rejected", "reason": reason }),
        ),
        PublishError::Pipeline(PipelineError::ExtractionAbstained { reasons }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "status": "extraction_abstained", "reasons": reasons }),
        ),
        PublishError::Pipeline(PipelineError::SpecInvalid { field, reason }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "status": "spec_invalid", "field": field, "reason": reason }),
        ),
        PublishError::Pipeline(PipelineError::Reconciliation { conflicts }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "status": "reconciliation_failed",
                "conflicts": serde_json::to_value(conflicts).unwrap_or(Value::Null),
            }),
        ),
        PublishError::Pipeline(PipelineError::CompilerFailed { reason }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "status": "compiler_failed", "reason": reason }),
        ),
        PublishError::Pipeline(PipelineError::IdentityCollision { existing_revision }) => (
            StatusCode::CONFLICT,
            json!({
                "status": "identity_collision",
                "existing_revision_id": existing_revision.as_str(),
            }),
        ),
        PublishError::Pipeline(PipelineError::Identity(inner)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({ "status": "spec_invalid", "field": "part_id", "reason": inner.to_string() }),
        ),
        PublishError::MultiUnit { mpn, units } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({
                "status": "multi_unit_unsupported",
                "mpn": mpn,
                "units": units,
                "detail": "multi-unit symbols are not placeable yet, so the revision was \
                           not published rather than flattened into a lossy single unit",
            }),
        ),
        PublishError::Serialize { what, source } => {
            tracing::error!(%source, what, "could not serialize an ingest artifact");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "status": "error" }),
            )
        }
    }
}

fn status_json(code: StatusCode, status: &'static str) -> (StatusCode, Json<Value>) {
    (code, Json(json!({ "status": status })))
}

fn rfc3339(now: chrono::DateTime<Utc>) -> String {
    now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?
        .trim();
    (!token.is_empty()).then_some(token)
}

fn authenticate(state: &IngestionState, headers: &HeaderMap) -> Result<String, StatusCode> {
    let token = bearer(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    let claims = validate_token(&state.jwt_secret, token).map_err(|_| StatusCode::UNAUTHORIZED)?;
    Ok(claims.sub)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{sample_bundle, sample_spec};
    use tokito_ai_auth::issue_token;

    const SECRET: &str = "test-secret";

    fn state() -> Option<Arc<IngestionState>> {
        Some(Arc::new(IngestionState::new(
            SECRET.to_string(),
            Arc::new(GeneratedStore::open_in_memory().expect("store")),
        )))
    }

    fn auth_headers() -> HeaderMap {
        let token = issue_token(
            SECRET,
            "engineer@example.com",
            "pro",
            Utc::now().timestamp(),
        )
        .expect("token");
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        headers
    }

    fn request() -> IngestRequest {
        let evidence = sample_bundle();
        let spec = sample_spec(&evidence);
        IngestRequest { spec, evidence }
    }

    #[tokio::test]
    async fn publishes_then_returns_the_same_revision() {
        let state = state();

        let (code, Json(first)) =
            ingest_generated(State(state.clone()), auth_headers(), Json(request())).await;
        assert_eq!(code, StatusCode::CREATED);
        let revision_id = first["revision_id"]
            .as_str()
            .expect("revision_id")
            .to_string();
        assert!(revision_id.starts_with("gen_sha256_"));
        assert_eq!(first["created"], true);
        assert_eq!(first["status"], "published");
        assert_eq!(first["pin_count"], 8);
        assert_eq!(first["lib"], "generated:texas-instruments");
        assert_eq!(first["provenance"]["part_id"]["mpn"], "TPS5430DDAR");

        // Re-publishing the same triple is a success that does not duplicate.
        let (code, Json(second)) =
            ingest_generated(State(state.clone()), auth_headers(), Json(request())).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(second["created"], false);
        assert_eq!(second["revision_id"], revision_id);

        // And the manifest round-trips, carrying the compiled bytes.
        let (code, Json(manifest)) =
            get_generated_revision(State(state), auth_headers(), Path(revision_id.clone())).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(manifest["revision_id"], revision_id);
        assert_eq!(
            manifest["part_id"]["manufacturer_norm"],
            "texas instruments"
        );
        assert!(manifest["symbol_tokito_sym"]
            .as_str()
            .expect("symbol text")
            .contains("TPS5430DDAR"));
    }

    #[tokio::test]
    async fn requires_a_valid_bearer_token() {
        let state = state();

        let (code, _) =
            ingest_generated(State(state.clone()), HeaderMap::new(), Json(request())).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);

        let mut wrong = HeaderMap::new();
        wrong.insert(header::AUTHORIZATION, "Bearer nonsense".parse().unwrap());
        let (code, _) = ingest_generated(State(state.clone()), wrong, Json(request())).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);

        let (code, _) =
            get_generated_revision(State(state), HeaderMap::new(), Path("gen_sha256_x".into()))
                .await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn answers_503_when_the_service_is_not_configured() {
        let (code, Json(body)) =
            ingest_generated(State(None), auth_headers(), Json(request())).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "ingestion_unavailable");
    }

    #[tokio::test]
    async fn a_spec_that_disagrees_with_its_evidence_is_422() {
        let state = state();
        let mut req = request();
        req.spec.package = "TFBGA100".into();

        let (code, Json(body)) = ingest_generated(State(state), auth_headers(), Json(req)).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["status"], "spec_invalid");
        assert_eq!(body["field"], "package");
    }

    #[tokio::test]
    async fn an_under_confident_pin_is_422_abstained() {
        let state = state();
        let mut req = request();
        req.spec.pins[3].confidence = 0.51;

        let (code, Json(body)) = ingest_generated(State(state), auth_headers(), Json(req)).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["status"], "extraction_abstained");
        assert!(body["reasons"][0]
            .as_str()
            .expect("reason")
            .contains("confidence"));
    }

    #[tokio::test]
    async fn a_multi_unit_spec_is_refused_with_its_own_status() {
        let state = state();
        let mut req = request();
        req.spec.pins[0].unit = 2;

        let (code, Json(body)) = ingest_generated(State(state), auth_headers(), Json(req)).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["status"], "multi_unit_unsupported");
        assert_eq!(body["units"], 2);
    }

    #[tokio::test]
    async fn missing_revisions_are_404() {
        let (code, Json(body)) = get_generated_revision(
            State(state()),
            auth_headers(),
            Path("gen_sha256_missing".into()),
        )
        .await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert_eq!(body["status"], "not_found");
    }

    #[tokio::test]
    async fn rate_limited_subjects_get_a_retry_hint() {
        let state = Some(Arc::new(IngestionState {
            jwt_secret: SECRET.to_string(),
            store: Arc::new(GeneratedStore::open_in_memory().expect("store")),
            limiter: RateLimiter::new(1, std::time::Duration::from_secs(60)),
        }));

        let (code, _) =
            ingest_generated(State(state.clone()), auth_headers(), Json(request())).await;
        assert_eq!(code, StatusCode::CREATED);

        let (code, Json(body)) =
            ingest_generated(State(state), auth_headers(), Json(request())).await;
        assert_eq!(code, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body["status"], "rate_limited");
        assert!(body["retry_after_seconds"].as_u64().expect("retry") >= 1);
    }

    /// Rejections must be recorded — an unaudited refusal is invisible to whoever
    /// has to explain why a part never appeared in the catalog.
    #[tokio::test]
    async fn rejections_are_audited() {
        let state = state().expect("state");
        let mut req = request();
        req.spec.mpn = "WRONG".into();

        let (code, _) =
            ingest_generated(State(Some(state.clone())), auth_headers(), Json(req)).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(state.store.audit_actions(), vec!["rejected"]);
    }
}
