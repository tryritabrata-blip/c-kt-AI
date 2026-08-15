# Tokito platform release gate

**Status:** Reorganization complete; v1.0 release gate open

**Last evidence reconciliation:** 2026-08-14

**Tracking epic:** [TokitoAI/tokito#230](https://github.com/TokitoAI/tokito/issues/230)

This is the live gate for Tokito's first production release. Git history and the
closed child issues preserve the old phase-by-phase migration plan; this file
does not repeat completed scaffold instructions or describe shipped systems as
future work.

## Product boundary

Tokito is a local-first desktop schematic studio backed by separately versioned
services and libraries:

| Component | Repository | Production responsibility |
|---|---|---|
| Desktop | [`tokito`](https://github.com/TokitoAI/tokito) | Schematic editor, local projects, AI review, routing, BOM, Cloud and Companion clients |
| UI system | [`ui`](https://github.com/TokitoAI/ui) | Shared `tokito_ui` primitives and visual language |
| Schematic core | [`tokito-schematic-core`](https://github.com/TokitoAI/tokito-schematic-core) | Deterministic document, topology, routing, and command model |
| Catalog client | [`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog) | Typed MCP catalog client and generated-symbol format |
| Catalog service | [`tokito-mcp`](https://github.com/TokitoAI/tokito-mcp) | Hosted symbol/offer lookup and immutable generated catalog packs |
| Cloud | [`tokito-ai`](https://github.com/TokitoAI/tokito-ai) | Accounts, sessions, entitlements, metering, LLM gateway, durable project sync, and DS-ViRe orchestration |
| Companion | [`tokito-companion`](https://github.com/TokitoAI/tokito-companion) | Per-project realtime review and management over the Cloud event protocol |
| Visual retrieval | [`tokito-dsvire`](https://github.com/TokitoAI/tokito-dsvire) | Evidence-bound datasheet region indexing and query service |
| Operations | [`tokito-infra`](https://github.com/TokitoAI/tokito-infra) | Deployment, monitoring, backup, recovery, and query-SLO evidence |
| macOS tap | [`homebrew-tokito`](https://github.com/TokitoAI/homebrew-tokito) | Protected, independently verified Homebrew distribution |

Shared Rust libraries are consumed by immutable git tag or revision. Hosted
services communicate through versioned authenticated contracts; their source
trees are never treated as in-repo modules.

## Release definition of done

The items below are release requirements, not aspirations. A closed child issue
is useful traceability, but the final decision is based on current source,
required CI, immutable release artifacts, and live production evidence.

### Desktop schematic

- Place, move, rotate, mirror, edit, connect, delete, undo, and redo through the
  canonical schematic-core document and command boundary.
- Add, rename, and delete sheets without dangling child content, sheet-symbol
  references, or anchored wires; save/reopen preserves the exact document.
- Edit instance-local pin number/name metadata without mutating catalog identity
  or breaking connected-wire anchors.
- Project files, embedded symbol evidence, local Postgres state, upgrades, and
  recovery backups remain consistent across restart.
- Linux and Windows editor/regression suites are required before merge.

Evidence: [RC issue #244](https://github.com/TokitoAI/tokito/issues/244),
[sheet deletion #432](https://github.com/TokitoAI/tokito/issues/432), and
[pin editing #433](https://github.com/TokitoAI/tokito/issues/433).

### Parts, routing, and BOM

- The desktop resolves hosted catalog results through `tokito-catalog`, places
  exact source-bound symbols, and retains enough embedded evidence to reopen
  safely while offline.
- The public production MCP endpoint must work for non-browser machine clients;
  a healthy origin behind an edge challenge is not a passing result.
- Wire creation/rerouting uses `tokito-schematic-core`; no second native geometry
  or Manhattan router may silently diverge.
- BOM quantities/references, AI-proposed edits, approval/rejection, persistence,
  offer hints, and no-offer degradation are deterministic and tested.

Evidence: completed [BOM #236](https://github.com/TokitoAI/tokito/issues/236)
and [routing #237](https://github.com/TokitoAI/tokito/issues/237). The public MCP
machine-client gate remains open in
[`tokito-mcp#59`](https://github.com/TokitoAI/tokito-mcp/issues/59).

### Cloud AI and realtime Companion

- Production rejects anonymous inference and enforces account entitlement,
  monthly budget, and durable short-window rate limits server-side.
- Provider credentials remain server-side. Desktop session material is stored
  in the OS keychain, not project files or `settings.toml`.
- A project is linked to Companion once. Thereafter, each design has isolated,
  replayable, ordered, two-way realtime state for schematic, BOM, chat, and all
  supported project features except pick-and-place.
- Reconnect uses cursor-based replay and snapshot fallback without polling as
  the normal synchronization mechanism. Mutations are authenticated,
  idempotent, revision-checked, and recover after process or network restart.
- Staging proves compatible promotion, incompatible-release rejection,
  automatic rollback, and subsequent forward promotion before production.

Evidence is maintained on [RC issue #244](https://github.com/TokitoAI/tokito/issues/244)
and the Cloud/Companion release issues linked from that card.

### DS-ViRe and generated-symbol publication

- Upload and indexing are authenticated, bounded, durable, resumable, observable,
  and recoverable. Source blobs follow explicit retention and terminal-deletion
  policy.
- Query results bind pack, source, model, content, page, normalized region, and
  score provenance through strict versioned schemas.
- Extracted symbols pass deterministic validation and compiler boundaries before
  an immutable generated catalog pack is atomically published to MCP.
- Model output never directly authorizes publication or mutation.
- Automated publication remains disabled until the preregistered blinded cycle
  passes after genuine human query/region authorship and a different independent
  human review seal.
- The authenticated production query boundary must complete its preregistered
  168-hour availability window with at least 99% sample coverage before any
  99.5% SLO claim.

Evidence: [production epic #336](https://github.com/TokitoAI/tokito/issues/336),
completed [durable orchestration #361](https://github.com/TokitoAI/tokito/issues/361),
open [cycle-v4 gate #440](https://github.com/TokitoAI/tokito/issues/440), and
open [query-SLO window #455](https://github.com/TokitoAI/tokito/issues/455).

### Operations, supply chain, and release artifacts

- Every default branch requires its actual PR CI contexts, applies the policy to
  administrators, blocks force-push/deletion, requires resolved conversations
  and linear history, and supports check-gated auto-merge.
- Release workflows build from the requested immutable tag, never the current
  default branch under an older tag.
- The Homebrew formula is promoted only through a tracked tap issue and protected
  PR after archive/checksum validation; tap CI independently downloads, audits,
  installs, and tests the public artifact on macOS.
- Production deploys use immutable image digests with health smoke, rollback,
  resource limits, observability, encrypted off-host backup, integrity checks,
  and periodic restore evidence.
- Signing/notarization status is stated exactly. Unsigned artifacts must not be
  described as signed or notarized.

Evidence: completed [repository controls #246](https://github.com/TokitoAI/tokito/issues/246),
[Homebrew promotion #456](https://github.com/TokitoAI/tokito/issues/456),
[`docs/RELEASES.md`](RELEASES.md), and the deployment/recovery issues linked from
[production epic #336](https://github.com/TokitoAI/tokito/issues/336).

### Documentation and release communication

- Root README, contributor documentation, user docs, service contracts, runbooks,
  and agent memory describe the same current architecture and limits.
- Release notes list exact component versions, compatibility, migrations,
  rollback, unsigned-artifact warnings, and every material known limitation.
- No stale scaffold, hackathon, manual-push, or superseded architecture document
  may be presented as current guidance.

Final changelog/release-note work is tracked by
[#245](https://github.com/TokitoAI/tokito/issues/245).

## Current checkpoint

| Gate | State on 2026-08-14 | Remaining proof |
|---|---|---|
| Repository split and dependency pins | Passed | Re-verify pins in each RC |
| Desktop schematic/routing/BOM | Passed in automated source and CI evidence | Final RC build/package smoke |
| Cloud auth, gateway, metering, rate limits | Deployed and fail-closed | Final RC compatibility smoke |
| Durable Desktop/Companion sync | Implemented, released, and recovery-tested | Include exact versions in RC notes |
| DS-ViRe upload/index/query boundary | Deployed fail-closed | Cycle-v4 quality gate and 168-hour query SLO |
| Generated catalog handoff | Atomic writer-to-pack handoff deployed | No publication until cycle-v4 passes |
| Public MCP machine access | **Blocked** | Remove/adjust the Cloudflare managed challenge with zone authority |
| Branch/release/Homebrew controls | Passed | Exercise promotion again on the next Tokito release |
| v1.0 changelog and release notes | Open | Complete #245 only after every blocking gate is evidenced |

The latest desktop build is prerelease `v0.0.11`; it is not v1.0. That
package-proof release passed finished-package smoke checks before upload and
independent public-download smoke checks on fresh Windows, Ubuntu 24.04, and
macOS runners; its Homebrew promotion also passed protected tap CI. Current
service releases and deployment digests belong in their owning release records
and the final RC notes rather than being copied here indefinitely.

## Release decision

The v1.0 release owner closes [#244](https://github.com/TokitoAI/tokito/issues/244)
only after checking every requirement above against current evidence. Then:

1. publish the exact version/digest/compatibility matrix and changelog under #245;
2. run all protected CI and platform package smoke tests from the release tag;
3. verify production auth, Cloud/Companion replay, MCP machine access, DS-ViRe
   fail-closed behavior, monitoring, and rollback;
4. publish v1.0 only if no P0/P1 card remains open for the release boundary.

Passing one subsystem, a healthy container, or a closed historical issue never
substitutes for this full gate.
