//! Authenticated, bounded DS-ViRe upload and job-control HTTP API.

use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::multipart::{MultipartError, MultipartRejection};
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokito_ai_auth::validate_token;
use tokito_ai_dsvire_jobs::{
    EnqueueOutcome, Job, JobScope, JobStatus, JobStore, JobUpdate, JobUpdateSink, ListCursor,
    NewJob, OwnerQuota, QuotaKind, StoreError, TraceContext, TRACEPARENT_HEADER,
};
use tokito_ai_dsvire_storage::StagedBlob;
pub use tokito_ai_dsvire_storage::{BlobStore, ReconcileReport};
use tokito_ai_dsvire_worker::{WorkerHealth, WORKER_STAGES};

pub const ABSOLUTE_MAX_UPLOAD_BYTES: u64 = 100 * 1_024 * 1_024;
const MULTIPART_OVERHEAD_BYTES: usize = 1_024 * 1_024;
const MAX_TEXT_FIELD_BYTES: usize = 4_096;
const MAX_CURSOR_BYTES: usize = 512;

#[derive(Debug, Clone)]
pub struct DsvireApiConfig {
    pub max_upload_bytes: u64,
    pub quota: OwnerQuota,
    pub orphan_grace: Duration,
    pub metrics_token: Option<String>,
}

impl Default for DsvireApiConfig {
    fn default() -> Self {
        Self {
            max_upload_bytes: 25 * 1_024 * 1_024,
            quota: OwnerQuota {
                max_active_jobs: 5,
                max_retained_bytes: 250 * 1_024 * 1_024,
            },
            orphan_grace: Duration::from_secs(24 * 60 * 60),
            metrics_token: None,
        }
    }
}

pub struct DsvireApiState {
    jwt_secret: String,
    store: Arc<JobStore>,
    blobs: BlobStore,
    config: DsvireApiConfig,
    reconcile: ReconcileReport,
    worker: Mutex<Option<WorkerHealth>>,
    #[cfg(test)]
    test_worker_ready: AtomicBool,
    updates: Mutex<Option<Arc<dyn JobUpdateSink>>>,
}

impl DsvireApiState {
    pub fn open(
        jwt_secret: String,
        database_path: PathBuf,
        blob_root: PathBuf,
        config: DsvireApiConfig,
    ) -> Result<Self, String> {
        if jwt_secret.trim().is_empty() {
            return Err("JWT secret is empty".into());
        }
        validate_config(&config)?;
        if let Some(parent) = database_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let store = Arc::new(JobStore::open(&database_path).map_err(|error| error.to_string())?);
        let blobs = BlobStore::open(blob_root).map_err(|error| error.to_string())?;
        let paths = store.blob_paths().map_err(|error| error.to_string())?;
        let reconcile = blobs
            .reconcile(&paths, config.orphan_grace, SystemTime::now())
            .map_err(|error| error.to_string())?;
        Ok(Self {
            jwt_secret,
            store,
            blobs,
            config,
            reconcile,
            worker: Mutex::new(None),
            #[cfg(test)]
            test_worker_ready: AtomicBool::new(false),
            updates: Mutex::new(None),
        })
    }

    pub fn job_store(&self) -> Arc<JobStore> {
        Arc::clone(&self.store)
    }

    pub fn blob_store(&self) -> BlobStore {
        self.blobs.clone()
    }

    pub fn attach_worker(&self, worker: WorkerHealth) {
        *self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(worker);
    }

    fn worker_ready(&self) -> bool {
        #[cfg(test)]
        if self.test_worker_ready.load(Ordering::Relaxed) {
            return true;
        }
        self.worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(WorkerHealth::is_ready)
    }

    #[cfg(test)]
    fn mark_worker_ready_for_test(&self) {
        self.test_worker_ready.store(true, Ordering::Relaxed);
    }

    pub fn attach_update_sink(&self, sink: Arc<dyn JobUpdateSink>) {
        *self
            .updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(sink);
    }

    fn publish_update(&self, owner: &str, job: &Job) {
        let sink = self
            .updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(sink) = sink {
            if let Err(error) = sink.publish(owner, &JobUpdate::from(job)) {
                tracing::error!(%error, job_id = %job.id, "could not publish DS-ViRe realtime update");
            }
        }
    }
}

pub fn dsvire_api_from_env() -> Option<Arc<DsvireApiState>> {
    let jwt_secret = std::env::var("TOKITO_AI_JWT_SECRET")
        .ok()
        .filter(|value| !value.trim().is_empty())?;
    let data_dir =
        PathBuf::from(std::env::var("TOKITO_AI_DATA_DIR").unwrap_or_else(|_| "data".into()));
    let defaults = DsvireApiConfig::default();
    let config = DsvireApiConfig {
        max_upload_bytes: env_i64(
            "TOKITO_AI_DSVIRE_MAX_UPLOAD_BYTES",
            defaults.max_upload_bytes as i64,
        )? as u64,
        quota: OwnerQuota {
            max_active_jobs: env_i64(
                "TOKITO_AI_DSVIRE_MAX_ACTIVE_JOBS",
                defaults.quota.max_active_jobs,
            )?,
            max_retained_bytes: env_i64(
                "TOKITO_AI_DSVIRE_MAX_RETAINED_BYTES",
                defaults.quota.max_retained_bytes,
            )?,
        },
        orphan_grace: Duration::from_secs(env_i64(
            "TOKITO_AI_DSVIRE_ORPHAN_GRACE_SECONDS",
            defaults.orphan_grace.as_secs() as i64,
        )? as u64),
        metrics_token: std::env::var("TOKITO_AI_DSVIRE_METRICS_TOKEN")
            .ok()
            .filter(|value| !value.trim().is_empty()),
    };
    match DsvireApiState::open(
        jwt_secret,
        data_dir.join("dsvire-jobs.sqlite3"),
        data_dir.join("dsvire-uploads"),
        config,
    ) {
        Ok(state) => {
            tracing::info!(
                max_upload_bytes = state.config.max_upload_bytes,
                max_active_jobs = state.config.quota.max_active_jobs,
                max_retained_bytes = state.config.quota.max_retained_bytes,
                removed_temporary = state.reconcile.removed_temporary,
                removed_orphaned = state.reconcile.removed_orphaned,
                missing_referenced = state.reconcile.missing_referenced,
                "DS-ViRe upload API initialized"
            );
            Some(Arc::new(state))
        }
        Err(error) => {
            tracing::warn!(%error, "DS-ViRe upload API disabled during initialization");
            None
        }
    }
}

