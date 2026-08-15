//! Leased, restart-safe DS-ViRe retrieval, extraction, and publication workers.

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use futures_util::StreamExt;
use reqwest::StatusCode;
use tokio::task::JoinHandle;
use tokio_util::io::ReaderStream;
use tokio_util::sync::CancellationToken;
use tokito_ai_catalog_ingestion::publish::{prepare, PublishError};
use tokito_ai_catalog_ingestion::store::{GeneratedStore, InsertOutcome};
use tokito_ai_dsvire_jobs::MAX_EVIDENCE_BYTES as STORE_MAX_EVIDENCE_BYTES;
use tokito_ai_dsvire_jobs::{
    Job, JobStore, JobUpdate, JobUpdateSink, Lease, LeaseHeartbeat, StoreError, TerminalOutcome,
};
use tokito_ai_dsvire_storage::{BlobStore, VerifiedBlob};
use tokito_ai_symbol_extractor::{
    AnthropicClient, AnthropicConfig, ApiError as AnthropicError, CropError, ExtractError,
    Extractor, FileCropStore, SpecOverrides, DEFAULT_MAX_TOKENS, DEFAULT_MODEL,
};
use tokito_catalog::{EvidenceBundle, PipelineError};
use uuid::Uuid;

const MIN_LEASE_SECONDS: u64 = 15;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} must be set when the DS-ViRe worker is enabled")]
    Missing(&'static str),
    #[error("{name} must be an integer in {minimum}..={maximum}")]
    Integer {
        name: &'static str,
        minimum: u64,
        maximum: u64,
    },
    #[error("{0} must be a boolean (true/false, 1/0, yes/no, or on/off)")]
    Boolean(&'static str),
    #[error("could not build the DS-ViRe HTTP client: {0}")]
    Http(#[from] reqwest::Error),
    #[error("could not build the extraction client: {0}")]
    Extractor(#[from] AnthropicError),
    #[error("invalid DS-ViRe worker configuration: {0}")]
    Invalid(&'static str),
}

#[derive(Debug, Clone)]
pub struct WorkerConfig {
    pub dsvire_url: String,
    pub service_token: String,
    pub crop_root: PathBuf,
    pub extractor_api_key: String,
    pub extractor_base_url: String,
    pub extractor_model: String,
    pub extractor_max_tokens: u32,
    pub request_timeout: Duration,
    pub pool_size: usize,
    pub lease_duration: Duration,
    pub heartbeat_interval: Duration,
    pub poll_interval: Duration,
    pub retry_base: Duration,
    pub retry_max: Duration,
    pub max_source_bytes: u64,
    pub max_evidence_bytes: usize,
    pub retain_sources: bool,
}

impl WorkerConfig {
    /// Returns `None` only when no worker-specific setting is present. A partial
    /// configuration is rejected so an enabled upload API cannot silently grow
    /// a queue with no consumer.
    pub fn from_env() -> Result<Option<Self>, ConfigError> {
        let explicitly_enabled = match env_bool_opt("TOKITO_AI_DSVIRE_WORKER_ENABLED")? {
            Some(false) => return Ok(None),
            Some(true) => true,
            None => false,
        };
        let url = nonempty_env("TOKITO_AI_DSVIRE_URL");
        let token = nonempty_env("TOKITO_AI_DSVIRE_SERVICE_TOKEN");
        let extractor_key = nonempty_env("TOKITO_AI_EXTRACTOR_API_KEY")
            .or_else(|| nonempty_env("ANTHROPIC_API_KEY"));
        let crop_root = nonempty_env("TOKITO_DSVIRE_CROP_ROOT");
        if !explicitly_enabled
            && url.is_none()
            && token.is_none()
            && extractor_key.is_none()
            && crop_root.is_none()
        {
            return Ok(None);
        }

        let lease_seconds = env_u64(
            "TOKITO_AI_DSVIRE_LEASE_SECONDS",
            120,
            MIN_LEASE_SECONDS,
            3_600,
        )?;
        let heartbeat_default = 10_u64.min((lease_seconds / 3).max(1));
        let heartbeat_seconds = env_u64(
            "TOKITO_AI_DSVIRE_HEARTBEAT_SECONDS",
            heartbeat_default,
            1,
            lease_seconds.saturating_sub(1),
        )?;
        let request_timeout_seconds =
            env_u64("TOKITO_AI_DSVIRE_REQUEST_TIMEOUT_SECONDS", 300, 5, 1_800)?;
        let max_source_bytes = env_u64(
            "TOKITO_AI_DSVIRE_MAX_UPLOAD_BYTES",
            25 * 1_024 * 1_024,
            1,
            100 * 1_024 * 1_024,
        )?;
        let max_evidence_bytes = env_u64(
            "TOKITO_AI_DSVIRE_MAX_EVIDENCE_BYTES",
            STORE_MAX_EVIDENCE_BYTES as u64,
            1_024,
            STORE_MAX_EVIDENCE_BYTES as u64,
        )? as usize;
        let extractor_max_tokens = env_u64(
            "TOKITO_AI_EXTRACTOR_MAX_TOKENS",
            u64::from(DEFAULT_MAX_TOKENS),
            1_024,
            64_000,
        )? as u32;

        Ok(Some(Self {
            dsvire_url: required(url, "TOKITO_AI_DSVIRE_URL")?,
            service_token: required(token, "TOKITO_AI_DSVIRE_SERVICE_TOKEN")?,
            crop_root: PathBuf::from(required(crop_root, "TOKITO_DSVIRE_CROP_ROOT")?),
            extractor_api_key: required(extractor_key, "TOKITO_AI_EXTRACTOR_API_KEY")?,
            extractor_base_url: nonempty_env("ANTHROPIC_BASE_URL")
                .unwrap_or_else(|| "https://api.anthropic.com".into()),
            extractor_model: nonempty_env("TOKITO_AI_EXTRACTOR_MODEL")
                .unwrap_or_else(|| DEFAULT_MODEL.into()),
            extractor_max_tokens,
            request_timeout: Duration::from_secs(request_timeout_seconds),
            pool_size: env_u64("TOKITO_AI_DSVIRE_WORKERS", 2, 1, 32)? as usize,
            lease_duration: Duration::from_secs(lease_seconds),
            heartbeat_interval: Duration::from_secs(heartbeat_seconds),
            poll_interval: Duration::from_millis(env_u64(
                "TOKITO_AI_DSVIRE_POLL_MILLISECONDS",
                500,
                25,
                60_000,
            )?),
            retry_base: Duration::from_secs(env_u64(
                "TOKITO_AI_DSVIRE_RETRY_BASE_SECONDS",
                5,
                1,
                3_600,
            )?),
            retry_max: Duration::from_secs(env_u64(
                "TOKITO_AI_DSVIRE_RETRY_MAX_SECONDS",
                300,
                1,
                86_400,
            )?),
            max_source_bytes,
            max_evidence_bytes,
            retain_sources: env_bool("TOKITO_AI_DSVIRE_RETAIN_SOURCES", false),
        }))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerSnapshot {
    pub running_workers: usize,
    pub active_jobs: usize,
    pub last_error: Option<String>,
    pub attempts_total: u64,
    pub retries_total: u64,
    pub succeeded_total: u64,
    pub abstained_total: u64,
    pub failed_total: u64,
    pub cancelled_total: u64,
    pub lease_lost_total: u64,
    pub stage_duration_milliseconds: [u64; STAGE_COUNT],
    pub stage_completions: [u64; STAGE_COUNT],
}

pub const WORKER_STAGES: [&str; STAGE_COUNT] =
    ["verifying_source", "retrieving", "extracting", "publishing"];
const STAGE_COUNT: usize = 4;

#[derive(Default)]
struct WorkerStatus {
    running_workers: AtomicUsize,
    active_jobs: AtomicUsize,
    last_error: Mutex<Option<String>>,
    attempts_total: AtomicU64,
    retries_total: AtomicU64,
    succeeded_total: AtomicU64,
    abstained_total: AtomicU64,
    failed_total: AtomicU64,
    cancelled_total: AtomicU64,
    lease_lost_total: AtomicU64,
    stage_duration_milliseconds: [AtomicU64; STAGE_COUNT],
    stage_completions: [AtomicU64; STAGE_COUNT],
}

impl WorkerStatus {
    fn snapshot(&self) -> WorkerSnapshot {
        WorkerSnapshot {
            running_workers: self.running_workers.load(Ordering::Relaxed),
            active_jobs: self.active_jobs.load(Ordering::Relaxed),
            last_error: self
                .last_error
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            attempts_total: self.attempts_total.load(Ordering::Relaxed),
            retries_total: self.retries_total.load(Ordering::Relaxed),
            succeeded_total: self.succeeded_total.load(Ordering::Relaxed),
            abstained_total: self.abstained_total.load(Ordering::Relaxed),
            failed_total: self.failed_total.load(Ordering::Relaxed),
            cancelled_total: self.cancelled_total.load(Ordering::Relaxed),
            lease_lost_total: self.lease_lost_total.load(Ordering::Relaxed),
            stage_duration_milliseconds: std::array::from_fn(|index| {
                self.stage_duration_milliseconds[index].load(Ordering::Relaxed)
            }),
            stage_completions: std::array::from_fn(|index| {
                self.stage_completions[index].load(Ordering::Relaxed)
            }),
        }
    }

    fn record_error(&self, error: impl ToString) {
        *self
            .last_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error.to_string());
    }

    fn record_stage(&self, stage: &'static str, elapsed: Duration) {
        let Some(index) = WORKER_STAGES
            .iter()
            .position(|candidate| *candidate == stage)
        else {
            return;
        };
        let milliseconds = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.stage_duration_milliseconds[index].fetch_add(milliseconds, Ordering::Relaxed);
        self.stage_completions[index].fetch_add(1, Ordering::Relaxed);
    }
}

pub struct WorkerRuntime {
    shutdown: CancellationToken,
    handles: Vec<JoinHandle<()>>,
    status: Arc<WorkerStatus>,
}

#[derive(Clone)]
pub struct WorkerHealth {
    status: Arc<WorkerStatus>,
    expected_workers: usize,
}

impl WorkerHealth {
    pub fn snapshot(&self) -> WorkerSnapshot {
        self.status.snapshot()
    }

    pub fn is_ready(&self) -> bool {
        self.snapshot().running_workers == self.expected_workers
    }
}

impl WorkerRuntime {
    pub fn snapshot(&self) -> WorkerSnapshot {
        self.status.snapshot()
    }

    pub fn health(&self) -> WorkerHealth {
        WorkerHealth {
            status: Arc::clone(&self.status),
            expected_workers: self.handles.len(),
        }
    }

    pub async fn shutdown(self) {
        self.shutdown.cancel();
        for handle in self.handles {
            if let Err(error) = handle.await {
                tracing::error!(%error, "DS-ViRe worker task did not stop cleanly");
            }
        }
    }
}

pub struct Worker {
    config: WorkerConfig,
    jobs: Arc<JobStore>,
    blobs: BlobStore,
    generated: Arc<GeneratedStore>,
    retriever: DsvireClient,
    extractor: Arc<Extractor<FileCropStore>>,
    updates: Option<Arc<dyn JobUpdateSink>>,
}

impl Worker {
    pub fn new(
        config: WorkerConfig,
        jobs: Arc<JobStore>,
        blobs: BlobStore,
        generated: Arc<GeneratedStore>,
    ) -> Result<Self, ConfigError> {
        validate_config(&config)?;
        let retriever = DsvireClient::new(
            &config.dsvire_url,
            &config.service_token,
            config.request_timeout,
            config.max_evidence_bytes,
        )?;
        let mut extractor_config = AnthropicConfig::new(&config.extractor_api_key);
        extractor_config
            .base_url
            .clone_from(&config.extractor_base_url);
        extractor_config.model.clone_from(&config.extractor_model);
        extractor_config.max_tokens = config.extractor_max_tokens;
        extractor_config.timeout = config.request_timeout;
        let extractor = Extractor::new(
            AnthropicClient::new(extractor_config)?,
            FileCropStore::new(&config.crop_root),
        );
        Ok(Self {
            config,
            jobs,
            blobs,
            generated,
            retriever,
            extractor: Arc::new(extractor),
            updates: None,
        })
    }

    pub fn with_update_sink(mut self, sink: Arc<dyn JobUpdateSink>) -> Self {
        self.updates = Some(sink);
        self
    }

    fn publish_update(&self, job: &Job) {
        if let Some(sink) = &self.updates {
            if let Err(error) = sink.publish(&job.owner_email, &JobUpdate::from(job)) {
                tracing::error!(%error, job_id = %job.id, "could not publish DS-ViRe realtime update");
            }
        }
    }

    fn publish_current(&self, job: &Job) {
        match self.jobs.get(&job.owner_email, &job.id) {
            Ok(Some(current)) => self.publish_update(&current),
            Ok(None) => {
                tracing::error!(job_id = %job.id, "completed DS-ViRe job disappeared before realtime publication")
            }
            Err(error) => {
                tracing::error!(%error, job_id = %job.id, "could not read DS-ViRe job for realtime publication")
            }
        }
    }

    pub fn start(self) -> WorkerRuntime {
        let worker = Arc::new(self);
        let shutdown = CancellationToken::new();
        let status = Arc::new(WorkerStatus::default());
        let mut handles = Vec::with_capacity(worker.config.pool_size);
        for slot in 0..worker.config.pool_size {
            let worker = Arc::clone(&worker);
            let shutdown = shutdown.clone();
            let status = Arc::clone(&status);
            handles.push(tokio::spawn(async move {
                status.running_workers.fetch_add(1, Ordering::Relaxed);
                worker.run_slot(slot, &shutdown, &status).await;
                status.running_workers.fetch_sub(1, Ordering::Relaxed);
            }));
        }
        WorkerRuntime {
            shutdown,
            handles,
            status,
        }
    }

    async fn run_slot(&self, slot: usize, shutdown: &CancellationToken, status: &WorkerStatus) {
        let worker_id = format!("{}-{slot}", worker_identity());
        loop {
            if shutdown.is_cancelled() {
                return;
            }
            let token = format!("lease-{}", Uuid::new_v4());
            let lease =
                match self
                    .jobs
                    .lease_next(&worker_id, &token, unix_now(), self.lease_seconds())
                {
                    Ok(Some(lease)) => lease,
                    Ok(None) => {
                        tokio::select! {
                            () = shutdown.cancelled() => return,
                            () = tokio::time::sleep(self.config.poll_interval) => {}
                        }
                        continue;
                    }
                    Err(error) => {
                        status.record_error(&error);
                        tracing::error!(%error, %worker_id, "could not lease a DS-ViRe job");
                        tokio::select! {
                            () = shutdown.cancelled() => return,
                            () = tokio::time::sleep(self.config.poll_interval) => {}
                        }
                        continue;
                    }
                };

            status.active_jobs.fetch_add(1, Ordering::Relaxed);
            status.attempts_total.fetch_add(1, Ordering::Relaxed);
            if let Err(error) = self.process(lease, shutdown, status).await {
                status.record_error(&error);
                tracing::error!(%error, %worker_id, "DS-ViRe worker could not persist job outcome");
            }
            status.active_jobs.fetch_sub(1, Ordering::Relaxed);
        }
    }

    async fn process(
        &self,
        lease: Lease,
        shutdown: &CancellationToken,
        status: &WorkerStatus,
    ) -> Result<(), StoreError> {
        let job = &lease.job;
        tracing::info!(
            job_id = %job.id,
            trace_id = %job.trace.trace_id(),
            attempt = job.attempt_count,
            "processing DS-ViRe job"
        );

        let verified = match self
            .guarded(
                &lease,
                "verifying_source",
                shutdown,
                status,
                self.blobs.open_verified(
                    &job.blob_path,
                    job.source_bytes,
                    &job.source_sha256,
                    self.config.max_source_bytes,
                ),
            )
            .await
        {
            Guarded::Completed(Ok(blob)) => blob,
            Guarded::Completed(Err(error)) => {
                return self
                    .terminal_failure(&lease, "source_integrity", &error.to_string(), status)
                    .await;
            }
            interruption => return self.handle_interruption(&lease, interruption, status).await,
        };
        self.publish_current(job);

        let bundle = match self
            .guarded(
                &lease,
                "retrieving",
                shutdown,
                status,
                self.retriever.retrieve(job, verified),
            )
            .await
        {
            Guarded::Completed(Ok(bundle)) => bundle,
            Guarded::Completed(Err(failure)) => {
                return self.finish_failure(&lease, failure, status).await
            }
            interruption => return self.handle_interruption(&lease, interruption, status).await,
        };
        let evidence_json = match serde_json::to_string(&bundle) {
            Ok(json) => json,
            Err(error) => {
                return self
                    .terminal_failure(&lease, "evidence_serialization", &error.to_string(), status)
                    .await;
            }
        };
        match self.jobs.record_evidence(
            &job.id,
            &lease.token,
            &evidence_json,
            unix_now(),
            self.lease_seconds(),
        )? {
            LeaseHeartbeat::Extended { .. } => {}
            LeaseHeartbeat::CancelRequested => {
                status.cancelled_total.fetch_add(1, Ordering::Relaxed);
                return self.cancel_and_cleanup(&lease).await;
            }
            LeaseHeartbeat::Lost => {
                status.lease_lost_total.fetch_add(1, Ordering::Relaxed);
                return Ok(());
            }
        }

        let overrides = SpecOverrides {
            datasheet_url: job.datasheet_url.clone(),
            footprint: None,
        };
        let extractor_trace = job.trace.child();
        let spec = match self
            .guarded(
                &lease,
                "extracting",
                shutdown,
                status,
                self.extractor.extract_with_trace(
                    &bundle,
                    &overrides,
                    Some(extractor_trace.as_str()),
                ),
            )
            .await
        {
            Guarded::Completed(Ok(spec)) => spec,
            Guarded::Completed(Err(error)) => {
                return self
                    .finish_failure(&lease, classify_extract_error(error), status)
                    .await;
            }
            interruption => return self.handle_interruption(&lease, interruption, status).await,
        };

        let generated = Arc::clone(&self.generated);
        let actor = job.owner_email.clone();
        let publication = self
            .guarded(&lease, "publishing", shutdown, status, async move {
                tokio::task::spawn_blocking(move || {
                    let prepared = prepare(&spec, &bundle, &actor, Utc::now())
                        .map_err(classify_publish_error)?;
                    match generated.insert_revision(&prepared.revision) {
                        Ok(InsertOutcome::Created | InsertOutcome::AlreadyPublished) => {
                            Ok(prepared.revision.revision_id)
                        }
                        Ok(InsertOutcome::DeterminismConflict {
                            existing_revision_id,
                        }) => Err(Failure::fail(
                            "determinism_conflict",
                            format!(
                                "same pipeline identity produced conflicting revision {existing_revision_id}"
                            ),
                        )),
                        Err(error) => Err(Failure::retry("publication_store", error.to_string())),
                    }
                })
                .await
                .map_err(|error| Failure::retry("publication_task", error.to_string()))?
            })
            .await;
        let revision_id = match publication {
            Guarded::Completed(Ok(revision)) => revision,
            Guarded::Completed(Err(failure)) => {
                return self.finish_failure(&lease, failure, status).await
            }
            interruption => return self.handle_interruption(&lease, interruption, status).await,
        };

        self.jobs.complete(
            &job.id,
            &lease.token,
            unix_now(),
            TerminalOutcome::Succeeded {
                evidence_json,
                revision_id,
            },
        )?;
        status.succeeded_total.fetch_add(1, Ordering::Relaxed);
        self.publish_current(job);
        self.cleanup_terminal(job).await;
        Ok(())
    }

    async fn guarded<F, T, E>(
        &self,
        lease: &Lease,
        stage: &'static str,
        shutdown: &CancellationToken,
        status: &WorkerStatus,
        future: F,
    ) -> Guarded<Result<T, E>>
    where
        F: Future<Output = Result<T, E>>,
    {
        tokio::pin!(future);
        let started = std::time::Instant::now();
        let mut heartbeat = tokio::time::interval(self.config.heartbeat_interval);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat.tick().await;
        loop {
            tokio::select! {
                result = &mut future => {
                    status.record_stage(stage, started.elapsed());
                    return Guarded::Completed(result);
                },
                () = shutdown.cancelled() => return Guarded::Shutdown,
                _ = heartbeat.tick() => {
                    match self.jobs.heartbeat(
                        &lease.job.id,
                        &lease.token,
                        stage,
                        unix_now(),
                        self.lease_seconds(),
                    ) {
                        Ok(LeaseHeartbeat::Extended { .. }) => self.publish_current(&lease.job),
                        Ok(LeaseHeartbeat::CancelRequested) => return Guarded::Cancelled,
                        Ok(LeaseHeartbeat::Lost) | Err(StoreError::LeaseLost) => {
                            return Guarded::LeaseLost;
                        }
                        Err(error) => {
                            tracing::error!(%error, job_id = %lease.job.id, "DS-ViRe heartbeat failed");
                            return Guarded::HeartbeatFailed;
                        }
                    }
                }
            }
        }
    }

    async fn handle_interruption<T>(
        &self,
        lease: &Lease,
        interruption: Guarded<T>,
        status: &WorkerStatus,
    ) -> Result<(), StoreError> {
        match interruption {
            Guarded::Cancelled => {
                status.cancelled_total.fetch_add(1, Ordering::Relaxed);
                self.cancel_and_cleanup(lease).await
            }
            Guarded::LeaseLost => {
                status.lease_lost_total.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Guarded::Shutdown => {
                self.retry(lease, "shutdown", "worker shutting down", 0, status)
                    .await
            }
            Guarded::HeartbeatFailed => {
                self.retry(
                    lease,
                    "heartbeat_failed",
                    "job store heartbeat failed",
                    0,
                    status,
                )
                .await
            }
            Guarded::Completed(_) => unreachable!("completed operations are handled by caller"),
        }
    }

    async fn finish_failure(
        &self,
        lease: &Lease,
        failure: Failure,
        status: &WorkerStatus,
    ) -> Result<(), StoreError> {
        match failure.disposition {
            Disposition::Retry => {
                let delay = retry_delay(
                    self.config.retry_base,
                    self.config.retry_max,
                    lease.job.attempt_count,
                );
                self.retry(
                    lease,
                    failure.code,
                    &failure.detail,
                    delay.as_secs() as i64,
                    status,
                )
                .await
            }
            Disposition::Abstain => {
                self.jobs.complete(
                    &lease.job.id,
                    &lease.token,
                    unix_now(),
                    TerminalOutcome::Abstained {
                        code: failure.code.into(),
                        detail: bounded_detail(&failure.detail),
                    },
                )?;
                status.abstained_total.fetch_add(1, Ordering::Relaxed);
                self.publish_current(&lease.job);
                self.cleanup_terminal(&lease.job).await;
                Ok(())
            }
            Disposition::Fail => {
                self.terminal_failure(lease, failure.code, &failure.detail, status)
                    .await
            }
        }
    }

    async fn terminal_failure(
        &self,
        lease: &Lease,
        code: &str,
        detail: &str,
        status: &WorkerStatus,
    ) -> Result<(), StoreError> {
        self.jobs.complete(
            &lease.job.id,
            &lease.token,
            unix_now(),
            TerminalOutcome::Failed {
                code: code.into(),
                detail: bounded_detail(detail),
            },
        )?;
        status.failed_total.fetch_add(1, Ordering::Relaxed);
        self.publish_current(&lease.job);
        self.cleanup_terminal(&lease.job).await;
        Ok(())
    }

    async fn retry(
        &self,
        lease: &Lease,
        code: &str,
        detail: &str,
        delay_seconds: i64,
        status: &WorkerStatus,
    ) -> Result<(), StoreError> {
        let now = unix_now();
        self.jobs.retry(
            &lease.job.id,
            &lease.token,
            now,
            now.saturating_add(delay_seconds),
            code,
            &bounded_detail(detail),
        )?;
        status.retries_total.fetch_add(1, Ordering::Relaxed);
        self.publish_current(&lease.job);
        if let Some(job) = self.jobs.get(&lease.job.owner_email, &lease.job.id)? {
            if job.status.is_terminal() {
                if job.status == tokito_ai_dsvire_jobs::JobStatus::Failed {
                    status.failed_total.fetch_add(1, Ordering::Relaxed);
                }
                self.cleanup_terminal(&job).await;
            }
        }
        Ok(())
    }

    async fn cancel_and_cleanup(&self, lease: &Lease) -> Result<(), StoreError> {
        self.jobs
            .acknowledge_cancellation(&lease.job.id, &lease.token, unix_now())?;
        self.publish_current(&lease.job);
        self.cleanup_terminal(&lease.job).await;
        Ok(())
    }

    async fn cleanup_terminal(&self, job: &Job) {
        if self.config.retain_sources {
            return;
        }
        match self
            .jobs
            .release_blob(&job.owner_email, &job.id, unix_now())
        {
            Ok(Some(path)) => self.blobs.remove_relative(&path).await,
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%error, job_id = %job.id, "could not release terminal source blob")
            }
        }
    }

    fn lease_seconds(&self) -> i64 {
        i64::try_from(self.config.lease_duration.as_secs()).unwrap_or(i64::MAX)
    }
}

#[derive(Debug)]
enum Guarded<T> {
    Completed(T),
    Cancelled,
    LeaseLost,
    Shutdown,
    HeartbeatFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Disposition {
    Retry,
    Abstain,
    Fail,
}

#[derive(Debug)]
struct Failure {
    disposition: Disposition,
    code: &'static str,
    detail: String,
}

impl Failure {
    fn retry(code: &'static str, detail: impl ToString) -> Self {
        Self {
            disposition: Disposition::Retry,
            code,
            detail: detail.to_string(),
        }
    }
    fn abstain(code: &'static str, detail: impl ToString) -> Self {
        Self {
            disposition: Disposition::Abstain,
            code,
            detail: detail.to_string(),
        }
    }
    fn fail(code: &'static str, detail: impl ToString) -> Self {
        Self {
            disposition: Disposition::Fail,
            code,
            detail: detail.to_string(),
        }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.detail)
    }
}

struct DsvireClient {
    http: reqwest::Client,
    url: String,
    service_token: String,
    max_evidence_bytes: usize,
}

impl DsvireClient {
    fn new(
        base_url: &str,
        service_token: &str,
        timeout: Duration,
        max_evidence_bytes: usize,
    ) -> Result<Self, reqwest::Error> {
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent(concat!(
                    "tokito-ai-dsvire-worker/",
                    env!("CARGO_PKG_VERSION")
                ))
                .timeout(timeout)
                .build()?,
            url: format!("{}/v1/evidence/symbol", base_url.trim_end_matches('/')),
            service_token: service_token.into(),
            max_evidence_bytes,
        })
    }

    async fn retrieve(&self, job: &Job, blob: VerifiedBlob) -> Result<EvidenceBundle, Failure> {
        let outbound_trace = job.trace.child();
        let mut request = self
            .http
            .post(&self.url)
            .bearer_auth(&self.service_token)
            .header(reqwest::header::CONTENT_TYPE, "application/pdf")
            .header(reqwest::header::CONTENT_LENGTH, blob.length)
            .header("traceparent", outbound_trace.as_str())
            .query(&[
                ("manufacturer", job.manufacturer.as_str()),
                ("mpn", job.mpn.as_str()),
                ("package", job.package.as_str()),
            ]);
        if let Some(source_url) = job.datasheet_url.as_deref() {
            request = request.query(&[("source_url", source_url)]);
        }
        let response = request
            .body(reqwest::Body::wrap_stream(ReaderStream::new(blob.file)))
            .send()
            .await
            .map_err(|error| Failure::retry("dsvire_transport", error))?;
        let status = response.status();
        if !status.is_success() {
            let detail = read_bounded_response(response, 16 * 1_024)
                .await
                .unwrap_or_else(|error| error.detail.into_bytes());
            return Err(classify_dsvire_status(status, detail));
        }
        let body = read_bounded_response(response, self.max_evidence_bytes).await?;
        let bundle: EvidenceBundle = serde_json::from_slice(&body)
            .map_err(|error| Failure::fail("invalid_evidence_response", error))?;
        bundle
            .validate()
            .map_err(|error| Failure::abstain("evidence_rejected", error))?;
        if bundle.datasheet.content_sha256 != job.source_sha256
            || bundle.datasheet.manufacturer != job.manufacturer
            || bundle.datasheet.mpn != job.mpn
            || bundle.datasheet.package != job.package
        {
            return Err(Failure::fail(
                "evidence_identity_mismatch",
                "DS-ViRe response did not match the immutable job identity or source digest",
            ));
        }
        Ok(bundle)
    }
}

async fn read_bounded_response(
    response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, Failure> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(Failure::fail(
            "response_too_large",
            format!("response exceeds {limit} bytes"),
        ));
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| Failure::retry("response_stream", error))?;
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(Failure::fail(
                "response_too_large",
                format!("response exceeds {limit} bytes"),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn classify_dsvire_status(status: StatusCode, detail: Vec<u8>) -> Failure {
    let detail = String::from_utf8_lossy(&detail);
    match status.as_u16() {
        422 => Failure::abstain("retrieval_abstained", detail),
        408 | 429 | 502 | 503 | 504 => Failure::retry("dsvire_unavailable", detail),
        500..=599 => Failure::retry("dsvire_failure", detail),
        401 | 403 => Failure::fail("dsvire_auth", detail),
        413 => Failure::fail("source_too_large", detail),
        415 => Failure::fail("source_type_rejected", detail),
        _ => Failure::fail("dsvire_request_rejected", detail),
    }
}

fn classify_extract_error(error: ExtractError) -> Failure {
    match error {
        ExtractError::Pipeline(PipelineError::ExtractionAbstained { .. }) => {
            Failure::abstain("extraction_abstained", error)
        }
        ExtractError::Pipeline(PipelineError::EvidenceRejected { .. }) => {
            Failure::abstain("evidence_policy_rejected", error)
        }
        ExtractError::Pipeline(PipelineError::Reconciliation { .. }) => {
            Failure::abstain("reconciliation_conflict", error)
        }
        ExtractError::Pipeline(_) | ExtractError::Reading { .. } => {
            Failure::fail("extraction_contract", error)
        }
        ExtractError::Crop(CropError::Missing { .. } | CropError::Io { .. }) => {
            Failure::retry("crop_unavailable", error)
        }
        ExtractError::Crop(_) => Failure::fail("crop_integrity", error),
        ExtractError::Api(AnthropicError::Transport { .. }) => {
            Failure::retry("extractor_transport", error)
        }
        ExtractError::Api(AnthropicError::Status { status, .. })
            if status == 408 || status == 429 || status >= 500 =>
        {
            Failure::retry("extractor_unavailable", error)
        }
        ExtractError::Api(AnthropicError::Truncated { .. }) => {
            Failure::retry("extractor_truncated", error)
        }
        ExtractError::Api(AnthropicError::Refused { .. }) => {
            Failure::abstain("extractor_refused", error)
        }
        ExtractError::Api(_) => Failure::fail("extractor_contract", error),
    }
}

fn classify_publish_error(error: PublishError) -> Failure {
    match error {
        PublishError::Pipeline(PipelineError::ExtractionAbstained { .. })
        | PublishError::Pipeline(PipelineError::EvidenceRejected { .. })
        | PublishError::Pipeline(PipelineError::Reconciliation { .. })
        | PublishError::MultiUnit { .. } => Failure::abstain("publication_abstained", error),
        PublishError::Pipeline(_) | PublishError::Serialize { .. } => {
            Failure::fail("publication_contract", error)
        }
    }
}

fn retry_delay(base: Duration, maximum: Duration, attempt: i64) -> Duration {
    let exponent = u32::try_from(attempt.saturating_sub(1))
        .unwrap_or(u32::MAX)
        .min(20);
    let multiplier = 1_u64.checked_shl(exponent).unwrap_or(u64::MAX);
    Duration::from_secs(
        base.as_secs()
            .saturating_mul(multiplier)
            .min(maximum.as_secs()),
    )
}

fn bounded_detail(detail: &str) -> String {
    const LIMIT: usize = 2_048;
    if detail.len() <= LIMIT {
        return detail.to_string();
    }
    let mut end = LIMIT;
    while !detail.is_char_boundary(end) {
        end -= 1;
    }
    detail[..end].to_string()
}

fn unix_now() -> i64 {
    Utc::now().timestamp()
}

fn worker_identity() -> String {
    format!("worker-{}", Uuid::new_v4())
}

fn nonempty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn required(value: Option<String>, name: &'static str) -> Result<String, ConfigError> {
    value.ok_or(ConfigError::Missing(name))
}

fn env_u64(
    name: &'static str,
    default: u64,
    minimum: u64,
    maximum: u64,
) -> Result<u64, ConfigError> {
    let value = match nonempty_env(name) {
        Some(raw) => raw.parse::<u64>().map_err(|_| ConfigError::Integer {
            name,
            minimum,
            maximum,
        })?,
        None => default,
    };
    if !(minimum..=maximum).contains(&value) {
        return Err(ConfigError::Integer {
            name,
            minimum,
            maximum,
        });
    }
    Ok(value)
}

fn env_bool(name: &str, default: bool) -> bool {
    nonempty_env(name).map_or(default, |value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn env_bool_opt(name: &'static str) -> Result<Option<bool>, ConfigError> {
    let Some(value) = nonempty_env(name) else {
        return Ok(None);
    };
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(Some(true)),
        "0" | "false" | "no" | "off" => Ok(Some(false)),
        _ => Err(ConfigError::Boolean(name)),
    }
}

fn validate_config(config: &WorkerConfig) -> Result<(), ConfigError> {
    let url = reqwest::Url::parse(&config.dsvire_url)
        .map_err(|_| ConfigError::Invalid("TOKITO_AI_DSVIRE_URL is not a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ConfigError::Invalid(
            "TOKITO_AI_DSVIRE_URL must use http or https",
        ));
    }
    if config.service_token.trim().is_empty() || config.extractor_api_key.trim().is_empty() {
        return Err(ConfigError::Invalid(
            "service and extractor tokens cannot be empty",
        ));
    }
    if !(1..=32).contains(&config.pool_size) {
        return Err(ConfigError::Invalid("worker count must be in 1..=32"));
    }
    if config.lease_duration < Duration::from_secs(MIN_LEASE_SECONDS)
        || config.heartbeat_interval.is_zero()
        || config.heartbeat_interval >= config.lease_duration
    {
        return Err(ConfigError::Invalid(
            "heartbeat must be positive and shorter than a lease of at least 15 seconds",
        ));
    }
    if config.poll_interval.is_zero()
        || config.request_timeout.is_zero()
        || config.retry_base.is_zero()
        || config.retry_base > config.retry_max
        || config.max_source_bytes == 0
        || config.max_evidence_bytes == 0
    {
        return Err(ConfigError::Invalid(
            "timeouts, limits, and retry bounds are inconsistent",
        ));
    }
    if !config.crop_root.is_dir() {
        return Err(ConfigError::Invalid(
            "TOKITO_DSVIRE_CROP_ROOT is not a directory",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn explicit_worker_disable_skips_partial_configuration() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::set_var("TOKITO_AI_DSVIRE_WORKER_ENABLED", "false") };
        unsafe { std::env::set_var("TOKITO_AI_DSVIRE_URL", "http://dsvire:8081") };
        unsafe { std::env::remove_var("TOKITO_AI_EXTRACTOR_API_KEY") };
        assert!(WorkerConfig::from_env().unwrap().is_none());
        unsafe { std::env::remove_var("TOKITO_AI_DSVIRE_WORKER_ENABLED") };
        unsafe { std::env::remove_var("TOKITO_AI_DSVIRE_URL") };
    }

    #[test]
    fn invalid_worker_enable_value_fails_closed() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::set_var("TOKITO_AI_DSVIRE_WORKER_ENABLED", "sometimes") };
        assert!(matches!(
            WorkerConfig::from_env(),
            Err(ConfigError::Boolean("TOKITO_AI_DSVIRE_WORKER_ENABLED"))
        ));
        unsafe { std::env::remove_var("TOKITO_AI_DSVIRE_WORKER_ENABLED") };
    }

    #[test]
    fn explicit_worker_enable_requires_configuration() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::set_var("TOKITO_AI_DSVIRE_WORKER_ENABLED", "true") };
        unsafe { std::env::remove_var("TOKITO_AI_DSVIRE_URL") };
        unsafe { std::env::remove_var("TOKITO_AI_DSVIRE_SERVICE_TOKEN") };
        unsafe { std::env::remove_var("TOKITO_AI_EXTRACTOR_API_KEY") };
        unsafe { std::env::remove_var("ANTHROPIC_API_KEY") };
        unsafe { std::env::remove_var("TOKITO_DSVIRE_CROP_ROOT") };
        assert!(matches!(
            WorkerConfig::from_env(),
            Err(ConfigError::Missing("TOKITO_AI_DSVIRE_URL"))
        ));
        unsafe { std::env::remove_var("TOKITO_AI_DSVIRE_WORKER_ENABLED") };
    }

    #[test]
    fn exponential_retry_is_bounded() {
        assert_eq!(
            retry_delay(Duration::from_secs(5), Duration::from_secs(300), 1),
            Duration::from_secs(5)
        );
        assert_eq!(
            retry_delay(Duration::from_secs(5), Duration::from_secs(300), 4),
            Duration::from_secs(40)
        );
        assert_eq!(
            retry_delay(Duration::from_secs(5), Duration::from_secs(300), 99),
            Duration::from_secs(300)
        );
    }

    #[test]
    fn error_detail_truncation_preserves_utf8() {
        let detail = "a".repeat(2_047) + "é";
        let bounded = bounded_detail(&detail);
        assert!(bounded.len() <= 2_048);
        assert!(bounded.is_char_boundary(bounded.len()));
    }

    #[test]
    fn dsvire_statuses_have_explicit_dispositions() {
        assert_eq!(
            classify_dsvire_status(StatusCode::UNPROCESSABLE_ENTITY, vec![]).disposition,
            Disposition::Abstain
        );
        assert_eq!(
            classify_dsvire_status(StatusCode::SERVICE_UNAVAILABLE, vec![]).disposition,
            Disposition::Retry
        );
        assert_eq!(
            classify_dsvire_status(StatusCode::UNAUTHORIZED, vec![]).disposition,
            Disposition::Fail
        );
    }
}
