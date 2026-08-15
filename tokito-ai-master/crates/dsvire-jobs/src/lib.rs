//! Durable DS-ViRe job state and transactional worker leases.

mod store;
mod trace;

pub use store::{
    EnqueueOutcome, Job, JobEvent, JobPage, JobScope, JobStatus, JobStore, Lease, LeaseHeartbeat,
    ListCursor, NewJob, OwnerQuota, OwnerUsage, QueueSnapshot, QuotaKind, StoreError,
    TerminalOutcome, MAX_EVIDENCE_BYTES,
};
pub use trace::{TraceContext, TRACEPARENT_HEADER};

use serde::Serialize;

/// Sanitized job state projected to project/design realtime sync. Evidence and
/// storage paths deliberately stay behind the authenticated job API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JobUpdate {
    pub id: String,
    pub trace_id: String,
    pub project_id: String,
    pub design_id: String,
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
    pub status: JobStatus,
    pub stage: String,
    pub attempt_count: i64,
    pub max_attempts: i64,
    pub cancel_requested: bool,
    pub revision_id: Option<String>,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
}

impl From<&Job> for JobUpdate {
    fn from(job: &Job) -> Self {
        Self {
            id: job.id.clone(),
            trace_id: job.trace.trace_id().to_owned(),
            project_id: job.project_id.clone(),
            design_id: job.design_id.clone(),
            manufacturer: job.manufacturer.clone(),
            mpn: job.mpn.clone(),
            package: job.package.clone(),
            status: job.status,
            stage: job.stage.clone(),
            attempt_count: job.attempt_count,
            max_attempts: job.max_attempts,
            cancel_requested: job.cancel_requested,
            revision_id: job.revision_id.clone(),
            error_code: job.error_code.clone(),
            error_detail: job.error_detail.clone(),
            created_at: job.created_at,
            updated_at: job.updated_at,
            completed_at: job.completed_at,
        }
    }
}

/// Optional process-local bridge into the ordered project/design journal.
pub trait JobUpdateSink: Send + Sync {
    fn publish(&self, owner_email: &str, update: &JobUpdate) -> Result<(), String>;
}