pub fn routes(state: Option<Arc<DsvireApiState>>) -> Router {
    Router::new()
        .route("/v1/dsvire/health", get(health))
        .route("/v1/dsvire/metrics", get(metrics))
        .route("/v1/dsvire/jobs", post(upload).get(list_jobs))
        .route("/v1/dsvire/jobs/:job_id", get(get_job))
        .route("/v1/dsvire/jobs/:job_id/cancel", post(cancel_job))
        .route("/v1/dsvire/jobs/:job_id/source", delete(release_source))
        .layer(DefaultBodyLimit::max(
            ABSOLUTE_MAX_UPLOAD_BYTES as usize + MULTIPART_OVERHEAD_BYTES,
        ))
        .with_state(state)
}

async fn metrics(State(state): State<Option<Arc<DsvireApiState>>>, headers: HeaderMap) -> Response {
    let Some(state) = state else {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "dsvire_upload_unavailable")
            .into_response();
    };
    let Some(expected) = state.config.metrics_token.as_deref() else {
        return ApiError::new(StatusCode::NOT_FOUND, "not_found").into_response();
    };
    if !constant_time_bearer_matches(&headers, expected) {
        return ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    }
    let store = Arc::clone(&state.store);
    let queue = match tokio::task::spawn_blocking(move || store.queue_snapshot()).await {
        Ok(Ok(snapshot)) => snapshot,
        Ok(Err(error)) => {
            tracing::error!(%error, "DS-ViRe metrics could not read the job store");
            return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "metrics_unavailable")
                .into_response();
        }
        Err(error) => {
            tracing::error!(%error, "DS-ViRe metrics store task failed");
            return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "metrics_unavailable")
                .into_response();
        }
    };
    let worker = state
        .worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let snapshot = worker
        .as_ref()
        .map(WorkerHealth::snapshot)
        .unwrap_or_default();
    let now = unix_seconds();
    let oldest_age = queue
        .oldest_queued_created_at
        .map_or(0, |created| now.saturating_sub(created).max(0));
    let mut body = String::from(
        "# HELP tokito_dsvire_jobs Durable jobs by bounded status.\n\
# TYPE tokito_dsvire_jobs gauge\n",
    );
    for (status, value) in [
        ("queued", queue.queued),
        ("running", queue.running),
        ("succeeded", queue.succeeded),
        ("abstained", queue.abstained),
        ("failed", queue.failed),
        ("cancelled", queue.cancelled),
    ] {
        body.push_str(&format!(
            "tokito_dsvire_jobs{{status=\"{status}\"}} {value}\n"
        ));
    }
    body.push_str(&format!(
        "# HELP tokito_dsvire_retry_wait_jobs Queued jobs waiting for a retry.\n\
# TYPE tokito_dsvire_retry_wait_jobs gauge\n\
tokito_dsvire_retry_wait_jobs {}\n\
# HELP tokito_dsvire_oldest_queued_age_seconds Age of the oldest queued job.\n\
# TYPE tokito_dsvire_oldest_queued_age_seconds gauge\n\
tokito_dsvire_oldest_queued_age_seconds {oldest_age}\n",
        queue.retry_wait
    ));
    body.push_str(&format!(
        "# HELP tokito_dsvire_worker_ready Whether the configured worker pool is fully running.\n\
# TYPE tokito_dsvire_worker_ready gauge\n\
tokito_dsvire_worker_ready {}\n\
# HELP tokito_dsvire_running_workers Process-local running worker tasks.\n\
# TYPE tokito_dsvire_running_workers gauge\n\
tokito_dsvire_running_workers {}\n\
# HELP tokito_dsvire_active_worker_jobs Process-local jobs currently held by workers.\n\
# TYPE tokito_dsvire_active_worker_jobs gauge\n\
tokito_dsvire_active_worker_jobs {}\n\
# HELP tokito_dsvire_worker_error Whether the worker has a current bounded internal error.\n\
# TYPE tokito_dsvire_worker_error gauge\n\
tokito_dsvire_worker_error {}\n",
        u8::from(worker.as_ref().is_some_and(WorkerHealth::is_ready)),
        snapshot.running_workers,
        snapshot.active_jobs,
        u8::from(snapshot.last_error.is_some())
    ));
    body.push_str(
        "# HELP tokito_dsvire_worker_events_total Process-local worker lifecycle events.\n\
# TYPE tokito_dsvire_worker_events_total counter\n",
    );
    for (name, value) in [
        ("attempts", snapshot.attempts_total),
        ("retries", snapshot.retries_total),
        ("succeeded", snapshot.succeeded_total),
        ("abstained", snapshot.abstained_total),
        ("failed", snapshot.failed_total),
        ("cancelled", snapshot.cancelled_total),
        ("lease_lost", snapshot.lease_lost_total),
    ] {
        body.push_str(&format!(
            "tokito_dsvire_worker_events_total{{event=\"{name}\"}} {value}\n"
        ));
    }
    body.push_str(
        "# HELP tokito_dsvire_stage_duration_milliseconds_total Process-local cumulative completed stage duration.\n\
# TYPE tokito_dsvire_stage_duration_milliseconds_total counter\n\
# HELP tokito_dsvire_stage_completions_total Process-local completed stage operations.\n\
# TYPE tokito_dsvire_stage_completions_total counter\n",
    );
    for (index, stage) in WORKER_STAGES.iter().enumerate() {
        body.push_str(&format!(
            "tokito_dsvire_stage_duration_milliseconds_total{{stage=\"{stage}\"}} {}\n\
tokito_dsvire_stage_completions_total{{stage=\"{stage}\"}} {}\n",
            snapshot.stage_duration_milliseconds[index], snapshot.stage_completions[index]
        ));
    }
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    response
}

