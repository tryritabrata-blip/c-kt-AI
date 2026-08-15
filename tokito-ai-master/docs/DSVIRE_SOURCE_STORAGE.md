# DS-ViRe source storage contract

Tokito Cloud owns user-uploaded datasheet source objects. DS-ViRe receives a
bounded authenticated stream from Cloud; Desktop, Companion, and public clients
never receive a storage key or direct filesystem/object-store credential.

## Ownership and authorization

- The authenticated Tokito account is the durable job owner. Every job read,
  list, cancel, and explicit source-release operation includes that owner in the
  database lookup, so another tenant receives `404`, not an enumerable object.
- `project_id` and `design_id` scope projections and UX state. They do not
  replace tenant authorization.
- Blob keys are generated from Cloud job UUIDs as one normalized
  `objects/<job-id>.pdf` component. Caller filenames and paths never become
  managed keys; traversal and nested paths are rejected.

## Lifecycle

1. Cloud streams the multipart body into a unique `tmp/<job-id>.part`, enforcing
   the request limit while computing SHA-256 and validating the PDF envelope.
2. The file is synced, atomically renamed to `objects/<job-id>.pdf`, and the
   object directory is synced before the durable job is enqueued.
3. Atomic per-owner admission checks both active-job count and retained bytes.
   A quota failure or idempotent replay removes the newly published orphan.
4. A worker opens the recorded key, verifies regular-file type, maximum and
   exact size, and SHA-256, then streams the same rewound file handle.
5. Terminal success, abstention, failure, or cancellation releases the object
   by default. Release is owner-scoped, audited, idempotent, and frees retained
   byte quota without deleting job/evidence/history.
6. `TOKITO_AI_DSVIRE_RETAIN_SOURCES=true` is an explicit operator policy
   override. Retained terminal sources remain quota-accounted and an owner may
   release one through `DELETE /v1/dsvire/jobs/{id}/source`.

Startup reconciliation removes aged temporary files and aged unreferenced
objects after `TOKITO_AI_DSVIRE_ORPHAN_GRACE_SECONDS`; it never removes a
referenced object. Missing referenced objects degrade readiness and are exposed
by health/metrics. The default grace is 24 hours, avoiding deletion of a file
published immediately before a crash and not yet enqueued.

## Production durability boundary

The current production target is one Cloud host. `TOKITO_AI_DATA_DIR=/data`
places the job database and `dsvire-uploads` tree on the persistent `ai-data`
Docker volume in both production manifests. Multiple worker processes on that
host share the transactional SQLite WAL store and local object tree; this is
not a multi-host or network-filesystem claim.

`tokito-ai-backup` snapshots the job database and every retained source into a
versioned per-file SHA-256 manifest. Verification/restore reject missing or
digest-mismatched referenced objects. A short write quiesce is required for a
point-in-time database/blob checkpoint.

The source volume is mounted read-write for backup because SQLite's online
backup API requires normal database locking/open semantics; read-only Docker
mounts can fail even though the tool does not mutate application rows or
blobs. During a quiesced checkpoint Cloud is stopped and the backup tool is the
only process accessing that volume.

The archive is not encrypted and automated encrypted off-host replication is
not yet deployed. That disaster-recovery limitation is tracked separately as
DSV-012; it does not make an unimplemented S3-compatible backend part of this
single-host contract. Introduce a backend abstraction only with a real second
backend and equivalent atomicity, integrity, authorization, lifecycle,
reconciliation, backup, and failure-injection tests—never as a stub.
