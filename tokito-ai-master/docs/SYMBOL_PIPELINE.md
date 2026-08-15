# Datasheet → symbol: the tokito-ai stages

The worker, extractor, and ingestion crates implement the middle of the pipeline frozen in
[`tokito-dsvire/docs/CONTRACTS.md`](https://github.com/TokitoAI/tokito-dsvire/blob/main/docs/CONTRACTS.md)
and planned in `docs/HACKATHON_SLICE.md`:

```text
DS-ViRe evidence bundle
  ─▶ symbol-extractor      (this repo, Wave B.1)  vision reading  → tokito.symbol-spec.v1
  ─▶ tokito-catalog         compiler              deterministic    → .tokito_sym
  ─▶ catalog-ingestion     (this repo, Wave C.1)  publish          → generated revision
  ─▶ tokito-mcp             pack --generated       sync             → hosted catalog
  ─▶ Tokito desktop         resolve_by_mpn         place
```

The rule these stages are built around:

> Models interpret datasheet evidence. Deterministic code constructs symbols.

## `symbol-extractor` (B.1)

`tokito-symbol-extractor extract --evidence <bundle.json> --out <spec.json>`

Reads the evidence bundle's **verified** crops with a vision model and emits a
`tokito.symbol-spec.v1`. Two independent readings are taken — the package pinout
drawing and the pin-function table — and must agree before anything is written.

What the model is *not* allowed to decide:

| Field | Source |
|---|---|
| `manufacturer`, `mpn`, `package` | copied verbatim from the evidence bundle |
| `provenance.*` | stamped by the extractor from the bundle digest and crate version |
| `properties.datasheet` | `--datasheet-url` (operator), never the model — see gaps |
| geometry | does not exist at this layer; the compiler derives it |

Reconciliation authority per field, and the conflict rules, are documented in
`crates/symbol-extractor/src/reconcile.rs`.

### Invocation

| Variable / flag | Purpose |
|---|---|
| `ANTHROPIC_API_KEY` (or `TOKITO_AI_EXTRACTOR_API_KEY`) | required |
| `--crop-root` / `TOKITO_DSVIRE_CROP_ROOT` | directory holding the evidence crops |
| `--model` / `TOKITO_AI_EXTRACTOR_MODEL` | default `claude-sonnet-5` |
| `--datasheet-url`, `--footprint` | operator-supplied spec properties |
| `--max-tokens`, `--base-url` | output ceiling, API base override |

Exit codes: `0` wrote a spec, `2` bad invocation, `3` abstained, `4` evidence
rejected / readings conflicted / spec invalid, `5` configuration or transport.

### Crops

The bundle's `crop_uri` values (`dsvire://fixture/<slug>/<region>.webp`) resolve
under `--crop-root`, and **every load is checked against the region's
`content_hash`** — a crop whose bytes do not match the digest is refused, because
pins read from it would carry a citation to a different picture.

The crops are not committed to `tokito-dsvire` (they are derivative works of
vendor datasheets). Materialize them first:

```bash
cd ../tokito-dsvire && python3 scripts/build_fixture.py tps5430ddar
# crops land in tokito-dsvire/fixtures/crops/<slug>/
```

### Determinism, stated honestly

The slice plan asks for a deterministic extractor ("temperature 0, seed set where
supported"). On the models that support the structured-output contract this crate
depends on, **sampling parameters are rejected with a 400** — there is no
temperature or seed to set, and this crate does not pretend the model boundary is
bit-deterministic. What holds instead:

- two independent readings must agree on every semantic field, so a one-off
  misread fails loudly rather than publishing;
- an unchanged spec always compiles to byte-identical `.tokito_sym`
  (`tokito-catalog`'s golden gate), so it always lands on the same `revision_id`.

A run whose readings differ is an error, never a coin flip between them.

## `dsvire-worker`

Source-object ownership, authorization, retention, reconciliation, and the
single-host durability boundary are specified in
[`DSVIRE_SOURCE_STORAGE.md`](DSVIRE_SOURCE_STORAGE.md).

The API starts a bounded in-process pool when the DS-ViRe URL, service token,
crop root, and extractor key are configured. Jobs are claimed transactionally
from `dsvire-jobs.sqlite3`; opaque lease tokens fence stale workers, and leases
are renewed during retrieval, extraction, and publication. Shutdown stops new
claims and returns interrupted work to the queue.

For every attempt the worker:

1. opens the exact managed source object and verifies its recorded size and
   SHA-256 before streaming that same file handle;
2. calls the private DS-ViRe endpoint with a service bearer and bounded response;
3. validates the evidence schema and exact job identity/digest, then persists
   the bundle before any model call;
4. runs the two-pass extractor against hash-verified crops;
5. compiles and inserts through the idempotent generated-symbol store;
6. records success, safe abstention, bounded retry, or permanent failure; and
7. releases the source PDF after terminal outcomes unless an explicit retention
   policy enables `TOKITO_AI_DSVIRE_RETAIN_SOURCES`.

Transport timeouts, admission pressure, server failures, and temporarily missing
crops retry with bounded exponential backoff. Identity/digest mismatches,
malformed contracts, and authentication failures fail permanently. Insufficient
or conflicting evidence is a first-class abstention, never a guessed symbol.

## `catalog-ingestion` (C.1)

Two authenticated routes, mounted by `crates/api`:

```text
POST /v1/generated/ingest       { "spec": …, "evidence": … }
GET  /v1/generated/{revision_id}
```

Enabled when `TOKITO_AI_JWT_SECRET` is set and `generated.sqlite` opens under
`TOKITO_AI_DATA_DIR`; otherwise both answer `503 {"status":"ingestion_unavailable"}`.

What a publish enforces, in order:

1. the evidence bundle validates (before the spec is trusted against it);
2. the spec validates, and every pin citation resolves in that bundle;
3. the spec's identity **equals** the datasheet's identity — an extractor that
   drifted here would publish a correct symbol under the wrong part number;
4. the spec compiles; the revision id is the sha256 of the compiled bytes;
5. the row is written immutably (enforced by SQLite triggers, not just by code);
6. an audit row is appended — including for rejections.

### Responses

| Status | Meaning |
|---|---|
| `201` | published; body carries `revision_id`, `content_hash`, `provenance` |
| `200` | idempotency hit — same `(source_hash, extractor_version, compiler_version)` triple, `"created": false` |
| `401` / `429` | unauthenticated / rate limited (`retry_after_seconds`) |
| `409` | `determinism_conflict` — that triple already published *different* bytes |
| `422` | `evidence_rejected`, `spec_invalid`, `extraction_abstained`, `reconciliation_failed`, `compiler_failed`, `multi_unit_unsupported` |

`GET` returns the manifest plus the `.tokito_sym` text, so the sync step can work
over HTTP instead of reaching into the SQLite file.

Schema: `migrations/generated_0001_init.sql`.

## Manual pipeline verification

```bash
# 1. tokito-ai API with ingestion enabled
TOKITO_AI_JWT_SECRET=… TOKITO_AI_DATA_DIR=./data cargo run -p tokito-ai-api

# 2. the pipeline, from tokito-dsvire
export TOKITO_EXTRACT_CMD="tokito-symbol-extractor"
export TOKITO_DSVIRE_CROP_ROOT="$PWD/fixtures/crops"
export ANTHROPIC_API_KEY=…
export TOKITO_AI_URL=http://localhost:8080
export TOKITO_AI_TOKEN=…            # a Tokito Cloud JWT
python3 scripts/demo_run.py tps5430ddar --stages extract compile ingest
```

## Known gaps

Deliberate, and each one fails loudly rather than degrading quietly:

- **Crops use a shared private volume.** Production DS-ViRe writes immutable
  evidence packs and the AI service mounts them read-only. A missing crop is a
  retryable availability failure; a digest mismatch is a permanent integrity
  failure. Neither path falls back to model knowledge.
- **No datasheet URL in the evidence schema.** `dsvire.symbol-evidence.v2` carries
  the datasheet's digest and id but not its URL, so the URL is operator-supplied
  via `--datasheet-url` or left empty. The model is never asked for it.
- **Multi-unit parts are refused.** Pipeline doc §6.3 wants them marked
  unavailable rather than flattened; since a revision id is derived from compiled
  bytes and the current `Symbol` cannot express units, ingestion returns
  `422 multi_unit_unsupported` and audits it. Fixing this properly means teaching
  `Symbol` about units first.
- **The rate limiter is in-process.** Correct per replica, not across a fleet.
- **Sync is a separate step.** `tokito-mcp-pack --generated` (Wave C.2) moves
  published revisions into the served catalog; ingestion does not push.