fn constant_time_bearer_matches(headers: &HeaderMap, expected: &str) -> bool {
    let Some(actual) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return false;
    };
    if actual.len() != expected.len() {
        return false;
    }
    actual
        .as_bytes()
        .iter()
        .zip(expected.as_bytes())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str) -> Self {
        Self { status, code }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "status": self.code }))).into_response()
    }
}

#[derive(Serialize)]
struct HealthBody {
    status: &'static str,
    ready: bool,
    max_upload_bytes: u64,
    max_active_jobs_per_user: i64,
    max_retained_bytes_per_user: i64,
    startup_removed_temporary: usize,
    startup_removed_orphaned: usize,
    missing_referenced_blobs: usize,
    worker_ready: bool,
    running_workers: usize,
    active_jobs: usize,
    worker_has_error: bool,
    job_store_ready: bool,
}

async fn health(State(state): State<Option<Arc<DsvireApiState>>>) -> Response {
    let Some(state) = state else {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "dsvire_upload_unavailable")
            .into_response();
    };
    let worker = state
        .worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let worker_snapshot = worker
        .as_ref()
        .map(WorkerHealth::snapshot)
        .unwrap_or_default();
    let worker_ready = worker.as_ref().is_some_and(WorkerHealth::is_ready);
    let (job_store_ready, missing_referenced) = match state.store.blob_paths() {
        Ok(paths) => (true, state.blobs.count_missing(&paths)),
        Err(error) => {
            tracing::error!(%error, "DS-ViRe health could not read the job store");
            (false, state.reconcile.missing_referenced)
        }
    };
    let ready = job_store_ready && missing_referenced == 0 && worker_ready;
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(HealthBody {
            status: if ready { "ready" } else { "degraded" },
            ready,
            max_upload_bytes: state.config.max_upload_bytes,
            max_active_jobs_per_user: state.config.quota.max_active_jobs,
            max_retained_bytes_per_user: state.config.quota.max_retained_bytes,
            startup_removed_temporary: state.reconcile.removed_temporary,
            startup_removed_orphaned: state.reconcile.removed_orphaned,
            missing_referenced_blobs: missing_referenced,
            worker_ready,
            running_workers: worker_snapshot.running_workers,
            active_jobs: worker_snapshot.active_jobs,
            worker_has_error: worker_snapshot.last_error.is_some(),
            job_store_ready,
        }),
    )
        .into_response()
}

#[derive(Default)]
struct UploadFields {
    project_id: Option<String>,
    design_id: Option<String>,
    manufacturer: Option<String>,
    mpn: Option<String>,
    package: Option<String>,
    datasheet_url: Option<String>,
    saw_datasheet: bool,
}

struct UploadMetadata {
    project_id: String,
    design_id: String,
    manufacturer: String,
    mpn: String,
    package: String,
    datasheet_url: Option<String>,
}

impl UploadFields {
    fn finish(self) -> Result<UploadMetadata, ApiError> {
        let required = |value: Option<String>| {
            value
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "missing_field"))
        };
        Ok(UploadMetadata {
            project_id: required(self.project_id)?,
            design_id: required(self.design_id)?,
            manufacturer: required(self.manufacturer)?,
            mpn: required(self.mpn)?,
            package: required(self.package)?,
            datasheet_url: self.datasheet_url,
        })
    }
}

