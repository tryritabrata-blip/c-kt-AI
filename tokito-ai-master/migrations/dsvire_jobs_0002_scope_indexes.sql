CREATE INDEX IF NOT EXISTS idx_dsvire_jobs_owner_project
    ON dsvire_jobs(owner_email, project_id, created_at DESC, id DESC);

CREATE INDEX IF NOT EXISTS idx_dsvire_jobs_owner_design
    ON dsvire_jobs(owner_email, project_id, design_id, created_at DESC, id DESC);
