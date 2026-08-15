# Datasheet visual retrieval (DS-ViRe)

**Why:** Finding pinouts, package drawings, timing graphs, and reference circuits inside long PDF datasheets is a core EDA/Tokito blocker. Text RAG fails on figures; dumping full PDFs into VLMs does not scale. The program is a production system plus research track, not a ColPali wrapper.

**Canonical spec (public):** [`TokitoAI/tokito-dsvire`](https://github.com/TokitoAI/tokito-dsvire) / [`TECHNICAL_BIBLE.md`](https://github.com/TokitoAI/tokito-dsvire/blob/main/docs/TECHNICAL_BIBLE.md).  
**Internal plans (private):** [docs/DSVIRE_INTERNAL.md](../docs/DSVIRE_INTERNAL.md) (papers, board, Tokito wiring).  
**Pointer:** [docs/DATASHEET_VISUAL_RETRIEVAL.md](../docs/DATASHEET_VISUAL_RETRIEVAL.md).

**How to apply:**

- Do not implement ad-hoc "embed the PDF with ColPali" inside `tokito-native`. Follow the public bible: offline index workers to packs to thin query path; figures/regions as the atomic unit; text as gate + pin lexicon.
- OSS home is `TokitoAI/tokito-dsvire`. Tokito consumes via API/MCP + optional local packs.
- The hosted service boundary is deployed as immutable releases
  `tokito-dsvire:v0.5.0` (manifest digest
  `sha256:b462024accf897fb2ef35c1710b42c94896a8a248efb750785323dd78bef0ed1`)
  and `tokito-ai:v0.9.4` (manifest digest
  `sha256:a8f2808c5f9993b2022ed5e57647c6f90beee86cf5d2b1d33d660f8678cb8ad9`)
  on the private production Compose network. DS-ViRe requires the service
  bearer, bounds admission and PDF workers, and writes evidence packs
  atomically. The public API/desktop must call Tokito Cloud, never DS-ViRe
  directly. Production has no hybrid-query packs installed, so the new query
  route fails closed until a calibrated policy is deliberately deployed. The
  immediate DS-ViRe rollback is retained v0.4.1 digest
  `sha256:c520abe33c3cfc125d9685653bcf0085f54782cf7e0cf5f861f28913d97de193`.
- `v0.4.1` treats caller-supplied identity as a hypothesis and fails closed
  unless PDF text grounds the manufacturer, token-bounded exact MPN, and the
  MPN-to-package association. Evidence uses the strict
  `dsvire.symbol-evidence.v2` contract: identity and each accepted `pinout`,
  `table`, and `package` region carry method, policy, outcome, and score
  semantics. The baseline identifies itself as `text_layout_heuristic` and its
  score only as `heuristic_evidence_strength`; it must never be presented as a
  calibrated probability or EGVV. tokito-ai v0.7.0 admits only accepted
  `evidence_gated_visual` regions into extractor context and automated
  publication, so current live heuristic bundles fail closed there. It also
  rejects password-gated or structurally invalid PDFs before PDFium rendering
  and uses `dsvire-baseline@0.4.0`, preventing older cached evidence from
  bypassing the renderer and parser boundary. The v0.4.1
  release gate passed 3/3 positives plus 6/6 reason-matched negatives with zero
  silent wrong acceptances. This is a small, single-vendor development gate,
  not held-out calibration evidence.
- Do not interpret that boundary deployment as end-to-end production readiness.
  Calibrated visual verification and adversarial held-out evaluation remain a
  P0 gate (board #338); the producer/consumer v2 contract migration is complete.
  The concise public capability and gap summary is
  `tokito-dsvire/docs/STATUS.md`; reproducible benchmark artifacts remain under
  `tokito-dsvire/evaluation/` rather than being duplicated into reader-facing
  documentation.
- The durable asynchronous orchestration path merged in
  `TokitoAI/tokito-ai#60` (`ac9a44085d4e00564294aa828fce505c36cfbcef`) and is
  released in immutable `tokito-ai:v0.8.0` from merge
  `a119c9a582bad3f6cfe36cd56d149bf6deb3b0e6`. Its release workflow passed the
  full Rust suite, Docker health/auth smoke, GHCR publication, and GitHub
  release creation. The API owns bounded tenant/project/design PDF
  uploads and durable jobs; a leased worker verifies the exact stored file,
  calls private DS-ViRe with service authentication, persists evidence before
  two-pass extraction, publishes catalog revisions idempotently, and cleans
  terminal source blobs by default. Leases are fenced and heartbeated; retry,
  abstention, failure, cancellation, restart recovery, and graceful shutdown
  are explicit state-machine behavior. Worker and blob-store readiness are
  included in `/v1/dsvire/health`.
- `tokito-ai#61` projects bounded per-design DS-ViRe job state through the
  ordered Companion journal/SSE. Tokito desktop v0.0.10, released from merge
  `b1fc033dba5a480b6d41130580d8bd414291bb69`, introduced bounded PDF upload,
  stable idempotency, cancellation, realtime status, and HTTP reconciliation
  after reconnect/restart. The product-equivalent v0.0.11 package-proof release
  from `088fb6bb82c81e2f92cbb0d91372bc1e2d26368e` retains that surface and passed
  pre-upload plus independent public-download smoke checks for Windows NSIS,
  Linux AppImage/DEB, and universal macOS artifacts. Its uploads are
  create-only and GitHub records a SHA-256 digest for every asset.
- **Deployment truth:** production runs healthy `tokito-ai:v0.9.4` with
  `TOKITO_AI_DSVIRE_WORKER_ENABLED=true`. On 2026-08-14 the owner authorized
  reusing the existing Tokito Cloud Anthropic credential as
  `TOKITO_AI_EXTRACTOR_API_KEY`; it is functional but shared rather than the
  originally preferred separately scoped least-privilege key. Release workflow
  `31697190657` passed the release pipeline, including image publication and
  health/auth smoke, GHCR publication, and GitHub release creation. Public
  `/v1/health` reports `0.9.4`; unauthenticated job access returns 401. An
  controlled acceptance verified a direct minimal Anthropic request returned
  HTTP 200 from `claude-sonnet-5`, two workers ready, zero restarts/errors,
  unauthenticated job access 401, and official TPS5430 job
  `dsv_3edeab8a07114eeda4923a713bb4637e` traversed upload plus private retrieval
  once before correctly terminating `abstained` / `evidence_policy_rejected`.
  It published no revision, released its source, and left zero active jobs or
  missing blobs. Enabled mode still fails startup without every worker
  credential. The credential is necessary but not sufficient: current DS-ViRe
  v0.4.1 emits heuristic verification, while
  automated publication accepts only calibrated `evidence_gated_visual`.
  A newly pre-registered held-out-passing EGVV producer is also required.
- Worker-enabled staging orchestration is live from `tokito-ai#87`, merge
  `3fc15aeb23084e3e890c3a3bb79c5cc3adec882f`. Workflow run `31704695288`
  passed authenticated upload, durable lease, streaming retrieval, two-pass
  extraction, deterministic publication, Companion projection, Cloud restart,
  generated-revision reconciliation, and exact idempotent replay on immutable
  Cloud v0.9.4 digest `sha256:a8f2808c...8ad9`. It uses an isolated,
  deterministic private fixture labeled `staging.orchestration-fixture@1`,
  with crops in a separate volume from the real healthy DS-ViRe v0.4.1
  container. Treat this strictly as Cloud orchestration/network/schema proof,
  never as retrieval-quality, calibration, provider, or production E2E proof.
- The bounded multi-tenant staging restart gate merged in `tokito-ai#88`
  (`fd90d9c3132e4ebf302c76766d1fbcaf0c302f9f`). Authoritative workflow run
  `31710924242` used four isolated synthetic tenants and 32 concurrent
  authenticated uploads against Cloud v0.9.4 with one deliberately delayed
  worker. Admission was exact: five jobs per tenant, 20 total, plus 12 bounded
  quota rejections. Cloud restarted with work visibly active; all 20 admitted
  jobs subsequently succeeded and released their sources. Deterministic
  publication, per-project Companion projection, four denied cross-tenant
  reads, four exact idempotent replays, and final zero active jobs, missing
  referenced blobs, or worker errors passed. Completion p95 was 58.078 seconds
  including safe lease expiry/recovery. The source-free aggregate record and
  generated graph merged in `tokito-dsvire#119` at
  `7ae5ee2f7f315a28275be6988ff7661b8b956f4d`. Treat this as bounded
  orchestration durability/admission evidence only, not vendor/provider
  capacity, soak/availability, retrieval quality, production worker
  enablement, or the Technical Bible hot-query SLO. Board #441 is complete;
  representative soak and an enabled-worker production restart remain under
  #336/#361.
- A bounded repeatability soak then merged in `tokito-ai#89`
  (`5ff564d0dfa162bf0bd867b172f7f36ecf632a2d`). Authoritative run
  `31714227479` repeated the source-free gate for four consecutive rounds on
  Cloud v0.9.4: 128 authenticated uploads, exact 80 admissions/48 quota
  rejections, four in-flight restarts, 80 successes/source releases, 16
  cross-tenant denials, and 16 idempotent replays. Round completion p95 stayed
  between 15.403 and 15.529 seconds. Across 22 samples, Cloud reached at most
  7.07% CPU, 6,405,751 reported memory bytes, and 11 PIDs; final active jobs,
  missing referenced blobs, and worker errors were zero. Public aggregate
  evidence/graph merged in `tokito-dsvire#121` at
  `078a944d9fa2e4eac4740800c4fd2bd39f2b31f2`. This is roughly 65.6 seconds of
  deterministic-fixture repeatability—not long-duration availability,
  representative vendor/provider capacity, retrieval quality, production
  worker enablement, or query-SLO evidence. Board #444 is complete; the larger
  gaps remain under #336/#361.
- DS-ViRe source storage ownership/lifecycle is explicit and CI-gated from
  `tokito-ai#90`, merge `5f2a7a215e6f7daf6ac25b6c967e89e5e159cd3e`.
  Cloud owns authenticated tenant source objects; opaque normalized keys,
  atomic sync/publish, transactional active/retained quotas, exact verified
  worker reads, default audited/idempotent terminal release, explicit retained
  source policy, age-gated reconciliation, persistent `ai-data`, and
  digest-verified backup/restore form the single-host production contract.
  `tokito-dsvire#123` (`6647531e026887452a5fd78ee0553be252409afb`)
  resolves DSV-015 only for that target. Do not claim multi-host/network
  filesystem operation or invent a stub S3 backend. Automated encrypted
  off-host replication remains separately open under DSV-012; introduce a
  backend abstraction only alongside a real second backend and equivalent
  integrity/authz/lifecycle/recovery tests.
- The exact-release worker-enabled staging recovery gate merged through
  `tokito-ai#91`, `#92`, and `#93`; authoritative workflow run `31721245115`
  used Cloud v0.9.4 to seed completed synthetic state, stop Cloud for a
  quiesced checkpoint, create and independently verify a five-file archive,
  restore it into disposable storage, and authenticate reconciliation of the
  job, per-design Companion projection, generated revision, and idempotent
  replay. Measured create/verify/restore times were 591/397/731 ms, restored
  boot was 1.432 s, and the authenticated probe was 94 ms. Disposable
  containers, volumes, archive, and transient state were removed; original
  staging returned ready with zero active jobs, missing referenced blobs, or
  worker errors. Public source-free evidence and graph merged in
  `tokito-dsvire#124` at `0a706cd`. Treat this as staging recovery proof only:
  encrypted off-host replication/off-host-copy recovery and Cloud schema
  migration remain open under DSV-012, and it does not authorize production
  worker enablement.
- Cloud schema-migration recovery then merged through `tokito-ai#94` and
  `#95`. Authoritative run `31725137581` created genuine schema-v3 durable
  state under exact v0.8.0, verified a five-file archive, restored it under
  exact v0.9.4, and independently verified SQLite integrity, schema v4, and
  persisted trace-context backfill before authenticated job, Companion,
  generated-revision, and idempotent-replay reconciliation. Migration boot
  took 1.439 s and the probe 99 ms. The untouched archive independently
  remained schema v3; exact v0.8.0 booted and reconciled it in 1.618 s. All
  disposable state was removed before evidence publication, and original
  staging remained healthy. Public evidence/graph merged in
  `tokito-dsvire#125` at `48cf37d`. The current v3-to-v4 migration and rollback
  path is therefore proven on source-free staging state. DSV-012 remains
  Partial only for automated encrypted off-host replication/failure monitoring
  and recovery of an off-host production-like copy; do not extrapolate this
  result to future migrations or production worker enablement.
- Retrieval cycle v4's leakage-safe authoring boundary merged in
  `tokito-dsvire#127` at `04b6f0353ded034f459f1f20f91a586dd7354903`.
  Its source-free packet digest
  `021118687daf969490ee0f5b6289de4549e42bb76fe63d0038fe96c28ba5cb68`
  binds all 12 exact sealed TI/NXP sources and 587 PDFium page-render hashes
  while excluding split, score, threshold, calibration, and evaluation fields.
  Strict schemas and semantic validation require exactly three positive
  intents, all four hard-negative kinds, and 72 genuinely manual natural
  queries. Score access remains disabled until a human author attests no model
  use in a bound GitHub review and a different human independently approves
  the exact submission; the final canonical seal verifies both provenance
  records and all packet/submission digests. CI run `31729142139` passed the
  full release, load, double-build/rootfs, container robustness/license/config,
  and health gates. Board #440 remains P0/In progress: no agent may generate
  the query text, impersonate either human, or expose v4 scores before that
  seal.
- That worker consumes `tokito-catalog` at exact commit
  `17e3ad7892755d9dba29bc46f68e41e9c626e0cc`. The dependency tree is gated by
  `cargo-deny`; Tokito Cloud session tokens use a deliberately narrow HS256-only
  verifier instead of pulling unused RSA/ECDSA implementations into the API.
  Do not broaden accepted JWT algorithms without a separately designed key and
  issuer migration.
- Operational metrics merged in `tokito-ai#64` (`462c23953be90ad3a186f0957cce136705e4e653`):
  an opt-in dedicated-bearer Prometheus-text route exposes durable global
  queue/status/retry-wait/oldest-age gauges and process-local worker
  attempt/retry/outcome/lease-loss/stage counters. Its dimensions are bounded
  and contain no tenant, project, design, job, MPN, URL, source, idempotency, or
  error detail. Durable W3C trace context then merged across
  `tokito-ai#68` (`085c5130aa528d94984955e999c1a7862a757af3`) and
  `tokito-dsvire#45` (`4816dce71adf1c29237d5781df9c7a269d1757f1`): upload
  accepts or generates a strictly validated context, stores/backfills it with
  jobs, preserves it through retries/restarts/idempotent replay, projects the
  bounded trace ID to Companion, and sends fresh child span IDs to private
  DS-ViRe and the extractor. Invalid caller text is never logged as context.
  Patch `tokito-ai#74` adds bounded worker-ready, running-worker,
  active-worker-job, and worker-error gauges so outage alerts do not infer
  readiness from queue state. Metrics/tracing are released and deployed in the
  v0.9.2 tranche below. Prometheus and Grafana are live; external alert
  notification delivery, a trace exporter/backend, confidence distributions,
  provider cost accounting, and an incident exercise remain open.
- The metrics, verified recovery tooling, queue-contention hardening, and
  durable trace-context tranche is released as immutable Tokito Cloud
  `v0.9.0` from merge `84eaffb2a499dff77e24aa6e361624af3fb0a60a`.
  Release workflow `31620525381` passed the full workspace suite, strict
  Clippy/format, production-image build, authenticated health and unauthorized
  boundary smoke, GHCR publication, and GitHub release creation. The VPS has
  pulled and digest-verified the image as
  `sha256:1b1c6913b18f6d2e9f16f7b42ef5ff43a48b43b925ccd5018b6003dca0be9ae8`,
  Patch `v0.9.1` then added the explicit fail-closed worker-outage boundary in
  `tokito-ai#71`. Patch `v0.9.2`, exact commit
  `98c11ec3249c289683d6c17b1b752f0a403957db`, adds explicit worker readiness
  gauges and is the accepted production deployment described above.
- Production observability and recovery automation are deployed from
  `TokitoAI/tokito-infra` main `adaa5ed`. Prometheus v3.13.2 and Grafana
  v13.1.3 bind only to loopback at
  `127.0.0.1:19090` and `127.0.0.1:13010`, use persistent named volumes and
  explicit CPU/memory/PID caps, and authenticate the Cloud metrics scrape with
  a dedicated bearer file. `tokito-infra` CI validates the Compose/config,
  recovery, and promtool fixtures. Production acceptance reports Cloud `0.9.4`,
  healthy DS-ViRe and backup targets, worker-ready `1`, eight loaded rules, zero
  firing alerts, and dashboard `tokito-dsvire-ops` with ten panels. Fixtures
  cover target down, queue-without-worker,
  sustained old queue, retries, failed outcomes, and worker errors; the
  disabled-worker/empty-queue state is explicitly non-alerting. Backup rules
  additionally alert on a failed latest attempt and a verified off-host point
  older than the 24-hour RPO. Do not claim
  pager delivery until an operator-approved external notification receiver is
  configured.
- Tokito Cloud recovery points are application-aware, verified before age
  encryption, and replicated to an independent host before `last-success.json`
  advances. Transport uses a dedicated Ed25519 identity, strict host-key
  pinning, and an SSH `restrict` forced-command receiver accepting only
  allowlisted put/verify operations. The independent host has separate daily
  and weekly retention; neither VPS stores the recovery identity. Live point
  `ai-data-20260813T213338Z.tar.gz.age` is 23,514 bytes with SHA-256
  `915db0eea1dc3657e640fcaedab8835187e93c0ceb57a0af6a27b0a168e32f90`
  matching on both hosts. A full decrypt/restore drill requires the
  operator-held age identity by design.
- A bounded provider-backed production canary is merged in `tokito-ai#99`
  (`424b64a`) and cryptographically binds its three cases to DS-ViRe registry
  commit `c386d1ff24ce6c0171e9b5e09a6444712e58842a`. Exact-hash, previously
  consumed development sources from TI, Microchip, and Diodes completed in one
  attempt each: TI reached Anthropic extraction and safely failed the evidence
  policy; the other two retrieval-abstained. The run published zero revisions,
  released all sources, took 11.903 seconds with 3.022-second p95, and ended
  with ready workers, zero active jobs/missing blobs, and no worker error. This
  is live provider/fail-closed operational evidence, not cycle-v4 evaluation,
  retrieval quality, or proof of the 99.5% availability target. The NXP PCA9685
  development URL returned 404 during preflight; exact bytes were not changed
  and maintenance is tracked in `tokito-dsvire#136`.
- The Technical Bible hybrid retrieval core now has a production HTTP boundary
  from `tokito-dsvire#139`, merge `6835e20`. Authenticated `POST /v1/query`
  reads only immutable digest-addressed packs, requires exact dense/multi model
  identities, verifies pack integrity, and rejects missing, symlinked,
  malformed, tampered, incompatible, or oversized inputs. Query bodies,
  admission, wall time, CPU, memory, and file output are independently bounded;
  execution runs in a killable subprocess. Versioned strict request/result
  schemas bind each hit to pack/source/model/content hashes, page, normalized
  box, type, and component scores. Hosted release run `31751177862` passed the
  full test, dependency/license/vulnerability, hostile-PDF, load, double image
  build/rootfs, container robustness/config/auth/health pipeline. This closes
  the missing query-API implementation surface, not cycle-v4 encoder
  calibration, publication authorization, or a representative 99.5% query-API
  availability claim.
- Authenticated query-API availability collection is live under `tokito#455`
  from `tokito-infra` main `a86445d9`. A private one-minute canary uses a
  two-region, source-free, digest-addressed synthetic pack and accepts success
  only when HTTP, result schema, pack digest, content hash, and expected top
  region all match. It exposes bounded outcome counters and a latency
  histogram; Prometheus has target-loss, semantic-failure, and sample-gated
  99.5% burn alerts. The live rollout passed 6/6 initial probes with all three
  observability targets healthy, zero alerts, and zero container restarts.
  The evidence exporter refuses observation windows below 99% scheduled-probe
  coverage. The preregistered window is 168 hours at 60-second intervals, so
  this deployment proof is not yet the representative availability claim and
  says nothing about cycle-v4 retrieval quality or publication authorization.
- DS-ViRe v0.4.1 replaces PyMuPDF with exact pypdfium2 5.12.1/PDFium plus
  pypdf preflight. Release workflow `31681523285` passed the release-wide
  verifier, release-ready 24-package license policy, the hash-pinned real-PDF
  identity gate, clean container build, robustness corpus, runtime license
  audit, unsafe-configuration refusal, authenticated boundary smoke, and GHCR
  publication with provenance/SBOM. Production acceptance returned health and
  readiness 200 at version 0.4.1, unauthenticated evidence 401, malformed
  authenticated PDF 422, accepted official TPS5430 identity under v2 with
  package/pinout/table regions and PDFium provenance, and wrong-package 422.
  The container is healthy with zero restarts; backup
  `/opt/tokito/backups/20260813T082330Z` and the v0.3.1 rollback image are
  retained. The worker remains disabled solely for the separate extractor
  credential; upgrading the private retrieval service did not weaken that
  fail-closed boundary.
- Hostile PDF resource evidence merged in `tokito-dsvire#46`
  (`e1005de777dfc129f9de9e4e4970685f08086ed9`). Its release gate runs 48
  deterministic mutations through the production spawned-worker boundary with
  wall/CPU/address-space/output ceilings and checks bounded diagnostics, scratch
  cleanup, and atomic publication. Linux run `31572372989`, artifact
  `9131860841`, reproduced campaign digest `6a17b0bd...e74b`: 16 safe accepts,
  32 rejections, zero worker errors/timeouts, p95 708 ms, peak child RSS
  122,474,496 bytes. DSV-007 is still Partial: coverage-guided fuzzing,
  sanitizer/native dependency evidence, broader structural corpora, and soak
  testing remain.
- Authenticated service-boundary load evidence merged in `tokito-dsvire#72`
  (`f8b49cc04fd70abad473f447a73578923d650ac8`). The versioned harness starts a
  real Uvicorn process and crosses bearer authentication, TCP parsing,
  one-slot admission, spawned PDF workers, pack creation/cache validation, and
  cleanup with deterministic generated PDFs. Linux run `31632587220`, exact
  commit `ab36220afb0b1f5bbcea82a62633c5fc52f1dd47`, published schema-valid
  artifact `9155724717` (SHA-256 `4e7a7cf...f799`): 12 requests, 7 successes,
  5 bounded 503s, zero unexpected responses, cold/warm p95 623.588/612.045 ms,
  cached steady samples 202.818–219.750 ms, 174,796,800-byte peak process-tree
  RSS, four packs/261,650 bytes, and zero scratch/partial residue. This is a
  generated-input indexing-boundary result, not vendor-document capacity,
  availability/soak, or Cloud/extractor/catalog/Companion E2E evidence. The
  Technical Bible's 800 ms target names the future hot-pack MaxSim query and is
  explicitly not applicable to this path; do not relabel the result as an SLO
  pass.
- The calibration-grade visual registry expansion in `tokito-dsvire#47`
  (`090fbb4a442f3664b9c48cff5f2125e802643c59`) adds official, SHA-256-pinned
  NXP PCA9685 and Bosch BME280 datasheets. `tokito-dsvire#48`
  (`64ad43d66e3bc9e4a5022d27ede313ec82abe6c0`) extends the same contract with
  onsemi NCP1117 and NXP PCF8574. `tokito-dsvire#49`
  (`c455db2be40d9fc90f670c2458858388a2a91af4`) adds the Renesas ISL1208 RTC
  family. `tokito-dsvire#51`
  (`b8c6e564a587f72235b1c8ac7d36402401265887`) adds the onsemi CAT24C32
  serial EEPROM, with the exact `CAT24C32WI-GT3` ordering row and matching
  150-mil SOIC-8 CASE 751BD drawing; the adjacent 208-mil CASE 751BE is an
  explicit near-miss rather than accepted evidence. `tokito-dsvire#54`
  (`0ff8d8884f4a87037e938e11bf74c5e60fbf5fbe`) adds the Microchip
  MCP2562-E/SN CAN transceiver with explicit VIO-versus-SPLIT variant and
  SOIC-versus-DFN package adversaries. `tokito-dsvire#56`
  (`4d653365de36e0602437f624ed344e254669d07a`) adds the Microchip
  MCP23017-E/SO GPIO expander with explicit I2C-versus-SPI variant,
  SOIC-versus-QFN package, orientation, and wrong-figure adversaries.
  `tokito-dsvire#58` adds the MCP2515-E/SO stand-alone CAN controller, and
  `tokito-dsvire#59` adds the MCP4725A0T-E/CH DAC with factory-address and
  SOT-23-versus-DFN adversaries. `tokito-dsvire#60` adds the
  MCP73831T-2ACI/OT battery charger and WIZnet W5500 Ethernet controller,
  introducing WIZnet plus battery-charger and Ethernet-controller categories.
  `tokito-dsvire#61` adds five category-diverse families: MCP9808 precision
  temperature sensing, MCP9600 thermocouple conversion, PAC1934 four-channel
  power monitoring, MCP8024 three-phase motor gate drive, and Bosch BMI160
  inertial measurement. `tokito-dsvire#62` (`840538a35884c718b45e07786a693eee6f553ba5`)
  reaches the 30-family minimum with Nexperia 74HC595, Vishay VO617A, Silicon
  Labs CP2102N, Microchip LAN8720A, and Atmel mXT336T. The source-free registry
  now has 209 positive/adversarial cases across 30 development families, 14
  manufacturer labels, and 26 component categories. Exact source hashes,
  contact-sheet crop inspection, and the full release/container CI gate passed;
  the BME280 top-view crop was tightened to exclude its adjacent bottom view;
  review-sheet inspection also narrowed NCP1117 to SOT-223-only pin geometry
  and replaced a supported PCF8574A claim with the actually absent PCF8575
  near-miss.
  Owner-authorized audits merged through `tokito-dsvire#53` and
  `tokito-dsvire#57`, `#58`, `#59`, and `#60` explicitly attribute
  `agent:codex-gpt5` and cover all 209 cases across the 30 exact-hash
  families. The audit rejected the original
  ATmega oscillator-settings table crop; #57 replaced it with Table 13-3, Port
  B alternate functions, before accepting the final three families / 21 cases;
  the first MCP2515 pinout crop was also rejected for clipping two leads and
  widened before its packet was generated. The first #61 packet was likewise
  rejected: MCP9808 and MCP9600 pin labels were clipped and the BMI160 positive
  crop included both orientations. The final packet corrected all three before
  acceptance. The first #62 packet was rejected because the VO617A crop omitted
  its four-pin schematic; the corrected packet accepted all 35 new cases. ST
  LIS3DH was excluded after repeated official-CDN timeouts, while FTDI and
  Infineon candidates were excluded after official endpoints denied or returned
  empty PDF bytes; no unofficial mirror bytes were substituted.
  The affected frozen five-document comparators were rerun with score digests
  `32bf8306...183bc` (text-layout) and `d3938fad...0695f` (RapidOCR). This is
  truthful owner-authorized agent review, not independent human annotation,
  held-out evaluation, or calibrated accuracy evidence. All families remain
  development-only and barred from calibration/evaluation. The numeric
  30-family floor is met, but do not treat this audit as the required
  family-isolated development/calibration/evaluation split or frozen held-out
  SLO evidence tracked by board #350.
- The calibration-grade benchmark completed through `tokito-dsvire#69`
  (`208644c485ede0fcc4ff4eade51664bfb4a4cd57`) with 40 family-isolated
  documents and 279 reviewed positive/adversarial cases across development,
  calibration, and evaluation. Ten calibration/evaluation families were
  pre-registered before their sources were materialized. The frozen
  text-layout policy (`policy_sha256`
  `070ec025301b6976cca1ef4ec20ee311c9839d7b709df53af2d50f4068f95182`)
  was selected on calibration after comparison with RapidOCR and OpenCLIP, then
  evaluated exactly once on five held-out families / 35 cases. It accepted
  7/15 positives (46.7% coverage), zero wrong figures, and zero wrong
  identities. That misses the pre-registered 50% coverage floor, so the gate
  correctly failed and automated publication remains disabled. Never retune
  the threshold on this evaluation set or report the result as a passing
  accuracy claim; a future candidate needs a newly pre-registered benchmark
  cycle. Hosted release-wide CI run `31616591332` passed, including two clean
  production-image builds and filesystem comparison, robustness corpus,
  license audit, unsafe-config refusal, and container health smoke.
- Keep paper / Wikipedia / board language in `DSVIRE_INTERNAL.md` only, never in the public repo.
- Architecture or SLO changes: update the public bible (and internal doc if product wiring changes) in the same change set.