async fn upload(
    State(state): State<Option<Arc<DsvireApiState>>>,
    headers: HeaderMap,
    multipart: Result<Multipart, MultipartRejection>,
) -> Response {
    let Some(state) = state else {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "dsvire_upload_unavailable")
            .into_response();
    };
    let owner = match authenticate(&state, &headers) {
        Ok(owner) => owner,
        Err(error) => return error.into_response(),
    };
    if !state.worker_ready() {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "dsvire_worker_unavailable")
            .into_response();
    }
    let started = Instant::now();
    let idempotency_key = match required_header(&headers, "idempotency-key", 8, 128) {
        Ok(value) => value,
        Err(error) => return error.into_response(),
    };
    let trace = headers
        .get(TRACEPARENT_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(TraceContext::parse)
        .unwrap_or_else(TraceContext::generate);
    let mut multipart = match multipart {
        Ok(multipart) => multipart,
        Err(_) => {
            return ApiError::new(StatusCode::BAD_REQUEST, "invalid_multipart").into_response()
        }
    };
    let job_id = format!("dsv_{}", uuid::Uuid::new_v4().simple());
    let mut staged = match state.blobs.stage(&job_id).await {
        Ok(staged) => staged,
        Err(error) => {
            tracing::error!(%error, "could not create DS-ViRe upload staging file");
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
                .into_response();
        }
    };
    let parsed = parse_upload(&mut multipart, &mut staged, state.config.max_upload_bytes).await;
    let (fields, source_bytes, source_sha256) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => {
            state.blobs.remove_temporary(&staged).await;
            return error.into_response();
        }
    };
    let blob_path = match state.blobs.publish(staged).await {
        Ok(path) => path,
        Err(error) => {
            tracing::error!(%error, "could not publish DS-ViRe upload blob");
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
                .into_response();
        }
    };
    let now = unix_seconds();
    let new = NewJob {
        id: job_id,
        trace,
        owner_email: owner,
        project_id: fields.project_id,
        design_id: fields.design_id,
        manufacturer: fields.manufacturer,
        mpn: fields.mpn,
        package: fields.package,
        datasheet_url: fields.datasheet_url,
        source_sha256,
        source_bytes,
        blob_path: blob_path.clone(),
        idempotency_key,
        max_attempts: 5,
        now,
    };
    let store = Arc::clone(&state.store);
    let quota = state.config.quota;
    let result = tokio::task::spawn_blocking(move || store.enqueue_with_quota(&new, quota)).await;
    match flatten_store(result) {
        Ok(EnqueueOutcome::Created(job)) => {
            state.publish_update(&job.owner_email, &job);
            tracing::info!(
                job_id = %job.id,
                trace_id = %job.trace.trace_id(),
                source_bytes = job.source_bytes,
                elapsed_ms = started.elapsed().as_millis() as u64,
                outcome = "created",
                "DS-ViRe upload admitted"
            );
            traced_response(StatusCode::CREATED, &job)
        }
        Ok(EnqueueOutcome::Existing(job)) => {
            state.publish_update(&job.owner_email, &job);
            state.blobs.remove_relative(&blob_path).await;
            tracing::info!(
                job_id = %job.id,
                trace_id = %job.trace.trace_id(),
                source_bytes = job.source_bytes,
                elapsed_ms = started.elapsed().as_millis() as u64,
                outcome = "idempotent_replay",
                "DS-ViRe upload admitted"
            );
            traced_response(StatusCode::OK, &job)
        }
        Err(error) => {
            state.blobs.remove_relative(&blob_path).await;
            tracing::warn!(
                elapsed_ms = started.elapsed().as_millis() as u64,
                error = %error,
                "DS-ViRe upload rejected after storage"
            );
            map_store_error(error).into_response()
        }
    }
}

fn traced_response(status: StatusCode, job: &Job) -> Response {
    let mut response = (status, Json(job_response(job))).into_response();
    response.headers_mut().insert(
        TRACEPARENT_HEADER,
        HeaderValue::from_str(job.trace.as_str()).expect("validated traceparent is a header value"),
    );
    response
}

async fn parse_upload(
    multipart: &mut Multipart,
    staged: &mut StagedBlob,
    max_upload_bytes: u64,
) -> Result<(UploadMetadata, i64, String), ApiError> {
    let mut fields = UploadFields::default();
    let mut hasher = Sha256::new();
    let mut head = Vec::with_capacity(1_024);
    let mut tail = Vec::with_capacity(2_048);
    let mut source_bytes = 0_u64;

    while let Some(mut field) = multipart.next_field().await.map_err(map_multipart_error)? {
        let name = field
            .name()
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "unnamed_field"))?
            .to_string();
        if name == "datasheet" {
            if fields.saw_datasheet {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, "duplicate_field"));
            }
            fields.saw_datasheet = true;
            if let Some(content_type) = field.content_type() {
                if content_type != "application/pdf" && content_type != "application/octet-stream" {
                    return Err(ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not_pdf"));
                }
            }
            while let Some(chunk) = field.chunk().await.map_err(map_multipart_error)? {
                source_bytes = source_bytes
                    .checked_add(chunk.len() as u64)
                    .ok_or_else(|| {
                        ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large")
                    })?;
                if source_bytes > max_upload_bytes {
                    return Err(ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "upload_too_large",
                    ));
                }
                hasher.update(&chunk);
                if head.len() < 1_024 {
                    let remaining = 1_024 - head.len();
                    head.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
                }
                tail.extend_from_slice(&chunk);
                if tail.len() > 2_048 {
                    tail.drain(..tail.len() - 2_048);
                }
                staged.file.write_all(&chunk).await.map_err(|error| {
                    tracing::error!(%error, "could not write DS-ViRe upload chunk");
                    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
                })?;
            }
        } else {
            let value = read_text_field(&mut field).await?;
            match name.as_str() {
                "project_id" => set_once(&mut fields.project_id, value)?,
                "design_id" => set_once(&mut fields.design_id, value)?,
                "manufacturer" => set_once(&mut fields.manufacturer, value)?,
                "mpn" => set_once(&mut fields.mpn, value)?,
                "package" => set_once(&mut fields.package, value)?,
                "datasheet_url" => set_once(&mut fields.datasheet_url, value)?,
                _ => return Err(ApiError::new(StatusCode::BAD_REQUEST, "unknown_field")),
            }
        }
    }
    if !fields.saw_datasheet || source_bytes == 0 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "missing_datasheet"));
    }
    if !contains_bytes(&head, b"%PDF-") || !contains_bytes(&tail, b"%%EOF") {
        return Err(ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not_pdf"));
    }
    let digest = format!("{:x}", hasher.finalize());
    let source_bytes = i64::try_from(source_bytes)
        .map_err(|_| ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large"))?;
    Ok((fields.finish()?, source_bytes, digest))
}

async fn read_text_field(
    field: &mut axum::extract::multipart::Field<'_>,
) -> Result<String, ApiError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(map_multipart_error)? {
        if bytes.len().saturating_add(chunk.len()) > MAX_TEXT_FIELD_BYTES {
            return Err(ApiError::new(StatusCode::BAD_REQUEST, "field_too_large"));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes)
        .map(|value| value.trim().to_string())
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_field_encoding"))
}

fn set_once(slot: &mut Option<String>, value: String) -> Result<(), ApiError> {
    if slot.replace(value).is_some() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "duplicate_field"));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    project_id: Option<String>,
    design_id: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

