PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS dsvire_jobs (
    id                 TEXT PRIMARY KEY,
    owner_email        TEXT NOT NULL,
    project_id         TEXT NOT NULL,
    design_id          TEXT NOT NULL,
    manufacturer       TEXT NOT NULL,
    mpn                TEXT NOT NULL,
    package            TEXT NOT NULL,
    datasheet_url      TEXT,
    source_sha256      TEXT NOT NULL,
    source_bytes       INTEGER NOT NULL CHECK (source_bytes > 0),
    blob_path          TEXT NOT NULL,
    idempotency_key    TEXT NOT NULL,
    status             TEXT NOT NULL CHECK (status IN (
                           'queued','running','succeeded','abstained','failed','cancelled')),
    stage              TEXT NOT NULL,
    attempt_count      INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    max_attempts       INTEGER NOT NULL CHECK (max_attempts BETWEEN 1 AND 20),
    available_at       INTEGER NOT NULL,
    lease_owner        TEXT,
    lease_token        TEXT,
    lease_expires_at   INTEGER,
    cancel_requested   INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0,1)),
    evidence_json      TEXT,
    revision_id        TEXT,
    error_code         TEXT,
    error_detail       TEXT,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    completed_at       INTEGER,
    UNIQUE (owner_email, idempotency_key),
    CHECK ((status = 'running') =
           (lease_owner IS NOT NULL AND lease_token IS NOT NULL AND lease_expires_at IS NOT NULL)),
    CHECK (length(id) BETWEEN 8 AND 128),
    CHECK (length(owner_email) BETWEEN 3 AND 320),
    CHECK (length(project_id) BETWEEN 1 AND 128),
    CHECK (length(design_id) BETWEEN 1 AND 128),
    CHECK (length(manufacturer) BETWEEN 1 AND 256),
    CHECK (length(mpn) BETWEEN 1 AND 128),
    CHECK (length(package) BETWEEN 1 AND 128),
    CHECK (datasheet_url IS NULL OR length(datasheet_url) BETWEEN 1 AND 2048),
    CHECK (length(source_sha256) = 64 AND source_sha256 NOT GLOB '*[^0-9a-f]*'),
    CHECK (length(blob_path) BETWEEN 1 AND 1024),
    CHECK (length(idempotency_key) BETWEEN 8 AND 128),
    CHECK (length(stage) BETWEEN 1 AND 64),
    CHECK (evidence_json IS NULL OR length(CAST(evidence_json AS BLOB)) <= 2097152),
    CHECK (revision_id IS NULL OR length(revision_id) BETWEEN 1 AND 128),
    CHECK (error_code IS NULL OR length(error_code) BETWEEN 1 AND 128),
    CHECK (error_detail IS NULL OR length(CAST(error_detail AS BLOB)) <= 2048)
);

CREATE INDEX IF NOT EXISTS idx_dsvire_jobs_claim
    ON dsvire_jobs(status, available_at, created_at);
CREATE INDEX IF NOT EXISTS idx_dsvire_jobs_owner
    ON dsvire_jobs(owner_email, created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_dsvire_jobs_lease
    ON dsvire_jobs(status, lease_expires_at);

CREATE TABLE IF NOT EXISTS dsvire_job_events (
    seq          INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id       TEXT NOT NULL REFERENCES dsvire_jobs(id),
    owner_email  TEXT NOT NULL,
    at           INTEGER NOT NULL,
    from_status  TEXT,
    to_status    TEXT NOT NULL,
    stage        TEXT NOT NULL,
    attempt      INTEGER NOT NULL,
    detail       TEXT NOT NULL DEFAULT '',
    CHECK (length(job_id) BETWEEN 8 AND 128),
    CHECK (length(owner_email) BETWEEN 3 AND 320),
    CHECK (from_status IS NULL OR from_status IN (
               'queued','running','succeeded','abstained','failed','cancelled')),
    CHECK (to_status IN (
               'queued','running','succeeded','abstained','failed','cancelled')),
    CHECK (length(stage) BETWEEN 1 AND 64),
    CHECK (attempt >= 0),
    CHECK (length(CAST(detail AS BLOB)) <= 2048)
);

CREATE INDEX IF NOT EXISTS idx_dsvire_job_events_job
    ON dsvire_job_events(job_id, seq);

CREATE TRIGGER IF NOT EXISTS dsvire_jobs_legal_status_transition
BEFORE UPDATE OF status ON dsvire_jobs
WHEN NEW.status <> OLD.status AND NOT (
    (OLD.status = 'queued' AND NEW.status IN ('running', 'cancelled')) OR
    (OLD.status = 'running' AND NEW.status IN (
        'queued', 'succeeded', 'abstained', 'failed', 'cancelled'))
)
BEGIN
    SELECT RAISE(ABORT, 'illegal dsvire job status transition');
END;

CREATE TRIGGER IF NOT EXISTS dsvire_job_events_no_update
BEFORE UPDATE ON dsvire_job_events
BEGIN
    SELECT RAISE(ABORT, 'dsvire job events are append-only');
END;

CREATE TRIGGER IF NOT EXISTS dsvire_job_events_no_delete
BEFORE DELETE ON dsvire_job_events
BEGIN
    SELECT RAISE(ABORT, 'dsvire job events are append-only');
END;
