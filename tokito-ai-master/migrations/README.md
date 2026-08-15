Reviewable SQLite schemas live here and are embedded by the store that owns each
database. Released migration files are immutable: add a numbered forward
migration instead of editing an already-deployed schema.

- `generated_*`: immutable generated-symbol revisions and publication audit.
- `dsvire_jobs_*`: durable upload/indexing jobs, worker leases, and append-only
  transition events.
