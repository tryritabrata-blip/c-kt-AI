# TokitoAI org & local sibling checkouts

> Env-specific path note: on this Windows machine the sibling repos live under **`D:\old\`**. The GitHub org map is project-wide; the absolute paths are for agents working on Afnan's box.

**Org:** [`TokitoAI`](https://github.com/TokitoAI) — agents authenticated as `Afnanksalal` have `repo` + `project` + `admin:org` (via `gh`). Board lives at org project `1` — see [board-workflow.md](board-workflow.md).

**Why:** Tokito is multi-repo, not a monorepo. The desktop app workspace only has two Cargo members (`tokito`, `tokito-native`); shared libraries and cloud/mobile/infra live in sibling GitHub repos and are consumed by **git tag / git rev**, never by assuming a monorepo path. Local clones under `D:\old\` let agents edit a dependency without hunting remotes.

## Org repos (source of truth)

| Local dir | GitHub | Role | Consumed by desktop as |
|---|---|---|---|
| `D:\old\tokito` | [`TokitoAI/tokito`](https://github.com/TokitoAI/tokito) (private) | Desktop schematic studio + shared lib + optional Axum `/v1` | — (this repo) |
| `D:\old\tokito-catalog` | [`TokitoAI/tokito-catalog`](https://github.com/TokitoAI/tokito-catalog) (private) | MCP catalog client, `CatalogGrounding`, symbol format / `convert_symbol` | git tag `v0.1.0` |
| `D:\old\tokito-schematic-core` | [`TokitoAI/tokito-schematic-core`](https://github.com/TokitoAI/tokito-schematic-core) (private) | Pure schematic geometry/topology/routing/commands | git tag `v0.1.0` |
| `D:\old\ui` | [`TokitoAI/ui`](https://github.com/TokitoAI/ui) (private) | Shared egui design system crate **`tokito_ui`** | git rev pin (see `native/Cargo.toml`) |
| `D:\old\tokito-mcp` | [`TokitoAI/tokito-mcp`](https://github.com/TokitoAI/tokito-mcp) (public) | Hosted KiCad symbol catalog — MCP + REST (`https://mcp.tokito.dev/mcp`) | runtime HTTP; not a Cargo dep of desktop |
| `D:\old\tokito-ai` | [`TokitoAI/tokito-ai`](https://github.com/TokitoAI/tokito-ai) (private) | Tokito Cloud — accounts, LLM gateway, metering (`https://api.tokito.dev`) | runtime HTTP / JWT; not a Cargo dep |
| `D:\old\tokito-companion` | [`TokitoAI/tokito-companion`](https://github.com/TokitoAI/tokito-companion) (private) | Mobile companion (RN + UniFFI Rust core) — review/approve, not CAD edit | runtime via Cloud sync |
| `D:\old\tokito-infra` | [`TokitoAI/tokito-infra`](https://github.com/TokitoAI/tokito-infra) (private) | Private deploy/infra configs (kept out of public repos) | ops only |
| `D:\old\homebrew-tokito` | [`TokitoAI/homebrew-tokito`](https://github.com/TokitoAI/homebrew-tokito) (public) | Homebrew tap for desktop installs | packaging |
| `D:\old\tokito-dsvire` | [`TokitoAI/tokito-dsvire`](https://github.com/TokitoAI/tokito-dsvire) (public) | DS-ViRe — datasheet figure/region visual retrieval (spec + upcoming bench/impl) | API/MCP / packs (planned); not a Cargo dep yet |

Pinned Cargo deps in this checkout (verify before bumping):

```
# root Cargo.toml / native/Cargo.toml
tokito-catalog         = { git = ".../tokito-catalog", tag = "v0.1.0" }
tokito-schematic-core  = { git = ".../tokito-schematic-core", tag = "v0.1.0" }
tokito_ui              = { git = ".../ui", rev = "<sha>" }   # native only
```

## Also under `D:\old\` (not primary org product trees)

| Path | What it is |
|---|---|
| `D:\old\tokito-ai-sse` | Extra checkout of **`tokito-ai`** on branch `codex/sse-replay-pagination` — not a separate repo |
| `D:\old\tokito-migration-fix-build` | Stale/extra checkout of **`tokito`** at an older merge — prefer `D:\old\tokito` |
| `D:\old\releases` | Local release artifact drop (not a git repo) |
| `D:\old\dshield`, `D:\old\fld_shield` | Unrelated personal repos (`Afnanksalal/*`) — not Tokito |

## How to apply

- **Default:** edit `D:\old\tokito`. Library/UI/MCP/Cloud/Companion work happens in the matching sibling under `D:\old\<repo>`.
- **Cross-repo library change:** land + tag (or bump the pinned rev) in the sibling first, then `cargo update -p <crate>` in `tokito`. For a local-only build before publishing a tag, temporarily point Cargo at the sibling with a path override, e.g. in the consuming `Cargo.toml` or a root `[patch]` — do not leave path deps committed unless the team agrees.
- **UI primitives:** change `D:\old\ui` (`tokito_ui`), push, bump the `rev` in `native/Cargo.toml`, `cargo update -p tokito_ui`. Never hand-roll egui chrome in `native/` — see [ui-design-language.md](ui-design-language.md).
- **Catalog / MCP:** client+format in `tokito-catalog`; hosted server+SQLite pack in `tokito-mcp`. Desktop talks MCP only at runtime.
- **Cloud / Companion:** auth+gateway in `tokito-ai`; mobile review app in `tokito-companion`. Desktop settings/cloud client stay in this repo.
- **Infra / Homebrew:** deploy secrets stay out of public trees (`tokito-infra`); macOS formula in `homebrew-tokito`.
- **`gh`:** use `--repo TokitoAI/<name>` (or `cd` into the sibling). Project board cards are issues on **`TokitoAI/tokito`** only.
- The platform reorganization is complete. The live v1.0 release gate is [docs/PLATFORM_REORG_PLAN.md](../docs/PLATFORM_REORG_PLAN.md); board epic [#230](https://github.com/TokitoAI/tokito/issues/230) remains open until the cross-repo production gates pass.