async fn list_jobs(
    State(state): State<Option<Arc<DsvireApiState>>>,
    headers: HeaderMap,
    Query(query): Query<ListQuery>,
) -> Response {
    let Some(state) = state else {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "dsvire_upload_unavailable")
            .into_response();
    };
    let owner = match authenticate(&state, &headers) {
        Ok(owner) => owner,
        Err(error) => return error.into_response(),
    };
    let cursor = match query.cursor.as_deref().map(decode_cursor).transpose() {
        Ok(cursor) => cursor,
        Err(error) => return error.into_response(),
    };
    let scope = JobScope {
        project_id: query.project_id,
        design_id: query.design_id,
    };
    let store = Arc::clone(&state.store);
    let limit = query.limit.unwrap_or(20);
    let result =
        tokio::task::spawn_blocking(move || store.list(&owner, &scope, cursor.as_ref(), limit))
            .await;
    match flatten_store(result) {
        Ok(page) => {
            let next_cursor = page.next_cursor.as_ref().and_then(encode_cursor);
            Json(json!({
                "jobs": page.jobs.iter().map(job_response).collect::<Vec<_>>(),
                "next_cursor": next_cursor,
            }))
            .into_response()
        }
        Err(error) => map_store_error(error).into_response(),
    }
}

async fn get_job(
    State(state): State<Option<Arc<DsvireApiState>>>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> Response {
    let Some(state) = state else {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "dsvire_upload_unavailable")
            .into_response();
    };
    let owner = match authenticate(&state, &headers) {
        Ok(owner) => owner,
        Err(error) => return error.into_response(),
    };
    let store = Arc::clone(&state.store);
    let result = tokio::task::spawn_blocking(move || store.get(&owner, &job_id)).await;
    match flatten_store(result) {
        Ok(Some(job)) => Json(job_response(&job)).into_response(),
        Ok(None) => ApiError::new(StatusCode::NOT_FOUND, "not_found").into_response(),
        Err(error) => map_store_error(error).into_response(),
    }
}

async fn cancel_job(
    State(state): State<Option<Arc<DsvireApiState>>>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> Response {
    let Some(state) = state else {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "dsvire_upload_unavailable")
            .into_response();
    };
    let owner = match authenticate(&state, &headers) {
        Ok(owner) => owner,
        Err(error) => return error.into_response(),
    };
    let store = Arc::clone(&state.store);
    let owner_for_cancel = owner.clone();
    let job_id_for_cancel = job_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        store.cancel(&owner_for_cancel, &job_id_for_cancel, unix_seconds())
    })
    .await;
    match flatten_store(result) {
        Ok(job) if job.status.is_terminal() => {
            match release_and_read(&state, &owner, &job_id).await {
                Ok(job) => {
                    state.publish_update(&owner, &job);
                    Json(job_response(&job)).into_response()
                }
                Err(error) => map_store_error(error).into_response(),
            }
        }
        Ok(job) => {
            state.publish_update(&owner, &job);
            Json(job_response(&job)).into_response()
        }
        Err(error) => map_store_error(error).into_response(),
    }
}

async fn release_source(
    State(state): State<Option<Arc<DsvireApiState>>>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> Response {
    let Some(state) = state else {
        return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "dsvire_upload_unavailable")
            .into_response();
    };
    let owner = match authenticate(&state, &headers) {
        Ok(owner) => owner,
        Err(error) => return error.into_response(),
    };
    match release_and_read(&state, &owner, &job_id).await {
        Ok(job) => {
            tracing::info!(job_id = %job.id, "DS-ViRe source blob released");
            Json(job_response(&job)).into_response()
        }
        Err(error) => map_store_error(error).into_response(),
    }
}

async fn release_and_read(
    state: &Arc<DsvireApiState>,
    owner: &str,
    job_id: &str,
) -> Result<Job, StoreError> {
    let store = Arc::clone(&state.store);
    let owner_owned = owner.to_string();
    let job_id_owned = job_id.to_string();
    let release = tokio::task::spawn_blocking(move || {
        store.release_blob(&owner_owned, &job_id_owned, unix_seconds())
    })
    .await;
    if let Some(path) = flatten_store(release)? {
        state.blobs.remove_relative(&path).await;
    }
    let store = Arc::clone(&state.store);
    let owner_owned = owner.to_string();
    let job_id_owned = job_id.to_string();
    let read = tokio::task::spawn_blocking(move || store.get(&owner_owned, &job_id_owned)).await;
    flatten_store(read)?.ok_or(StoreError::NotFound)
}

#[derive(Serialize)]
struct JobResponse<'a> {
    id: &'a str,
    trace_id: &'a str,
    project_id: &'a str,
    design_id: &'a str,
    manufacturer: &'a str,
    mpn: &'a str,
    package: &'a str,
    datasheet_url: Option<&'a str>,
    source_sha256: &'a str,
    source_bytes: i64,
    status: JobStatus,
    stage: &'a str,
    attempt_count: i64,
    max_attempts: i64,
    cancel_requested: bool,
    evidence_json: Option<&'a str>,
    revision_id: Option<&'a str>,
    error_code: Option<&'a str>,
    error_detail: Option<&'a str>,
    created_at: i64,
    updated_at: i64,
    completed_at: Option<i64>,
    source_retained: bool,
}

