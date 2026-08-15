use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use crate::TraceContext;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

const SCHEMA_V1: &str = include_str!("../../../migrations/dsvire_jobs_0001_init.sql");
const SCHEMA_V2: &str = include_str!("../../../migrations/dsvire_jobs_0002_scope_indexes.sql");
const SCHEMA_V3: &str = include_str!("../../../migrations/dsvire_jobs_0003_blob_lifecycle.sql");
const SCHEMA_V4: &str = include_str!("../../../migrations/dsvire_jobs_0004_trace_context.sql");
const MAX_PAGE_SIZE: usize = 100;
const MAX_DETAIL_BYTES: usize = 2_048;
pub const MAX_EVIDENCE_BYTES: usize = 2 * 1_024 * 1_024;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("job not found")]
    NotFound,
    #[error("job lease no longer belongs to this worker")]
    LeaseLost,
    #[error("idempotency key was already used with a different request")]
    IdempotencyConflict,
    #[error("{0} quota exceeded")]
    QuotaExceeded(QuotaKind),
    #[error("invalid {0}")]
    InvalidInput(&'static str),
    #[error("job store lock is unavailable")]
    LockUnavailable,
    #[error("illegal job transition from {0}")]
    IllegalTransition(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Abstained,
    Failed,
    Cancelled,
}

impl JobStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Abstained => "abstained",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Result<Self, rusqlite::Error> {
        match value {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "succeeded" => Ok(Self::Succeeded),
            "abstained" => Ok(Self::Abstained),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Abstained | Self::Failed | Self::Cancelled
        )
    }
}

