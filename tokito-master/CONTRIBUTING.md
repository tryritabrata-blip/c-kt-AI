# Contributing to Tokito

Thanks for improving Tokito. This workspace has **two Cargo members** plus git-tagged library dependencies:

- **`tokito`** — shared library (domain model, stores, services, migrations) plus a small **default binary** used for CI and HTTP-based tests  
- **`tokito-native`** — **`cargo run -p tokito-native`** — the **desktop app** users run day to day
- **[`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog)** — hosted MCP catalog client and shared symbol-format support (git dep)
- **[`tokito-schematic-core`](https://github.com/TokitoAI/tokito-schematic-core)** — UI-free stable topology, transactional commands, deterministic connectivity/routing, and validation (git dep)

The root and native crates share the workspace migrations. Library crates are developed in their own repos and consumed via semver tags.

```mermaid
flowchart TB
  subgraph workspace[Workspace]
    C[tokito crate — library + test server binary]
    N[tokito-native — desktop]
  end
  subgraph libs[Git-tagged libraries]
    K[tokito-catalog — MCP symbols]
    S[tokito-schematic-core — canonical topology]
  end
  subgraph shared[Shared]
    M[migrations/]
    T[tests / SQLx]
  end
  C --- M
  N --- M
  C --- T
  N --> C
  N --> K
  N --> S
  C --> K
  C --> S
```

---

## Before you open a PR

```mermaid
flowchart LR
  F["cargo fmt --check"] --> L["cargo clippy<br/>-D warnings"]
  L --> U["cargo test --workspace"]
  U --> I{"DB-related<br/>change?"}
  I -->|optional deep check| D["TOKITO_RUN_DB_INTEGRATION=1<br/>api_* tests"]
  I --> PR[Open PR]
  D --> PR
```

From the repo root:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

Router and topology regression tests live in [`tokito-schematic-core`](https://github.com/TokitoAI/tokito-schematic-core) CI. Catalog MCP client tests live in [`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog) CI.

Editor gesture regression fixtures (`native/src/editor/regression_fixtures.rs`) run in CI and locally:

```bash
cargo nextest run -p tokito-native -E 'test(regression_fixtures)' --profile ci
```

Integration tests that exercise persistence and the optional HTTP layer use embedded Postgres. Set **`TOKITO_RUN_DB_INTEGRATION=1`** explicitly; CI enables it only for the serialized Linux integration step. The first run may download PostgreSQL binaries.

```bash
TOKITO_RUN_DB_INTEGRATION=1 make test-db
```

---

## Guidelines

- **Small, focused commits** with messages that explain *why*, not only *what*.
- **Match existing style** — modules, naming, error handling (`AppError`), SQLx patterns.
- **Update docs** when behavior or env vars change — **`README.md`**, **`docs/ARCHITECTURE.md`**, **`docs/SCHEMATIC_EDITOR.md`** (editor), and **`docs/API.md`** (HTTP test surface).
- **Never commit secrets** — document new settings keys in **`docs/SETTINGS.md`** only.

---

## Security

Do **not** file undisclosed vulnerabilities as public GitHub issues. Follow **[SECURITY.md](SECURITY.md)**.

---

## Licensing

By submitting a contribution, you agree it may be distributed under the project’s terms: **MIT**. See [`LICENSE`](LICENSE).
