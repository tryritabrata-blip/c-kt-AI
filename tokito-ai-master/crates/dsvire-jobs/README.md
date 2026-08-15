# DS-ViRe jobs

This crate owns the durable state machine for user-submitted datasheet indexing
work. It deliberately contains no HTTP or model code: API handlers enqueue and
read tenant-scoped jobs, while workers claim them through fenced leases.

## State and delivery contract

```text
queued -> running -> succeeded
                  -> abstained
                  -> failed
                  -> cancelled
        running -> queued (retry or stale-lease recovery)
queued  -> cancelled
```

- Enqueue and lease claims use `BEGIN IMMEDIATE`, so independent processes on
  the same SQLite WAL database cannot claim one row concurrently.
- A lease token fences late workers. Heartbeat, retry, and completion only
  succeed for the current token.
- Delivery is at least once. Publication and other external effects must use
  the job/source identity as their own idempotency key; this store does not
  claim distributed exactly-once execution.
- Expired leases return to the queue until the bounded attempt count is
  exhausted. Cancellation is immediate while queued and cooperative while a
  worker owns the lease.
- Every state change, stale recovery, and cancellation request is recorded in
  an append-only event table. SQLite triggers reject illegal status transitions
  and event mutation.
- Owner-scoped reads and keyset pagination prevent cross-tenant enumeration.
  The API layer remains responsible for authenticating that owner.
- Terminal source release is audited and idempotent. It frees retained-byte
  quota without deleting job, evidence, or transition history.

## Durability boundary

The current production target is one host with a persistent SQLite WAL volume;
multiple worker processes on that host are supported. This is not a claim of
multi-region or network-filesystem safety. Move the contract to a transactional
server database before introducing multiple database hosts.

Callers must run store operations outside async executor threads, write an
uploaded blob atomically before enqueueing, and remove a newly written orphan
if enqueue resolves to an existing idempotent request. Blob lifecycle and
retention are owned by the upload service, not this crate.

## Schema changes and rollback

Schemas are embedded from `migrations/`. Never edit a migration after it ships;
add the next numbered forward migration. Back up the database before a release
that changes schema. Application rollback leaves newly created tables in place
because the previous binary does not access them; destructive down-migrations
are intentionally not run automatically.