fn job_response(job: &Job) -> JobResponse<'_> {
    JobResponse {
        id: &job.id,
        trace_id: job.trace.trace_id(),
        project_id: &job.project_id,
        design_id: &job.design_id,
        manufacturer: &job.manufacturer,
        mpn: &job.mpn,
        package: &job.package,
        datasheet_url: job.datasheet_url.as_deref(),
        source_sha256: &job.source_sha256,
        source_bytes: job.source_bytes,
        status: job.status,
        stage: &job.stage,
        attempt_count: job.attempt_count,
        max_attempts: job.max_attempts,
        cancel_requested: job.cancel_requested,
        evidence_json: job.evidence_json.as_deref(),
        revision_id: job.revision_id.as_deref(),
        error_code: job.error_code.as_deref(),
        error_detail: job.error_detail.as_deref(),
        created_at: job.created_at,
        updated_at: job.updated_at,
        completed_at: job.completed_at,
        source_retained: job.blob_released_at.is_none(),
    }
}

fn authenticate(state: &DsvireApiState, headers: &HeaderMap) -> Result<String, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"))?;
    validate_token(&state.jwt_secret, token)
        .map(|claims| claims.sub)
        .map_err(|_| ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized"))
}

fn required_header(
    headers: &HeaderMap,
    name: &'static str,
    minimum: usize,
    maximum: usize,
) -> Result<String, ApiError> {
    let value = headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| (minimum..=maximum).contains(&value.len()))
        .filter(|value| !value.chars().any(char::is_control))
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid_idempotency_key"))?;
    Ok(value.to_string())
}

fn map_store_error(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound => ApiError::new(StatusCode::NOT_FOUND, "not_found"),
        StoreError::IdempotencyConflict => {
            ApiError::new(StatusCode::CONFLICT, "idempotency_conflict")
        }
        StoreError::QuotaExceeded(QuotaKind::ActiveJobs) => {
            ApiError::new(StatusCode::TOO_MANY_REQUESTS, "active_job_quota_exceeded")
        }
        StoreError::QuotaExceeded(QuotaKind::RetainedBytes) => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "retained_byte_quota_exceeded",
        ),
        StoreError::InvalidInput(_) => ApiError::new(StatusCode::BAD_REQUEST, "invalid_request"),
        StoreError::IllegalTransition(_) | StoreError::LeaseLost => {
            ApiError::new(StatusCode::CONFLICT, "job_conflict")
        }
        StoreError::Sqlite(error) => {
            tracing::error!(%error, "DS-ViRe job database error");
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
        StoreError::LockUnavailable => {
            tracing::error!("DS-ViRe job database lock unavailable");
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "error")
        }
    }
}

fn flatten_store<T>(
    result: Result<Result<T, StoreError>, tokio::task::JoinError>,
) -> Result<T, StoreError> {
    match result {
        Ok(inner) => inner,
        Err(error) => {
            tracing::error!(%error, "DS-ViRe blocking store task failed");
            Err(StoreError::LockUnavailable)
        }
    }
}

fn map_multipart_error(error: MultipartError) -> ApiError {
    tracing::debug!(%error, "invalid DS-ViRe multipart upload");
    match error.status() {
        StatusCode::PAYLOAD_TOO_LARGE => {
            ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "upload_too_large")
        }
        StatusCode::BAD_REQUEST => ApiError::new(StatusCode::BAD_REQUEST, "invalid_multipart"),
        _ => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "upload_read_error"),
    }
}

fn encode_cursor(cursor: &ListCursor) -> Option<String> {
    serde_json::to_vec(cursor)
        .ok()
        .map(|bytes| URL_SAFE_NO_PAD.encode(bytes))
}

fn decode_cursor(encoded: &str) -> Result<ListCursor, ApiError> {
    if encoded.is_empty() || encoded.len() > MAX_CURSOR_BYTES {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_cursor"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_cursor"))?;
    serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "invalid_cursor"))
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn validate_config(config: &DsvireApiConfig) -> Result<(), String> {
    if config.max_upload_bytes == 0 || config.max_upload_bytes > ABSOLUTE_MAX_UPLOAD_BYTES {
        return Err(format!(
            "max upload bytes must be between 1 and {ABSOLUTE_MAX_UPLOAD_BYTES}"
        ));
    }
    if config.quota.max_active_jobs <= 0 || config.quota.max_retained_bytes <= 0 {
        return Err("DS-ViRe quotas must be positive".into());
    }
    if config.orphan_grace.is_zero() {
        return Err("orphan grace must be positive".into());
    }
    if config
        .metrics_token
        .as_ref()
        .is_some_and(|token| token.len() < 32 || token.len() > 512)
    {
        return Err("DS-ViRe metrics token must contain 32..=512 bytes".into());
    }
    Ok(())
}

fn env_i64(name: &'static str, default: i64) -> Option<i64> {
    match std::env::var(name) {
        Ok(value) => match value.parse::<i64>() {
            Ok(value) if value > 0 => Some(value),
            _ => {
                tracing::warn!(
                    name,
                    "DS-ViRe upload API disabled: invalid positive integer"
                );
                None
            }
        },
        Err(std::env::VarError::NotPresent) => Some(default),
        Err(error) => {
            tracing::warn!(%error, name, "DS-ViRe upload API disabled: invalid environment value");
            None
        }
    }
}

fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use serde_json::Value;
    use tokito_ai_auth::issue_token;
    use tower::ServiceExt;

    const PDF: &[u8] = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n";

    struct TestContext {
        _directory: tempfile::TempDir,
        state: Arc<DsvireApiState>,
        blob_root: PathBuf,
    }

    fn context(config: DsvireApiConfig) -> TestContext {
        let context = context_without_worker(config);
        context.state.mark_worker_ready_for_test();
        context
    }

    fn context_without_worker(config: DsvireApiConfig) -> TestContext {
        let directory = tempfile::tempdir().unwrap();
        let blob_root = directory.path().join("uploads");
        let state = Arc::new(
            DsvireApiState::open(
                "test-secret".into(),
                directory.path().join("jobs.sqlite3"),
                blob_root.clone(),
                config,
            )
            .unwrap(),
        );
        TestContext {
            _directory: directory,
            state,
            blob_root,
        }
    }

    fn token(email: &str) -> String {
        issue_token("test-secret", email, "free", unix_seconds()).unwrap()
    }

    fn multipart_body(pdf: &[u8], project_id: &str) -> (String, Vec<u8>) {
        let boundary = "tokito-dsvire-boundary";
        let mut body = Vec::new();
        for (name, value) in [
            ("project_id", project_id),
            ("design_id", "design-1"),
            ("manufacturer", "Texas Instruments"),
            ("mpn", "TPS5430DDAR"),
            ("package", "SO-PowerPAD-8"),
        ] {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"datasheet\"; filename=\"part.pdf\"\r\nContent-Type: application/pdf\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(pdf);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        (boundary.into(), body)
    }

    fn upload_request(
        email: &str,
        key: &str,
        pdf: &[u8],
        project_id: &str,
    ) -> axum::http::Request<Body> {
        upload_request_with_trace(email, key, pdf, project_id, None)
    }

    fn upload_request_with_trace(
        email: &str,
        key: &str,
        pdf: &[u8],
        project_id: &str,
        traceparent: Option<&str>,
    ) -> axum::http::Request<Body> {
        let (boundary, body) = multipart_body(pdf, project_id);
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/dsvire/jobs")
            .header(header::AUTHORIZATION, format!("Bearer {}", token(email)))
            .header("idempotency-key", key)
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            );
        if let Some(traceparent) = traceparent {
            request = request.header(TRACEPARENT_HEADER, traceparent);
        }
        request.body(Body::from(body)).unwrap()
    }

    fn get_request(email: &str, uri: &str) -> axum::http::Request<Body> {
        axum::http::Request::builder()
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {}", token(email)))
            .body(Body::empty())
            .unwrap()
    }

    async fn response_json(response: Response) -> Value {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn unavailable_and_unauthenticated_requests_fail_closed() {
        let unavailable = routes(None)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/dsvire/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response_json(unavailable).await["status"],
            "dsvire_upload_unavailable"
        );

        let context = context_without_worker(DsvireApiConfig::default());
        let degraded = routes(Some(Arc::clone(&context.state)))
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/dsvire/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(degraded.status(), StatusCode::SERVICE_UNAVAILABLE);
        let degraded = response_json(degraded).await;
        assert_eq!(degraded["status"], "degraded");
        assert_eq!(degraded["worker_ready"], false);
        assert_eq!(degraded["running_workers"], 0);

        let (boundary, body) = multipart_body(PDF, "project-1");
        let unauthorized = routes(Some(context.state))
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/v1/dsvire/jobs")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .header("idempotency-key", "request-0001")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response_json(unauthorized).await["status"], "unauthorized");

        let context = context_without_worker(DsvireApiConfig::default());
        let unavailable = routes(Some(context.state))
            .oneshot(upload_request(
                "a@example.com",
                "request-0001",
                PDF,
                "project-1",
            ))
            .await
            .unwrap();
        assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response_json(unavailable).await["status"],
            "dsvire_worker_unavailable"
        );
        assert_eq!(
            std::fs::read_dir(context.blob_root.join("objects"))
                .unwrap()
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn upload_get_list_and_cancel_are_tenant_scoped_and_redacted() {
        let context = context(DsvireApiConfig::default());
        let app = routes(Some(Arc::clone(&context.state)));
        let created = app
            .clone()
            .oneshot(upload_request(
                "a@example.com",
                "request-0001",
                PDF,
                "project-1",
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let returned_trace = created.headers()[TRACEPARENT_HEADER].to_str().unwrap();
        assert!(TraceContext::parse(returned_trace).is_some());
        let created = response_json(created).await;
        let id = created["id"].as_str().unwrap();
        assert_eq!(created["status"], "queued");
        assert!(created.get("owner_email").is_none());
        assert!(created.get("blob_path").is_none());
        assert!(created.get("idempotency_key").is_none());
        assert_eq!(
            std::fs::read_dir(context.blob_root.join("objects"))
                .unwrap()
                .count(),
            1
        );

        let hidden = app
            .clone()
            .oneshot(get_request(
                "b@example.com",
                &format!("/v1/dsvire/jobs/{id}"),
            ))
            .await
            .unwrap();
        assert_eq!(hidden.status(), StatusCode::NOT_FOUND);

        let listed = app
            .clone()
            .oneshot(get_request(
                "a@example.com",
                "/v1/dsvire/jobs?project_id=project-1&design_id=design-1",
            ))
            .await
            .unwrap();
        let listed = response_json(listed).await;
        assert_eq!(listed["jobs"].as_array().unwrap().len(), 1);
        assert_eq!(listed["jobs"][0]["id"], id);

        let cancelled = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri(format!("/v1/dsvire/jobs/{id}/cancel"))
                    .header(
                        header::AUTHORIZATION,
                        format!("Bearer {}", token("a@example.com")),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let cancelled = response_json(cancelled).await;
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(cancelled["source_retained"], false);
        assert_eq!(
            std::fs::read_dir(context.blob_root.join("objects"))
                .unwrap()
                .count(),
            0
        );
    }

    #[tokio::test]
    async fn metrics_are_opt_in_token_protected_and_identifier_free() {
        let context = context(DsvireApiConfig {
            metrics_token: Some("metrics-secret-at-least-thirty-two-bytes".into()),
            ..DsvireApiConfig::default()
        });
        let app = routes(Some(Arc::clone(&context.state)));
        let created = app
            .clone()
            .oneshot(upload_request(
                "private@example.com",
                "request-0001",
                PDF,
                "sensitive-project",
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);

        let unauthorized = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/dsvire/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/dsvire/metrics")
                    .header(
                        header::AUTHORIZATION,
                        "Bearer metrics-secret-at-least-thirty-two-bytes",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; version=0.0.4; charset=utf-8"
        );
        let body = String::from_utf8(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(body.contains("tokito_dsvire_jobs{status=\"queued\"} 1"));
        assert!(body.contains("tokito_dsvire_worker_events_total{event=\"attempts\"} 0"));
        assert!(body.contains("tokito_dsvire_worker_ready 0"));
        assert!(body.contains("tokito_dsvire_running_workers 0"));
        assert!(body.contains("tokito_dsvire_active_worker_jobs 0"));
        assert!(body.contains("tokito_dsvire_worker_error 0"));
        for private in [
            "private@example.com",
            "sensitive-project",
            "TPS5430DDAR",
            "request-0001",
        ] {
            assert!(!body.contains(private));
        }
    }

    #[tokio::test]
    async fn metrics_are_not_discoverable_when_no_token_is_configured() {
        let context = context(DsvireApiConfig::default());
        let response = routes(Some(context.state))
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/dsvire/metrics")
                    .header(header::AUTHORIZATION, "Bearer any-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn idempotency_detects_payload_conflicts_and_cleans_duplicate_blobs() {
        let context = context(DsvireApiConfig::default());
        let app = routes(Some(context.state));
        let first = app
            .clone()
            .oneshot(upload_request_with_trace(
                "a@example.com",
                "request-0001",
                PDF,
                "project-1",
                Some("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"),
            ))
            .await
            .unwrap();
        let accepted_trace = first.headers()[TRACEPARENT_HEADER].clone();
        let first = response_json(first).await;
        let duplicate = app
            .clone()
            .oneshot(upload_request_with_trace(
                "a@example.com",
                "request-0001",
                PDF,
                "project-1",
                Some("not-a-traceparent"),
            ))
            .await
            .unwrap();
        assert_eq!(duplicate.status(), StatusCode::OK);
        assert_eq!(duplicate.headers()[TRACEPARENT_HEADER], accepted_trace);
        assert_eq!(response_json(duplicate).await["id"], first["id"]);

        let changed_pdf = b"%PDF-1.7\nchanged\n%%EOF\n";
        let conflict = app
            .oneshot(upload_request(
                "a@example.com",
                "request-0001",
                changed_pdf,
                "project-1",
            ))
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);
        assert_eq!(
            response_json(conflict).await["status"],
            "idempotency_conflict"
        );
        assert_eq!(
            std::fs::read_dir(context.blob_root.join("objects"))
                .unwrap()
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn malformed_oversized_and_quota_exceeding_uploads_leave_no_objects() {
        let config = DsvireApiConfig {
            max_upload_bytes: PDF.len() as u64,
            quota: OwnerQuota {
                max_active_jobs: 1,
                ..DsvireApiConfig::default().quota
            },
            ..DsvireApiConfig::default()
        };
        let context = context(config);
        let app = routes(Some(context.state));

        let invalid = app
            .clone()
            .oneshot(upload_request(
                "a@example.com",
                "request-0001",
                b"not a pdf",
                "project-1",
            ))
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        let mut oversized_pdf = PDF.to_vec();
        oversized_pdf.extend_from_slice(b"extra");
        let oversized = app
            .clone()
            .oneshot(upload_request(
                "a@example.com",
                "request-0002",
                &oversized_pdf,
                "project-1",
            ))
            .await
            .unwrap();
        assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let accepted = app
            .clone()
            .oneshot(upload_request(
                "a@example.com",
                "request-0003",
                PDF,
                "project-1",
            ))
            .await
            .unwrap();
        assert_eq!(accepted.status(), StatusCode::CREATED);
        let quota = app
            .oneshot(upload_request(
                "a@example.com",
                "request-0004",
                PDF,
                "project-1",
            ))
            .await
            .unwrap();
        assert_eq!(quota.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            response_json(quota).await["status"],
            "active_job_quota_exceeded"
        );
        assert_eq!(
            std::fs::read_dir(context.blob_root.join("objects"))
                .unwrap()
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn keyset_cursor_pages_without_duplicates_and_rejects_tampering() {
        let context = context(DsvireApiConfig {
            quota: OwnerQuota {
                max_active_jobs: 5,
                ..DsvireApiConfig::default().quota
            },
            ..DsvireApiConfig::default()
        });
        let app = routes(Some(context.state));
        for sequence in 1..=3 {
            let response = app
                .clone()
                .oneshot(upload_request(
                    "a@example.com",
                    &format!("request-{sequence:04}"),
                    PDF,
                    "project-1",
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
        }
        let first = app
            .clone()
            .oneshot(get_request("a@example.com", "/v1/dsvire/jobs?limit=2"))
            .await
            .unwrap();
        let first = response_json(first).await;
        let cursor = first["next_cursor"].as_str().unwrap();
        let second = app
            .clone()
            .oneshot(get_request(
                "a@example.com",
                &format!("/v1/dsvire/jobs?limit=2&cursor={cursor}"),
            ))
            .await
            .unwrap();
        let second = response_json(second).await;
        assert_eq!(first["jobs"].as_array().unwrap().len(), 2);
        assert_eq!(second["jobs"].as_array().unwrap().len(), 1);
        assert_ne!(first["jobs"][0]["id"], second["jobs"][0]["id"]);
        assert_ne!(first["jobs"][1]["id"], second["jobs"][0]["id"]);

        let bad = app
            .oneshot(get_request(
                "a@example.com",
                "/v1/dsvire/jobs?cursor=not-base64!",
            ))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        assert_eq!(response_json(bad).await["status"], "invalid_cursor");
    }
}
