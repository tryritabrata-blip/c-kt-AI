# Testing & CI

**Local pre-PR check** (per CONTRIBUTING.md and CI):

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace          # or: cargo nextest run --workspace
```

## Integration tests

Integration tests live in a **single custom-harness binary** at `tests/integration/main.rs` — each topic is a submodule (`mod api_designs;`, `mod golden_document;`, …). This is deliberate: the embedded Postgres cluster (`OnceLock<EmbeddedPostgres>` in `src/test_support.rs`) starts **once per `cargo test` run**, not once per file as it would with separate `tests/*.rs` binaries.

Run them with `cargo test -p tokito --test integration` or `make test-db`.

**DB integration tests** are gated by **`TOKITO_RUN_DB_INTEGRATION=1`** because they spin up embedded Postgres (first run downloads binaries). That env var is the **only** switch — the old `GITHUB_ACTIONS` auto-enable was removed. `make test-db` sets it.

**Adding a test:** create (or extend) a submodule file under `tests/integration/` and add a `mod` line to `tests/integration/main.rs`. No `Cargo.toml` change needed — there is no per-file enumeration anymore.

## Golden / snapshot tests

Golden tests use **`insta`** snapshots, stored in `tests/integration/snapshots/`. CI sets `INSTA_UPDATE=no` so any drift fails the build; locally run `cargo insta review` to inspect and accept changes.

The schematic-core hardening suite lives in [`tokito-schematic-core/tests/hardening.rs`](https://github.com/TokitoAI/tokito-schematic-core/blob/master/tests/hardening.rs). Clone that repo (or rely on its CI) to run deterministic generated command sequences, malformed/resource-limit cases, byte-stable serialization, and performance smoke budgets. Example:

```bash
git clone https://github.com/TokitoAI/tokito-schematic-core
cd tokito-schematic-core
cargo test --test hardening large_sheet_performance_smoke_budgets -- --nocapture
```

The timings are regression signals rather than microbenchmark claims; CI uses a 10-second ceiling per measured operation to catch catastrophic scaling or accidental unbounded work without depending on runner-specific throughput.

Native migration workflow coverage lives in `native/src/editor/regression_fixtures.rs`. It exercises stable placement/connection identity, cancel, move, endpoint and bend drag, rotate/mirror, explicit junction versus visual crossing, partial delete, undo/redo, non-empty save/reload, human/AI batch parity, and pin-to-pin orthogonal routing with core topology publication. CI runs them explicitly:

```bash
cargo nextest run -p tokito-native -E 'test(regression_fixtures)' --profile ci
```

Keep these tests on the `tokito-native` binary target; the native library target intentionally does not compile the app module tree.

The DB integration harness covers atomic graph+document publication and automatic schema-upgrade recovery backups. A second read of an upgraded document must not create another backup.

## Test support

The `tokito` lib exposes a `test-support` feature; `dev-dependencies` include `tokito = { path = ".", features = ["test-support"] }`, so helpers (`Config::for_tests`, `test_router`, `test_bearer`, fixtures in `src/test_support.rs`) are gated behind it. `test_bearer` mints a **fresh uuid-suffixed user per call** to avoid cross-test pollution.

## CI

`.github/workflows/ci.yml` (overhauled 2026-05-20):

- **`test` job** — required pre-merge matrix of `ubuntu-latest` + `windows-latest`. Fast tests run through `cargo nextest run`; DB integration runs **Linux-only** in a separate `cargo test -p tokito --test integration -- --test-threads=1` step with `TOKITO_RUN_DB_INTEGRATION=1`. This keeps the custom harness in one process so the embedded Postgres `OnceLock` is actually shared. Steps: `cargo check` → fmt → clippy → `cargo nextest run` → Linux DB integration → Linux doctests. Windows remains pre-merge despite hosted-runner cost because the protected default branch requires its context and post-merge discovery is not an acceptable release gate.
- **`coverage` job** — `cargo-llvm-cov` + nextest → Codecov (non-gating; needs the `CODECOV_TOKEN` secret for PR comments).
- **`deny` job** — `cargo-deny` (advisories + licenses + bans + sources; config in `deny.toml`).
- Test runner is **`cargo-nextest`** with profile `ci` from `.config/nextest.toml` (retries, slow-timeout, JUnit).
- Embedded Postgres startup is intentionally serialized in-process by `src/db/embedded.rs`: pg-embed shares a downloaded binary cache, and Linux `nextest` can otherwise start several temp clusters at once and trip `PostgreSQL could not be initialized`. Keep DB integration out of `nextest`; run it through the single integration harness with one test thread.
- All GitHub Actions are **SHA-pinned** with `# version` comments. Concurrency cancels in-progress runs on the same ref.
- There is **no Dependabot** — the config was intentionally removed.

The Linux test, coverage, and `cargo-deny` CI jobs run on the organization
runner selected by `[self-hosted, linux, x64, tokito-vps]`; the required Windows
test and all desktop release jobs use GitHub-hosted runners. The self-hosted
runner is deliberately unprivileged, cannot use the production Docker socket,
and cannot read `/opt/tokito`. Audited container jobs use a runner-owned
rootless Docker daemon; Android release uses split jobs and never runs
hosted-runner disk cleanup. Audit workflows before routing them to the runner;
details and operations are in `docs/SELF_HOSTED_RUNNER.md`.

`.github/workflows/release.yml` builds artifacts for manually-created GitHub
Releases: NSIS `.exe` on `windows-latest`, `.deb` + AppImage on hosted
`ubuntu-22.04` (the supported glibc build baseline), and a universal macOS
tarball on `macos-latest`. A tag push alone does not trigger it.
`workflow_dispatch` is the retry path for an existing release tag after
transient packaging failures and accepts a `platform` selector so one platform
can be retried without consuming the others.

Every release job explicitly checks out the requested release tag, including
manual retries. Each job verifies its finished package before upload: Windows
performs an isolated silent install/uninstall, Linux validates both formats and
their matching ELF build identity/runtime linkage, and macOS validates the safe
archive plus both universal architectures. Uploads are create-only and
digest-verified: retries skip an identical asset, may fill a missing asset, and
fail closed on a same-name conflict or unverifiable digest. After the macOS job
builds and verifies its archive, it checks the tag against `native/Cargo.toml`,
the SHA-256 sidecar, required regular files, the executable bit, and archive
path/link/type safety. It then uses the
organization-scoped `VTRON_DEPS_TOKEN` to propose the monotonic formula update
as a tracked PR in `TokitoAI/homebrew-tokito`; required tap CI performs an
independent public download verification and real macOS Homebrew install/test
before auto-merge. The flow is idempotent, refuses same-version checksum changes
and downgrades, and never pushes the tap's protected default branch directly.

The release tag and `native/Cargo.toml` version must match (`vX.Y.Z` versus `X.Y.Z`); `cargo-deb` uses the package version in the `.deb` filename. Releases are currently unsigned and unnotarized because the workflow has no Windows Authenticode, Apple Developer ID/notarization, Debian repository, or AppImage signing credentials. The macOS job uploads a `.sha256` sidecar; GitHub also records a SHA-256 digest for each uploaded release asset. See `docs/RELEASES.md`.

After publication, manually dispatch `.github/workflows/release-smoke.yml` with
the exact tag. Fresh hosted Windows, Linux, and macOS runners independently
download the public assets and repeat the package checks; Linux additionally
performs a real Debian install/purge. Release `v0.0.11` is the first recorded
release for which the pre-upload platform smokes, independent public smokes,
immutable uploads, and protected Homebrew promotion all passed.

For a shipping change, supplement the normal pre-PR check with serialized DB integration (`TOKITO_RUN_DB_INTEGRATION=1 cargo test -p tokito --test integration -- --test-threads=1`), `cargo deny check`, `cargo build --locked --release -p tokito-native`, a platform-appropriate package smoke test, and `git diff --check`.

**How to apply:** keep code lint-clean on both Rust 1.88 and current stable (see [architecture.md](architecture.md)). When the Windows `install-action` step flakes with a "bash startup failure", that's a known transient runner issue — re-run the job.
