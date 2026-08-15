# DS-ViRe upload API

This crate is the public Tokito Cloud boundary for authenticated datasheet
uploads and job management. The API binary mounts it under `/v1/dsvire/*`.

Security and durability invariants:

- JWT claims, never request fields, define tenant ownership.
- Multipart files are streamed with configurable and compiled hard limits.
- Uploaded names and paths are ignored; UUID job ids select managed paths.
- PDF header/footer structure and SHA-256 are established before enqueue.
- A file is synced and atomically renamed before its durable job becomes
  claimable. New objects are removed on duplicate, conflict, or quota failure.
- Startup reconciliation removes only age-gated temporary/unreferenced files
  and never follows database paths outside the managed object directory.
- Blocking SQLite work runs through `spawn_blocking`.
- Public responses omit owner email, blob path, and idempotency key.
- Cancellation and terminal source release preserve the append-only job audit.

The store supports independent worker processes on one host and persistent
SQLite WAL volume. This is an at-least-once system; worker-side publication must
also be idempotent. It is not a multi-region database contract.