#[derive(Debug, Clone)]
pub struct NewJob {
    pub id: String,
    pub trace: TraceContext,
    pub owner_email: String,
    pub project_id: String,
    pub design_id: String,
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
    pub datasheet_url: Option<String>,
    pub source_sha256: String,
    pub source_bytes: i64,
    pub blob_path: String,
    pub idempotency_key: String,
    pub max_attempts: i64,
    pub now: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Job {
    pub id: String,
    #[serde(rename = "traceparent")]
    pub trace: TraceContext,
    pub owner_email: String,
    pub project_id: String,
    pub design_id: String,
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
    pub datasheet_url: Option<String>,
    pub source_sha256: String,
    pub source_bytes: i64,
    pub blob_path: String,
    pub idempotency_key: String,
    pub status: JobStatus,
    pub stage: String,
    pub attempt_count: i64,
    pub max_attempts: i64,
    pub available_at: i64,
    pub cancel_requested: bool,
    pub evidence_json: Option<String>,
    pub revision_id: Option<String>,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
    pub blob_released_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListCursor {
    pub created_at: i64,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobPage {
    pub jobs: Vec<Job>,
    pub next_cursor: Option<ListCursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobEvent {
    pub sequence: i64,
    pub at: i64,
    pub from_status: Option<JobStatus>,
    pub to_status: JobStatus,
    pub stage: String,
    pub attempt: i64,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaKind {
    ActiveJobs,
    RetainedBytes,
}

impl std::fmt::Display for QuotaKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::ActiveJobs => "active jobs",
            Self::RetainedBytes => "retained bytes",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerQuota {
    pub max_active_jobs: i64,
    pub max_retained_bytes: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct OwnerUsage {
    pub active_jobs: i64,
    pub retained_bytes: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueSnapshot {
    pub queued: i64,
    pub running: i64,
    pub succeeded: i64,
    pub abstained: i64,
    pub failed: i64,
    pub cancelled: i64,
    pub retry_wait: i64,
    pub oldest_queued_created_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobScope {
    pub project_id: Option<String>,
    pub design_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Created(Job),
    Existing(Job),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub job: Job,
    pub token: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseHeartbeat {
    Extended { expires_at: i64 },
    CancelRequested,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalOutcome {
    Succeeded {
        evidence_json: String,
        revision_id: String,
    },
    Abstained {
        code: String,
        detail: String,
    },
    Failed {
        code: String,
        detail: String,
    },
}

enum WorkerAction<'a> {
    Retry {
        available_at: i64,
        code: &'a str,
        detail: &'a str,
    },
    Terminal(TerminalOutcome),
}

pub struct JobStore {
    conn: Mutex<Connection>,
}

impl JobStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, StoreError> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // API and worker processes use independent connections. WAL prevents
        // readers from blocking the single durable writer, while NORMAL keeps
        // WAL commits crash-safe without forcing a full filesystem sync for
        // every queue transition.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(SCHEMA_V1)?;
        conn.execute_batch(SCHEMA_V2)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !has_column(&tx, "dsvire_jobs", "blob_released_at")? {
            tx.execute_batch(SCHEMA_V3)?;
        }
        if !has_column(&tx, "dsvire_jobs", "traceparent")? {
            tx.execute_batch(SCHEMA_V4)?;
        }
        backfill_trace_contexts(&tx)?;
        tx.pragma_update(None, "user_version", 4)?;
        tx.commit()?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn enqueue(&self, new: &NewJob) -> Result<EnqueueOutcome, StoreError> {
        self.enqueue_inner(new, None)
    }

    pub fn enqueue_with_quota(
        &self,
        new: &NewJob,
        quota: OwnerQuota,
    ) -> Result<EnqueueOutcome, StoreError> {
        if quota.max_active_jobs <= 0 {
            return Err(StoreError::InvalidInput("active job quota"));
        }
        if quota.max_retained_bytes <= 0 {
            return Err(StoreError::InvalidInput("retained byte quota"));
        }
        self.enqueue_inner(new, Some(quota))
    }

    fn enqueue_inner(
        &self,
        new: &NewJob,
        quota: Option<OwnerQuota>,
    ) -> Result<EnqueueOutcome, StoreError> {
        validate_new_job(new)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = tx
            .query_row(
                "SELECT id FROM dsvire_jobs WHERE owner_email = ?1 AND idempotency_key = ?2",
                params![new.owner_email, new.idempotency_key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        if let Some(id) = existing {
            let job = read_job(&tx, &new.owner_email, &id)?.ok_or(StoreError::NotFound)?;
            if !same_request(&job, new) {
                return Err(StoreError::IdempotencyConflict);
            }
            tx.commit()?;
            return Ok(EnqueueOutcome::Existing(job));
        }
        if let Some(quota) = quota {
            let usage = read_usage(&tx, &new.owner_email)?;
            if usage.active_jobs >= quota.max_active_jobs {
                return Err(StoreError::QuotaExceeded(QuotaKind::ActiveJobs));
            }
            let retained_after = usage
                .retained_bytes
                .checked_add(new.source_bytes)
                .ok_or(StoreError::QuotaExceeded(QuotaKind::RetainedBytes))?;
            if retained_after > quota.max_retained_bytes {
                return Err(StoreError::QuotaExceeded(QuotaKind::RetainedBytes));
            }
        }
        tx.execute(
            "INSERT INTO dsvire_jobs (
                id, traceparent, owner_email, project_id, design_id, manufacturer, mpn, package,
                datasheet_url, source_sha256, source_bytes, blob_path, idempotency_key,
                status, stage, max_attempts, available_at, created_at, updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,'queued','queued',?14,?15,?15,?15)",
            params![
                new.id,
                new.trace.as_str(),
                new.owner_email,
                new.project_id,
                new.design_id,
                new.manufacturer,
                new.mpn,
                new.package,
                new.datasheet_url,
                new.source_sha256,
                new.source_bytes,
                new.blob_path,
                new.idempotency_key,
                new.max_attempts,
                new.now,
            ],
        )?;
        append_event(
            &tx,
            &new.id,
            &new.owner_email,
            new.now,
            None,
            "queued",
            "queued",
            0,
            "",
        )?;
        let job = read_job(&tx, &new.owner_email, &new.id)?.ok_or(StoreError::NotFound)?;
        tx.commit()?;
        Ok(EnqueueOutcome::Created(job))
    }

    pub fn usage(&self, owner_email: &str) -> Result<OwnerUsage, StoreError> {
        validate_len("owner email", owner_email, 3, 320)?;
        let conn = self.lock()?;
        Ok(read_usage(&conn, owner_email)?)
    }

    pub fn blob_paths(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.lock()?;
        let mut statement = conn.prepare(
            "SELECT blob_path FROM dsvire_jobs WHERE blob_released_at IS NULL ORDER BY id",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    /// Global operational aggregates only. This deliberately returns no
    /// tenant, design, part, job, error-detail, or free-form stage dimensions.
    pub fn queue_snapshot(&self) -> Result<QueueSnapshot, StoreError> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT
                SUM(CASE WHEN status='queued' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='running' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='succeeded' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='abstained' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='failed' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='cancelled' THEN 1 ELSE 0 END),
                SUM(CASE WHEN status='queued' AND stage='retry_wait' THEN 1 ELSE 0 END),
                MIN(CASE WHEN status='queued' THEN created_at END)
             FROM dsvire_jobs",
            [],
            |row| {
                Ok(QueueSnapshot {
                    queued: row.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    running: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    succeeded: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    abstained: row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    failed: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    cancelled: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    retry_wait: row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    oldest_queued_created_at: row.get(7)?,
                })
            },
        )
        .map_err(StoreError::from)
    }

    pub fn get(&self, owner_email: &str, id: &str) -> Result<Option<Job>, StoreError> {
        validate_owner_and_id(owner_email, id)?;
        let conn = self.lock()?;
        Ok(read_job(&conn, owner_email, id)?)
    }

    pub fn list(
        &self,
        owner_email: &str,
        scope: &JobScope,
        cursor: Option<&ListCursor>,
        limit: usize,
    ) -> Result<JobPage, StoreError> {
        validate_len("owner email", owner_email, 3, 320)?;
        if !(1..=MAX_PAGE_SIZE).contains(&limit) {
            return Err(StoreError::InvalidInput("page size"));
        }
        if let Some(cursor) = cursor {
            validate_len("cursor job id", &cursor.id, 8, 128)?;
        }
        if let Some(project_id) = &scope.project_id {
            validate_len("project id", project_id, 1, 128)?;
        }
        if let Some(design_id) = &scope.design_id {
            validate_len("design id", design_id, 1, 128)?;
        }

        let conn = self.lock()?;
        let fetch_limit =
            i64::try_from(limit + 1).map_err(|_| StoreError::InvalidInput("page size"))?;
        let mut jobs = Vec::with_capacity(limit + 1);
        if let Some(cursor) = cursor {
            let mut statement = conn.prepare(&format!(
                "{SELECT_JOB} WHERE owner_email=?1
                 AND (?2 IS NULL OR project_id=?2) AND (?3 IS NULL OR design_id=?3)
                 AND (created_at < ?4 OR (created_at = ?4 AND id < ?5))
                 ORDER BY created_at DESC, id DESC LIMIT ?6"
            ))?;
            let rows = statement.query_map(
                params![
                    owner_email,
                    scope.project_id,
                    scope.design_id,
                    cursor.created_at,
                    cursor.id,
                    fetch_limit
                ],
                map_job,
            )?;
            for row in rows {
                jobs.push(row?);
            }
        } else {
            let mut statement = conn.prepare(&format!(
                "{SELECT_JOB} WHERE owner_email=?1
                 AND (?2 IS NULL OR project_id=?2) AND (?3 IS NULL OR design_id=?3)
                 ORDER BY created_at DESC, id DESC LIMIT ?4"
            ))?;
            let rows = statement.query_map(
                params![owner_email, scope.project_id, scope.design_id, fetch_limit],
                map_job,
            )?;
            for row in rows {
                jobs.push(row?);
            }
        }

        let has_more = jobs.len() > limit;
        jobs.truncate(limit);
        let next_cursor = has_more.then(|| {
            let last = jobs
                .last()
                .expect("non-empty page when an extra row exists");
            ListCursor {
                created_at: last.created_at,
                id: last.id.clone(),
            }
        });
        Ok(JobPage { jobs, next_cursor })
    }

    pub fn events(&self, owner_email: &str, id: &str) -> Result<Vec<JobEvent>, StoreError> {
        validate_owner_and_id(owner_email, id)?;
        let conn = self.lock()?;
        if read_job(&conn, owner_email, id)?.is_none() {
            return Err(StoreError::NotFound);
        }
        let mut statement = conn.prepare(
            "SELECT seq,at,from_status,to_status,stage,attempt,detail
             FROM dsvire_job_events WHERE job_id=?1 AND owner_email=?2 ORDER BY seq",
        )?;
        let rows = statement.query_map(params![id, owner_email], |row| {
            let from = row.get::<_, Option<String>>(2)?;
            Ok(JobEvent {
                sequence: row.get(0)?,
                at: row.get(1)?,
                from_status: from.as_deref().map(JobStatus::parse).transpose()?,
                to_status: JobStatus::parse(&row.get::<_, String>(3)?)?,
                stage: row.get(4)?,
                attempt: row.get(5)?,
                detail: row.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StoreError::from)
    }

    pub fn lease_next(
        &self,
        worker: &str,
        token: &str,
        now: i64,
        lease_seconds: i64,
    ) -> Result<Option<Lease>, StoreError> {
        validate_len("worker id", worker, 1, 128)?;
        validate_len("lease token", token, 8, 256)?;
        if lease_seconds <= 0 {
            return Err(StoreError::InvalidInput("lease duration"));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        recover_expired(&tx, now)?;
        let id = tx
            .query_row(
                "SELECT id FROM dsvire_jobs
                 WHERE status = 'queued' AND available_at <= ?1 AND cancel_requested = 0
                   AND attempt_count < max_attempts
                 ORDER BY available_at, created_at, id LIMIT 1",
                params![now],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let Some(id) = id else {
            tx.commit()?;
            return Ok(None);
        };
        let expires_at = now.saturating_add(lease_seconds.max(1));
        let changed = tx.execute(
            "UPDATE dsvire_jobs SET status='running', stage='retrieving',
                    attempt_count=attempt_count+1, lease_owner=?2, lease_token=?3,
                    lease_expires_at=?4, updated_at=?1 WHERE id=?5 AND status='queued'",
            params![now, worker, token, expires_at, id],
        )?;
        if changed != 1 {
            return Err(StoreError::LeaseLost);
        }
        let job = read_job_by_id(&tx, &id)?.ok_or(StoreError::NotFound)?;
        append_event(
            &tx,
            &id,
            &job.owner_email,
            now,
            Some("queued"),
            "running",
            "retrieving",
            job.attempt_count,
            "",
        )?;
        tx.commit()?;
        Ok(Some(Lease {
            job,
            token: token.to_string(),
            expires_at,
        }))
    }

    pub fn heartbeat(
        &self,
        id: &str,
        token: &str,
        stage: &str,
        now: i64,
        lease_seconds: i64,
    ) -> Result<LeaseHeartbeat, StoreError> {
        validate_len("job id", id, 8, 128)?;
        validate_len("lease token", token, 8, 256)?;
        validate_len("job stage", stage, 1, 64)?;
        if lease_seconds <= 0 {
            return Err(StoreError::InvalidInput("lease duration"));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expires_at = now.saturating_add(lease_seconds);
        let changed = tx.execute(
            "UPDATE dsvire_jobs SET stage=?1, lease_expires_at=?2, updated_at=?3
             WHERE id=?4 AND status='running' AND lease_token=?5 AND cancel_requested=0",
            params![stage, expires_at, now, id, token],
        )?;
        let outcome = if changed == 1 {
            LeaseHeartbeat::Extended { expires_at }
        } else {
            lease_heartbeat_state(&tx, id, token)?
        };
        tx.commit()?;
        Ok(outcome)
    }

    pub fn record_evidence(
        &self,
        id: &str,
        token: &str,
        evidence_json: &str,
        now: i64,
        lease_seconds: i64,
    ) -> Result<LeaseHeartbeat, StoreError> {
        validate_len("job id", id, 8, 128)?;
        validate_len("lease token", token, 8, 256)?;
        validate_bytes("evidence JSON", evidence_json, 1, MAX_EVIDENCE_BYTES)?;
        serde_json::from_str::<serde_json::Value>(evidence_json)
            .map_err(|_| StoreError::InvalidInput("evidence JSON"))?;
        if lease_seconds <= 0 {
            return Err(StoreError::InvalidInput("lease duration"));
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expires_at = now.saturating_add(lease_seconds);
        let changed = tx.execute(
            "UPDATE dsvire_jobs SET evidence_json=?1, stage='extracting',
             lease_expires_at=?2, updated_at=?3
             WHERE id=?4 AND status='running' AND lease_token=?5 AND cancel_requested=0",
            params![evidence_json, expires_at, now, id, token],
        )?;
        let outcome = if changed == 1 {
            LeaseHeartbeat::Extended { expires_at }
        } else {
            lease_heartbeat_state(&tx, id, token)?
        };
        tx.commit()?;
        Ok(outcome)
    }

    pub fn retry(
        &self,
        id: &str,
        token: &str,
        now: i64,
        available_at: i64,
        code: &str,
        detail: &str,
    ) -> Result<(), StoreError> {
        validate_code_and_detail(code, detail)?;
        self.finish(
            id,
            token,
            now,
            WorkerAction::Retry {
                available_at,
                code,
                detail,
            },
        )
    }

    pub fn complete(
        &self,
        id: &str,
        token: &str,
        now: i64,
        outcome: TerminalOutcome,
    ) -> Result<(), StoreError> {
        validate_terminal_outcome(&outcome)?;
        self.finish(id, token, now, WorkerAction::Terminal(outcome))
    }

    pub fn acknowledge_cancellation(
        &self,
        id: &str,
        token: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        validate_len("job id", id, 8, 128)?;
        validate_len("lease token", token, 8, 256)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job = read_job_by_id(&tx, id)?.ok_or(StoreError::NotFound)?;
        if job.status != JobStatus::Running || lease_token(&tx, id)?.as_deref() != Some(token) {
            return Err(StoreError::LeaseLost);
        }
        if !job.cancel_requested {
            return Err(StoreError::IllegalTransition(
                "cancellation was not requested".into(),
            ));
        }
        set_terminal(
            &tx,
            &job,
            now,
            "cancelled",
            "cancelled",
            job.evidence_json.as_deref(),
            None,
            Some("cancelled"),
            Some("cancelled by user"),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn cancel(&self, owner_email: &str, id: &str, now: i64) -> Result<Job, StoreError> {
        validate_owner_and_id(owner_email, id)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job = read_job(&tx, owner_email, id)?.ok_or(StoreError::NotFound)?;
        match job.status {
            JobStatus::Queued => {
                tx.execute(
                    "UPDATE dsvire_jobs SET status='cancelled', stage='cancelled',
                     cancel_requested=1, completed_at=?1, updated_at=?1 WHERE id=?2",
                    params![now, id],
                )?;
                append_event(
                    &tx,
                    id,
                    owner_email,
                    now,
                    Some("queued"),
                    "cancelled",
                    "cancelled",
                    job.attempt_count,
                    "cancelled by user",
                )?;
            }
            JobStatus::Running => {
                tx.execute(
                    "UPDATE dsvire_jobs SET cancel_requested=1, updated_at=?1 WHERE id=?2",
                    params![now, id],
                )?;
                append_event(
                    &tx,
                    id,
                    owner_email,
                    now,
                    Some("running"),
                    "running",
                    &job.stage,
                    job.attempt_count,
                    "cancellation requested by user",
                )?;
            }
            status if status.is_terminal() => {}
            status => return Err(StoreError::IllegalTransition(status.as_str().into())),
        }
        let updated = read_job(&tx, owner_email, id)?.ok_or(StoreError::NotFound)?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn release_blob(
        &self,
        owner_email: &str,
        id: &str,
        now: i64,
    ) -> Result<Option<String>, StoreError> {
        validate_owner_and_id(owner_email, id)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job = read_job(&tx, owner_email, id)?.ok_or(StoreError::NotFound)?;
        if !job.status.is_terminal() {
            return Err(StoreError::IllegalTransition(job.status.as_str().into()));
        }
        if job.blob_released_at.is_some() {
            tx.commit()?;
            return Ok(None);
        }
        tx.execute(
            "UPDATE dsvire_jobs SET blob_released_at=?1, updated_at=?1 WHERE id=?2",
            params![now, id],
        )?;
        append_event(
            &tx,
            id,
            owner_email,
            now,
            Some(job.status.as_str()),
            job.status.as_str(),
            &job.stage,
            job.attempt_count,
            "source blob released",
        )?;
        tx.commit()?;
        Ok(Some(job.blob_path))
    }

    fn finish(
        &self,
        id: &str,
        token: &str,
        now: i64,
        action: WorkerAction<'_>,
    ) -> Result<(), StoreError> {
        validate_len("job id", id, 8, 128)?;
        validate_len("lease token", token, 8, 256)?;
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job = read_job_by_id(&tx, id)?.ok_or(StoreError::NotFound)?;
        if job.status != JobStatus::Running || lease_token(&tx, id)?.as_deref() != Some(token) {
            return Err(StoreError::LeaseLost);
        }
        if job.cancel_requested {
            set_terminal(
                &tx,
                &job,
                now,
                "cancelled",
                "cancelled",
                job.evidence_json.as_deref(),
                None,
                Some("cancelled"),
                Some("cancelled by user"),
            )?;
        } else {
            match action {
                WorkerAction::Retry { detail, .. } if job.attempt_count >= job.max_attempts => {
                    set_terminal(
                        &tx,
                        &job,
                        now,
                        "failed",
                        "failed",
                        None,
                        None,
                        Some("attempts_exhausted"),
                        Some(detail),
                    )?
                }
                WorkerAction::Retry {
                    available_at,
                    code,
                    detail,
                } => {
                    tx.execute(
                        "UPDATE dsvire_jobs SET status='queued', stage='retry_wait',
                         available_at=?1, lease_owner=NULL, lease_token=NULL, lease_expires_at=NULL,
                         error_code=?2, error_detail=?3, updated_at=?4 WHERE id=?5",
                        params![available_at.max(now), code, bounded(detail), now, id],
                    )?;
                    append_event(
                        &tx,
                        id,
                        &job.owner_email,
                        now,
                        Some("running"),
                        "queued",
                        "retry_wait",
                        job.attempt_count,
                        bounded(detail),
                    )?;
                }
                WorkerAction::Terminal(TerminalOutcome::Succeeded {
                    evidence_json,
                    revision_id,
                }) => set_terminal(
                    &tx,
                    &job,
                    now,
                    "succeeded",
                    "published",
                    Some(&evidence_json),
                    Some(&revision_id),
                    None,
                    None,
                )?,
                WorkerAction::Terminal(TerminalOutcome::Abstained { code, detail }) => {
                    set_terminal(
                        &tx,
                        &job,
                        now,
                        "abstained",
                        "abstained",
                        job.evidence_json.as_deref(),
                        None,
                        Some(&code),
                        Some(&detail),
                    )?
                }
                WorkerAction::Terminal(TerminalOutcome::Failed { code, detail }) => set_terminal(
                    &tx,
                    &job,
                    now,
                    "failed",
                    "failed",
                    job.evidence_json.as_deref(),
                    None,
                    Some(&code),
                    Some(&detail),
                )?,
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::LockUnavailable)
    }
}

#[allow(clippy::too_many_arguments)]
fn append_event(
    conn: &Connection,
    id: &str,
    owner: &str,
    at: i64,
    from: Option<&str>,
    to: &str,
    stage: &str,
    attempt: i64,
    detail: &str,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "INSERT INTO dsvire_job_events
         (job_id,owner_email,at,from_status,to_status,stage,attempt,detail)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![id, owner, at, from, to, stage, attempt, bounded(detail)],
    )?;
    Ok(())
}

fn recover_expired(conn: &Connection, now: i64) -> Result<(), rusqlite::Error> {
    let expired_ids = {
        let mut statement = conn.prepare(
            "SELECT id FROM dsvire_jobs
             WHERE status='running' AND lease_expires_at <= ?1 ORDER BY id",
        )?;
        let rows = statement.query_map(params![now], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    for id in expired_ids {
        let job = read_job_by_id(conn, &id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        if job.cancel_requested {
            set_terminal(
                conn,
                &job,
                now,
                "cancelled",
                "cancelled",
                job.evidence_json.as_deref(),
                None,
                Some("cancelled"),
                Some("worker lease expired after cancellation was requested"),
            )?;
        } else if job.attempt_count >= job.max_attempts {
            set_terminal(
                conn,
                &job,
                now,
                "failed",
                "failed",
                None,
                None,
                Some("lease_expired"),
                Some("worker lease expired after final attempt"),
            )?;
        } else {
            let changed = conn.execute(
                "UPDATE dsvire_jobs SET status='queued', stage='retry_wait', available_at=?1,
                 lease_owner=NULL, lease_token=NULL, lease_expires_at=NULL, updated_at=?1
                 WHERE id=?2 AND status='running'",
                params![now, id],
            )?;
            if changed != 1 {
                return Err(rusqlite::Error::ExecuteReturnedResults);
            }
            append_event(
                conn,
                &job.id,
                &job.owner_email,
                now,
                Some("running"),
                "queued",
                "retry_wait",
                job.attempt_count,
                "worker lease expired; job returned to queue",
            )?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn set_terminal(
    conn: &Connection,
    job: &Job,
    now: i64,
    status: &str,
    stage: &str,
    evidence: Option<&str>,
    revision: Option<&str>,
    code: Option<&str>,
    detail: Option<&str>,
) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE dsvire_jobs SET status=?1, stage=?2, evidence_json=?3, revision_id=?4,
         error_code=?5, error_detail=?6, lease_owner=NULL, lease_token=NULL,
         lease_expires_at=NULL, completed_at=?7, updated_at=?7 WHERE id=?8",
        params![
            status,
            stage,
            evidence,
            revision,
            code,
            detail.map(bounded),
            now,
            job.id
        ],
    )?;
    append_event(
        conn,
        &job.id,
        &job.owner_email,
        now,
        Some("running"),
        status,
        stage,
        job.attempt_count,
        detail.unwrap_or(""),
    )
}

fn lease_token(conn: &Connection, id: &str) -> Result<Option<String>, rusqlite::Error> {
    conn.query_row(
        "SELECT lease_token FROM dsvire_jobs WHERE id=?1",
        params![id],
        |row| row.get(0),
    )
}

fn lease_heartbeat_state(
    conn: &Connection,
    id: &str,
    token: &str,
) -> Result<LeaseHeartbeat, rusqlite::Error> {
    let state = conn
        .query_row(
            "SELECT status, lease_token, cancel_requested FROM dsvire_jobs WHERE id=?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(match state {
        Some((status, Some(current_token), true))
            if status == "running" && current_token == token =>
        {
            LeaseHeartbeat::CancelRequested
        }
        _ => LeaseHeartbeat::Lost,
    })
}

fn read_job(conn: &Connection, owner: &str, id: &str) -> Result<Option<Job>, rusqlite::Error> {
    conn.query_row(
        &format!("{} WHERE owner_email=?1 AND id=?2", SELECT_JOB),
        params![owner, id],
        map_job,
    )
    .optional()
}

fn read_job_by_id(conn: &Connection, id: &str) -> Result<Option<Job>, rusqlite::Error> {
    conn.query_row(&format!("{} WHERE id=?1", SELECT_JOB), params![id], map_job)
        .optional()
}

fn read_usage(conn: &Connection, owner_email: &str) -> Result<OwnerUsage, rusqlite::Error> {
    conn.query_row(
        "SELECT
           COALESCE(SUM(CASE WHEN status IN ('queued','running') THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN blob_released_at IS NULL THEN source_bytes ELSE 0 END), 0)
         FROM dsvire_jobs WHERE owner_email=?1",
        params![owner_email],
        |row| {
            Ok(OwnerUsage {
                active_jobs: row.get(0)?,
                retained_bytes: row.get(1)?,
            })
        },
    )
}

const SELECT_JOB: &str = "SELECT id,owner_email,project_id,design_id,manufacturer,mpn,package,
 datasheet_url,source_sha256,source_bytes,blob_path,idempotency_key,status,stage,
 attempt_count,max_attempts,available_at,cancel_requested,evidence_json,revision_id,
 error_code,error_detail,created_at,updated_at,completed_at,blob_released_at,traceparent FROM dsvire_jobs";

fn map_job(row: &rusqlite::Row<'_>) -> Result<Job, rusqlite::Error> {
    Ok(Job {
        id: row.get(0)?,
        trace: TraceContext::parse(&row.get::<_, String>(26)?)
            .ok_or(rusqlite::Error::InvalidQuery)?,
        owner_email: row.get(1)?,
        project_id: row.get(2)?,
        design_id: row.get(3)?,
        manufacturer: row.get(4)?,
        mpn: row.get(5)?,
        package: row.get(6)?,
        datasheet_url: row.get(7)?,
        source_sha256: row.get(8)?,
        source_bytes: row.get(9)?,
        blob_path: row.get(10)?,
        idempotency_key: row.get(11)?,
        status: JobStatus::parse(&row.get::<_, String>(12)?)?,
        stage: row.get(13)?,
        attempt_count: row.get(14)?,
        max_attempts: row.get(15)?,
        available_at: row.get(16)?,
        cancel_requested: row.get::<_, i64>(17)? != 0,
        evidence_json: row.get(18)?,
        revision_id: row.get(19)?,
        error_code: row.get(20)?,
        error_detail: row.get(21)?,
        created_at: row.get(22)?,
        updated_at: row.get(23)?,
        completed_at: row.get(24)?,
        blob_released_at: row.get(25)?,
    })
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, rusqlite::Error> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    for name in rows {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn backfill_trace_contexts(conn: &Connection) -> Result<(), rusqlite::Error> {
    let mut statement = conn.prepare("SELECT id FROM dsvire_jobs WHERE traceparent = ''")?;
    let ids = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);
    for id in ids {
        conn.execute(
            "UPDATE dsvire_jobs SET traceparent=?1 WHERE id=?2",
            params![TraceContext::generate().as_str(), id],
        )?;
    }
    Ok(())
}

fn bounded(value: &str) -> &str {
    let mut end = value.len().min(MAX_DETAIL_BYTES);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

fn same_request(job: &Job, new: &NewJob) -> bool {
    job.project_id == new.project_id
        && job.design_id == new.design_id
        && job.manufacturer == new.manufacturer
        && job.mpn == new.mpn
        && job.package == new.package
        && job.datasheet_url == new.datasheet_url
        && job.source_sha256 == new.source_sha256
        && job.source_bytes == new.source_bytes
        && job.max_attempts == new.max_attempts
}

fn validate_new_job(job: &NewJob) -> Result<(), StoreError> {
    validate_owner_and_id(&job.owner_email, &job.id)?;
    validate_len("project id", &job.project_id, 1, 128)?;
    validate_len("design id", &job.design_id, 1, 128)?;
    validate_len("manufacturer", &job.manufacturer, 1, 256)?;
    validate_len("MPN", &job.mpn, 1, 128)?;
    validate_len("package", &job.package, 1, 128)?;
    if let Some(url) = &job.datasheet_url {
        validate_len("datasheet URL", url, 1, 2_048)?;
    }
    if job.source_sha256.len() != 64
        || !job
            .source_sha256
            .bytes()
            .all(|value| value.is_ascii_digit() || (b'a'..=b'f').contains(&value))
    {
        return Err(StoreError::InvalidInput("source SHA-256"));
    }
    if job.source_bytes <= 0 {
        return Err(StoreError::InvalidInput("source byte count"));
    }
    validate_len("blob path", &job.blob_path, 1, 1_024)?;
    validate_len("idempotency key", &job.idempotency_key, 8, 128)?;
    if !(1..=20).contains(&job.max_attempts) {
        return Err(StoreError::InvalidInput("maximum attempts"));
    }
    Ok(())
}

fn validate_owner_and_id(owner_email: &str, id: &str) -> Result<(), StoreError> {
    validate_len("owner email", owner_email, 3, 320)?;
    validate_len("job id", id, 8, 128)
}

fn validate_code_and_detail(code: &str, detail: &str) -> Result<(), StoreError> {
    validate_len("error code", code, 1, 128)?;
    validate_bytes("error detail", detail, 0, MAX_DETAIL_BYTES)
}

fn validate_terminal_outcome(outcome: &TerminalOutcome) -> Result<(), StoreError> {
    match outcome {
        TerminalOutcome::Succeeded {
            evidence_json,
            revision_id,
        } => {
            validate_bytes("evidence JSON", evidence_json, 1, MAX_EVIDENCE_BYTES)?;
            serde_json::from_str::<serde_json::Value>(evidence_json)
                .map_err(|_| StoreError::InvalidInput("evidence JSON"))?;
            validate_len("revision id", revision_id, 1, 128)
        }
        TerminalOutcome::Abstained { code, detail } | TerminalOutcome::Failed { code, detail } => {
            validate_code_and_detail(code, detail)
        }
    }
}

fn validate_len(
    field: &'static str,
    value: &str,
    minimum: usize,
    maximum: usize,
) -> Result<(), StoreError> {
    validate_bytes(field, value, minimum, maximum)?;
    if value.chars().any(char::is_control) {
        return Err(StoreError::InvalidInput(field));
    }
    Ok(())
}

fn validate_bytes(
    field: &'static str,
    value: &str,
    minimum: usize,
    maximum: usize,
) -> Result<(), StoreError> {
    if !(minimum..=maximum).contains(&value.len()) {
        return Err(StoreError::InvalidInput(field));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::*;

    fn new_job(id: &str, owner: &str, key: &str) -> NewJob {
        NewJob {
            id: id.into(),
            trace: TraceContext::generate(),
            owner_email: owner.into(),
            project_id: "project-1".into(),
            design_id: "design-1".into(),
            manufacturer: "Texas Instruments".into(),
            mpn: "TPS5430DDAR".into(),
            package: "SO-PowerPAD-8".into(),
            datasheet_url: None,
            source_sha256: "a".repeat(64),
            source_bytes: 1024,
            blob_path: "blobs/job.pdf".into(),
            idempotency_key: key.into(),
            max_attempts: 3,
            now: 100,
        }
    }

    #[test]
    fn enqueue_is_tenant_scoped_and_idempotent() {
        let store = JobStore::open_in_memory().unwrap();
        assert!(matches!(
            store
                .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
                .unwrap(),
            EnqueueOutcome::Created(_)
        ));
        let duplicate = store
            .enqueue(&new_job("job-0002", "a@example.com", "request-0001"))
            .unwrap();
        assert!(matches!(duplicate, EnqueueOutcome::Existing(ref job) if job.id == "job-0001"));
        assert!(matches!(
            store
                .enqueue(&new_job("job-0003", "b@example.com", "request-0001"))
                .unwrap(),
            EnqueueOutcome::Created(_)
        ));
        assert!(store.get("b@example.com", "job-0001").unwrap().is_none());

        let mut conflicting = new_job("job-0004", "a@example.com", "request-0001");
        conflicting.source_sha256 = "b".repeat(64);
        assert!(matches!(
            store.enqueue(&conflicting),
            Err(StoreError::IdempotencyConflict)
        ));
    }

    #[test]
    fn listing_uses_tenant_scoped_stable_keyset_pagination() {
        let store = JobStore::open_in_memory().unwrap();
        for sequence in 1..=4 {
            store
                .enqueue(&new_job(
                    &format!("job-{sequence:04}"),
                    "a@example.com",
                    &format!("request-{sequence:04}"),
                ))
                .unwrap();
        }
        store
            .enqueue(&new_job("job-9999", "b@example.com", "request-9999"))
            .unwrap();

        let first = store
            .list("a@example.com", &JobScope::default(), None, 2)
            .unwrap();
        assert_eq!(
            first
                .jobs
                .iter()
                .map(|job| job.id.as_str())
                .collect::<Vec<_>>(),
            vec!["job-0004", "job-0003"]
        );
        let second = store
            .list(
                "a@example.com",
                &JobScope::default(),
                first.next_cursor.as_ref(),
                2,
            )
            .unwrap();
        assert_eq!(
            second
                .jobs
                .iter()
                .map(|job| job.id.as_str())
                .collect::<Vec<_>>(),
            vec!["job-0002", "job-0001"]
        );
        assert!(second.next_cursor.is_none());
        assert!(matches!(
            store.list("a@example.com", &JobScope::default(), None, 0),
            Err(StoreError::InvalidInput("page size"))
        ));

        let scoped = store
            .list(
                "a@example.com",
                &JobScope {
                    project_id: Some("project-1".into()),
                    design_id: Some("design-1".into()),
                },
                None,
                10,
            )
            .unwrap();
        assert_eq!(scoped.jobs.len(), 4);
        let empty = store
            .list(
                "a@example.com",
                &JobScope {
                    project_id: Some("other-project".into()),
                    design_id: None,
                },
                None,
                10,
            )
            .unwrap();
        assert!(empty.jobs.is_empty());
    }

    #[test]
    fn quotas_are_atomic_and_idempotent_retries_bypass_new_work_limits() {
        let store = JobStore::open_in_memory().unwrap();
        let quota = OwnerQuota {
            max_active_jobs: 1,
            max_retained_bytes: 2_048,
        };
        let first = new_job("job-0001", "a@example.com", "request-0001");
        store.enqueue_with_quota(&first, quota).unwrap();
        assert!(matches!(
            store.enqueue_with_quota(&new_job("job-0002", "a@example.com", "request-0002"), quota,),
            Err(StoreError::QuotaExceeded(QuotaKind::ActiveJobs))
        ));
        assert!(matches!(
            store.enqueue_with_quota(&first, quota),
            Ok(EnqueueOutcome::Existing(_))
        ));
        assert_eq!(
            store.usage("a@example.com").unwrap(),
            OwnerUsage {
                active_jobs: 1,
                retained_bytes: 1_024,
            }
        );
        assert_eq!(store.blob_paths().unwrap(), vec!["blobs/job.pdf"]);
        store.cancel("a@example.com", "job-0001", 101).unwrap();
        assert_eq!(
            store
                .release_blob("a@example.com", "job-0001", 102)
                .unwrap(),
            Some("blobs/job.pdf".into())
        );
        assert_eq!(
            store
                .release_blob("a@example.com", "job-0001", 103)
                .unwrap(),
            None
        );
        assert_eq!(store.usage("a@example.com").unwrap().retained_bytes, 0);
        assert!(store.blob_paths().unwrap().is_empty());
        assert_eq!(
            store
                .events("a@example.com", "job-0001")
                .unwrap()
                .last()
                .unwrap()
                .detail,
            "source blob released"
        );

        let too_large = new_job("job-0003", "b@example.com", "request-0003");
        assert!(matches!(
            store.enqueue_with_quota(
                &too_large,
                OwnerQuota {
                    max_active_jobs: 1,
                    max_retained_bytes: 512,
                },
            ),
            Err(StoreError::QuotaExceeded(QuotaKind::RetainedBytes))
        ));
    }

    #[test]
    fn queue_snapshot_is_global_bounded_and_tracks_retry_wait() {
        let store = JobStore::open_in_memory().unwrap();
        assert_eq!(store.queue_snapshot().unwrap(), QueueSnapshot::default());
        store
            .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
            .unwrap();
        store
            .enqueue(&new_job("job-0002", "b@example.com", "request-0002"))
            .unwrap();
        let lease = store
            .lease_next("worker-1", "token-0001", 100, 30)
            .unwrap()
            .unwrap();
        store
            .retry(&lease.job.id, "token-0001", 101, 110, "upstream", "retry")
            .unwrap();
        let snapshot = store.queue_snapshot().unwrap();
        assert_eq!(snapshot.queued, 2);
        assert_eq!(snapshot.running, 0);
        assert_eq!(snapshot.retry_wait, 1);
        assert_eq!(snapshot.oldest_queued_created_at, Some(100));
    }

    #[test]
    fn existing_v1_database_is_forward_migrated_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("jobs.sqlite3");
        let legacy = Connection::open(&path).unwrap();
        legacy.execute_batch(SCHEMA_V1).unwrap();
        legacy
            .execute(
                "INSERT INTO dsvire_jobs (
                id,owner_email,project_id,design_id,manufacturer,mpn,package,
                source_sha256,source_bytes,blob_path,idempotency_key,status,stage,
                max_attempts,available_at,created_at,updated_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,'queued','queued',3,100,100,100)",
                params![
                    "legacy-job",
                    "a@example.com",
                    "project-1",
                    "design-1",
                    "Acme",
                    "PART-1",
                    "QFN-8",
                    "a".repeat(64),
                    1024,
                    "objects/legacy.pdf",
                    "request-legacy"
                ],
            )
            .unwrap();
        drop(legacy);
        let store = JobStore::open(&path).unwrap();
        let migrated = store.get("a@example.com", "legacy-job").unwrap().unwrap();
        assert!(TraceContext::parse(migrated.trace.as_str()).is_some());
        store
            .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
            .unwrap();
        drop(store);
        let reopened = JobStore::open(&path).unwrap();
        assert_eq!(
            reopened
                .get("a@example.com", "job-0001")
                .unwrap()
                .unwrap()
                .blob_released_at,
            None
        );
        assert_eq!(
            reopened
                .lock()
                .unwrap()
                .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            4
        );
    }

    #[test]
    fn lease_retry_and_completion_require_the_current_token() {
        let store = JobStore::open_in_memory().unwrap();
        store
            .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
            .unwrap();
        let lease = store
            .lease_next("worker-1", "token-0001", 100, 30)
            .unwrap()
            .unwrap();
        assert_eq!(lease.job.attempt_count, 1);
        assert!(matches!(
            store.complete(
                "job-0001",
                "wrong-000",
                101,
                TerminalOutcome::Failed {
                    code: "x".into(),
                    detail: "x".into()
                }
            ),
            Err(StoreError::LeaseLost)
        ));
        store
            .retry("job-0001", "token-0001", 101, 110, "upstream", "retry")
            .unwrap();
        assert!(store
            .lease_next("worker-2", "token-0002", 109, 30)
            .unwrap()
            .is_none());
        let lease = store
            .lease_next("worker-2", "token-0002", 110, 30)
            .unwrap()
            .unwrap();
        assert_eq!(lease.job.attempt_count, 2);
        store
            .complete(
                "job-0001",
                "token-0002",
                111,
                TerminalOutcome::Succeeded {
                    evidence_json: "{}".into(),
                    revision_id: "gen_abc".into(),
                },
            )
            .unwrap();
        assert_eq!(
            store
                .get("a@example.com", "job-0001")
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Succeeded
        );
    }

    #[test]
    fn expired_lease_is_recovered_and_final_expiry_fails() {
        let store = JobStore::open_in_memory().unwrap();
        let mut job = new_job("job-0001", "a@example.com", "request-0001");
        job.max_attempts = 2;
        store.enqueue(&job).unwrap();
        store
            .lease_next("worker-1", "token-0001", 100, 5)
            .unwrap()
            .unwrap();
        let recovered = store
            .lease_next("worker-2", "token-0002", 105, 5)
            .unwrap()
            .unwrap();
        assert_eq!(recovered.job.attempt_count, 2);
        assert!(store
            .lease_next("worker-3", "token-0003", 110, 5)
            .unwrap()
            .is_none());
        assert_eq!(
            store
                .get("a@example.com", "job-0001")
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Failed
        );
        let events = store.events("a@example.com", "job-0001").unwrap();
        assert_eq!(
            events
                .iter()
                .map(|event| (event.from_status, event.to_status))
                .collect::<Vec<_>>(),
            vec![
                (None, JobStatus::Queued),
                (Some(JobStatus::Queued), JobStatus::Running),
                (Some(JobStatus::Running), JobStatus::Queued),
                (Some(JobStatus::Queued), JobStatus::Running),
                (Some(JobStatus::Running), JobStatus::Failed),
            ]
        );
    }

    #[test]
    fn cancellation_is_immediate_when_queued_and_cooperative_when_running() {
        let store = JobStore::open_in_memory().unwrap();
        store
            .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
            .unwrap();
        let cancelled = store.cancel("a@example.com", "job-0001", 101).unwrap();
        assert_eq!(cancelled.status, JobStatus::Cancelled);

        store
            .enqueue(&new_job("job-0002", "a@example.com", "request-0002"))
            .unwrap();
        store
            .lease_next("worker", "token-0001", 102, 30)
            .unwrap()
            .unwrap();
        let pending = store.cancel("a@example.com", "job-0002", 103).unwrap();
        assert_eq!(pending.status, JobStatus::Running);
        assert!(pending.cancel_requested);
        store
            .retry("job-0002", "token-0001", 104, 110, "upstream", "ignored")
            .unwrap();
        assert_eq!(
            store
                .get("a@example.com", "job-0002")
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Cancelled
        );
        let events = store.events("a@example.com", "job-0002").unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[2].from_status, Some(JobStatus::Running));
        assert_eq!(events[2].to_status, JobStatus::Running);
        assert_eq!(events[3].to_status, JobStatus::Cancelled);
    }

    #[test]
    fn heartbeat_distinguishes_extension_cancellation_and_fencing() {
        let store = JobStore::open_in_memory().unwrap();
        store
            .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
            .unwrap();
        store
            .lease_next("worker", "token-0001", 100, 30)
            .unwrap()
            .unwrap();

        assert_eq!(
            store
                .heartbeat("job-0001", "token-0001", "retrieving", 101, 30)
                .unwrap(),
            LeaseHeartbeat::Extended { expires_at: 131 }
        );
        assert_eq!(
            store
                .heartbeat("job-0001", "stale-token", "retrieving", 102, 30)
                .unwrap(),
            LeaseHeartbeat::Lost
        );

        store.cancel("a@example.com", "job-0001", 103).unwrap();
        assert_eq!(
            store
                .heartbeat("job-0001", "token-0001", "retrieving", 104, 30)
                .unwrap(),
            LeaseHeartbeat::CancelRequested
        );
        store
            .acknowledge_cancellation("job-0001", "token-0001", 105)
            .unwrap();
        assert_eq!(
            store
                .get("a@example.com", "job-0001")
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Cancelled
        );
    }

    #[test]
    fn evidence_is_persisted_before_extraction_and_survives_cancellation() {
        let store = JobStore::open_in_memory().unwrap();
        store
            .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
            .unwrap();
        store
            .lease_next("worker", "token-0001", 100, 30)
            .unwrap()
            .unwrap();
        assert_eq!(
            store
                .record_evidence("job-0001", "token-0001", r#"{"pages":[]}"#, 101, 30)
                .unwrap(),
            LeaseHeartbeat::Extended { expires_at: 131 }
        );
        let persisted = store.get("a@example.com", "job-0001").unwrap().unwrap();
        assert_eq!(persisted.stage, "extracting");
        assert_eq!(persisted.evidence_json.as_deref(), Some(r#"{"pages":[]}"#));

        store.cancel("a@example.com", "job-0001", 102).unwrap();
        store
            .acknowledge_cancellation("job-0001", "token-0001", 103)
            .unwrap();
        let cancelled = store.get("a@example.com", "job-0001").unwrap().unwrap();
        assert_eq!(cancelled.status, JobStatus::Cancelled);
        assert_eq!(cancelled.evidence_json.as_deref(), Some(r#"{"pages":[]}"#));
    }

    #[test]
    fn persisted_evidence_survives_abstention_and_failure() {
        for (sequence, outcome) in [
            (
                1,
                TerminalOutcome::Abstained {
                    code: "insufficient_evidence".into(),
                    detail: "safe abstention".into(),
                },
            ),
            (
                2,
                TerminalOutcome::Failed {
                    code: "publication_contract".into(),
                    detail: "invalid deterministic output".into(),
                },
            ),
        ] {
            let store = JobStore::open_in_memory().unwrap();
            let id = format!("job-{sequence:04}");
            let key = format!("request-{sequence:04}");
            store.enqueue(&new_job(&id, "a@example.com", &key)).unwrap();
            store
                .lease_next("worker", "token-0001", 100, 30)
                .unwrap()
                .unwrap();
            store
                .record_evidence(&id, "token-0001", r#"{"pages":[]}"#, 101, 30)
                .unwrap();
            store.complete(&id, "token-0001", 102, outcome).unwrap();
            assert_eq!(
                store
                    .get("a@example.com", &id)
                    .unwrap()
                    .unwrap()
                    .evidence_json
                    .as_deref(),
                Some(r#"{"pages":[]}"#)
            );
        }
    }

    #[test]
    fn expired_work_is_recovered_after_process_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("jobs.sqlite3");
        {
            let store = JobStore::open(&path).unwrap();
            store
                .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
                .unwrap();
            store
                .lease_next("worker-1", "token-0001", 100, 5)
                .unwrap()
                .unwrap();
        }

        let reopened = JobStore::open(&path).unwrap();
        let lease = reopened
            .lease_next("worker-2", "token-0002", 105, 30)
            .unwrap()
            .unwrap();
        assert_eq!(lease.job.attempt_count, 2);
        let events = reopened.events("a@example.com", "job-0001").unwrap();
        assert_eq!(events.len(), 4);
        assert!(events[2].detail.contains("returned to queue"));
    }

    #[test]
    fn independent_workers_cannot_claim_the_same_job() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("jobs.sqlite3");
        JobStore::open(&path)
            .unwrap()
            .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
            .unwrap();
        let first_store = JobStore::open(&path).unwrap();
        let second_store = JobStore::open(&path).unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let first_barrier = Arc::clone(&barrier);
        let first = std::thread::spawn(move || {
            first_barrier.wait();
            first_store
                .lease_next("worker-1", "token-0001", 100, 30)
                .unwrap()
                .is_some()
        });
        let second = std::thread::spawn(move || {
            barrier.wait();
            second_store
                .lease_next("worker-2", "token-0002", 100, 30)
                .unwrap()
                .is_some()
        });
        assert_ne!(first.join().unwrap(), second.join().unwrap());
    }

    #[test]
    fn durable_store_uses_concurrent_wal_with_bounded_sync_policy() {
        let directory = tempfile::tempdir().unwrap();
        let store = JobStore::open(&directory.path().join("jobs.sqlite3")).unwrap();
        let connection = store.lock().unwrap();
        let journal: String = connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        let synchronous: i64 = connection
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        assert_eq!(journal.to_ascii_lowercase(), "wal");
        assert_eq!(synchronous, 1, "SQLite NORMAL is numeric value 1");
    }

    #[test]
    fn invalid_or_oversized_values_fail_before_sql_execution() {
        let store = JobStore::open_in_memory().unwrap();
        let mut job = new_job("job-0001", "a@example.com", "request-0001");
        job.source_sha256 = "G".repeat(64);
        assert!(matches!(
            store.enqueue(&job),
            Err(StoreError::InvalidInput("source SHA-256"))
        ));

        let valid = new_job("job-0001", "a@example.com", "request-0001");
        store.enqueue(&valid).unwrap();
        store
            .lease_next("worker", "token-0001", 100, 30)
            .unwrap()
            .unwrap();
        assert!(matches!(
            store.complete(
                "job-0001",
                "token-0001",
                101,
                TerminalOutcome::Succeeded {
                    evidence_json: "x".repeat(MAX_EVIDENCE_BYTES + 1),
                    revision_id: "revision-1".into(),
                }
            ),
            Err(StoreError::InvalidInput("evidence JSON"))
        ));
        assert!(matches!(
            store.complete(
                "job-0001",
                "token-0001",
                101,
                TerminalOutcome::Succeeded {
                    evidence_json: "not-json".into(),
                    revision_id: "revision-1".into(),
                }
            ),
            Err(StoreError::InvalidInput("evidence JSON"))
        ));
    }

    #[test]
    fn database_rejects_illegal_transitions_and_event_mutation() {
        let store = JobStore::open_in_memory().unwrap();
        store
            .enqueue(&new_job("job-0001", "a@example.com", "request-0001"))
            .unwrap();
        let conn = store.conn.lock().unwrap();
        assert!(conn
            .execute(
                "UPDATE dsvire_jobs SET status='succeeded' WHERE id=?1",
                params!["job-0001"],
            )
            .is_err());
        assert!(conn
            .execute(
                "UPDATE dsvire_job_events SET detail='tampered' WHERE job_id=?1",
                params!["job-0001"],
            )
            .is_err());
        assert!(conn
            .execute(
                "DELETE FROM dsvire_job_events WHERE job_id=?1",
                params!["job-0001"],
            )
            .is_err());
    }
}
