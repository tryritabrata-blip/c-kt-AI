# Docs reference (where the canonical human docs live)

Keep these updated per CONTRIBUTING when behavior changes:

- `README.md` — install/run, settings overview, shortcuts.
- Roadmap & live status — the [project board](https://github.com/orgs/TokitoAI/projects/1), not a file. `roadmap`-labelled cards are the horizon; see `memory/board-workflow.md`.
- `CONTRIBUTING.md` — workspace shape, pre-PR commands, doc-update obligations, MIT licensing.
- `SECURITY.md` — vuln disclosure.
- `docs/ARCHITECTURE.md` — system overview, mermaid diagrams, native module map.
- `docs/SCHEMATIC_EDITOR.md` — editor capabilities, tools, module map.
- `docs/SETTINGS.md` — `settings.toml` reference + always-on built-ins.
- `docs/API.md` — optional HTTP surface route map.
- `docs/RELEASES.md` — version/tag convention, release gates, artifacts, compatibility notes, and signing limitations.
- `docs/DATASHEET_VISUAL_RETRIEVAL.md` — pointer to public [`tokito-dsvire`](https://github.com/TokitoAI/tokito-dsvire).
- `docs/DSVIRE_INTERNAL.md` — private DS-ViRe paper portfolio, board, Tokito integration (not for the public repo).
- `packaging/README.md` — platform packaging implementation and manual release trigger.

Scripts: `scripts/audit.ps1` (Windows audit — fmt/clippy/tests/cargo-deny), `scripts/package-windows.ps1` (release packaging into `dist/Tokito/`), `scripts/test.ps1`, `Makefile` (`dev`, `test`, `test-db`, `lint`, `fmt`, `deny`, `check`).

Repo: **github.com/TokitoAI/tokito** (MIT). `Cargo.toml`'s `repository` / `homepage` fields point here.

## Local promo and motion workspace

`videos/` is intentionally gitignored. The current local promo workspace is `videos/tokito-promo/` and is authored with HyperFrames; its rendered MP4s, snapshots, music, and working composition files are not synchronized by normal repo commits.

**Why:** Video renders and frame-by-frame QA artifacts are large, iterative deliverables rather than product source.

**How to apply:** Treat `videos/tokito-promo/README.md`, `storyboard.md`, and `frame.md` as the local video contract, not as tracked repo documentation. Do not add `videos/` to a product PR unless a human explicitly changes the storage policy. The promo's inline schematic has its own byte-lock check; run `videos/tokito-promo/scripts/check-schematic-lock.mjs` before any final render.

## Platform repos (multi-repo layout)

Shared libraries and services are **separate repos** under `TokitoAI`, consumed by git tag/rev (see root `Cargo.toml` + `allow-git` in `deny.toml`). Full map, local `D:\old\` checkouts, and how-to-apply: [org-repos.md](org-repos.md).

| Repo | Pin (baseline) | Role |
|------|----------------|------|
| [tokito-schematic-core](https://github.com/TokitoAI/tokito-schematic-core) | tag `v0.1.0` | Pure topology, routing, validation |
| [tokito-catalog](https://github.com/TokitoAI/tokito-catalog) | tag `v0.1.0` | MCP catalog client + symbol format |
| [tokito-mcp](https://github.com/TokitoAI/tokito-mcp) | tag `v0.1.2` | Hosted symbol catalog server (public) |
| [tokito-ai](https://github.com/TokitoAI/tokito-ai) | runtime Cloud API | Tokito Cloud — auth, LLM gateway, metering |
| [tokito-companion](https://github.com/TokitoAI/tokito-companion) | runtime via Cloud | Mobile review companion (RN + UniFFI) |
| [ui](https://github.com/TokitoAI/ui) | pinned SHA | Shared egui components (`tokito_ui`) |
| [tokito-infra](https://github.com/TokitoAI/tokito-infra) | ops | Private deploy/infra configs |
| [homebrew-tokito](https://github.com/TokitoAI/homebrew-tokito) | packaging | Homebrew tap (public) |

Live v1.0 release gate (the repository split itself is complete): [docs/PLATFORM_REORG_PLAN.md](../docs/PLATFORM_REORG_PLAN.md). Board: epic [#230](https://github.com/TokitoAI/tokito/issues/230).
