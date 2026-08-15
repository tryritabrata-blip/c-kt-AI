# Tokito

**Describe the board. AI drafts it. You own the schematic.**

[![CI](https://github.com/TokitoAI/tokito/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/TokitoAI/tokito/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/Rust-1.88%2B-orange.svg)](rust-toolchain.toml)

Tokito is a desktop schematic studio: AI turns a hardware request into an engineering plan, proposes schematic/BOM edits, and you refine everything on a native canvas — symbols, wiring, ERC, exports. Your project data lives locally; remote AI/catalog calls are routed through Tokito's internal provider and MCP catalog plumbing when configured.

## What you get

- **AI-assisted engineering** — Prompt → reasoning in Chat → typed schematic/BOM proposal → user approval before anything lands on the canvas. See [docs/ARCHITECTURE.md § AI build flow](docs/ARCHITECTURE.md).
- **Schematic editor** — Library symbols, pin-anchored wiring, validated transactional edits, deterministic connectivity, multi-sheet hierarchies, live + on-demand ERC, and local orthogonal routing. See [docs/SCHEMATIC_EDITOR.md](docs/SCHEMATIC_EDITOR.md).
- **Local workspace** — Projects, designs, schematic documents, BOM, notes, and recovery data live under your app-data folder. No containers, no daemons.
- **Catalog grounding** — Symbols stream from the hosted [tokito-mcp](https://github.com/TokitoAI/tokito-mcp) catalog at runtime (ephemeral in-memory cache on the desktop). Import user `.tokito_sym` / `.kicad_sym` libraries from the Place panel.
- **Exports** — SVG, PDF (plot + pack), KiCad schematic, KiCad/netlist outputs, BOM CSV, MCAD handoff JSON, and project bundles from the Export modal.

## Install

### Windows (recommended path)

Prereqs: Rust 1.88+ and [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the C++ workload.

```powershell
.\scripts\package-windows.ps1
```

Run **`Tokito.exe`** from the produced `dist/Tokito/` folder. Keep the **`assets`** folder beside the executable.

Data lives under **`%LOCALAPPDATA%\tokito\`** (`settings.toml`, projects, embedded Postgres). First launch may download the Postgres binaries once.

### macOS / Linux (from source)

Prereqs: Rust 1.88+. On Linux also install the egui native deps:

```bash
sudo apt-get install -y libgtk-3-dev libx11-dev libxcb-render0-dev \
                        libxcb-shape0-dev libxcb-xfixes0-dev \
                        libxkbcommon-dev libwayland-dev
```

Then:

```bash
cargo run --release -p tokito-native
```

Data lives under your platform's app-data path (e.g. `~/Library/Application Support/tokito/` on macOS, `~/.local/share/tokito/` on Linux).

## First run

1. Open **Settings** in Studio.
2. Choose product-level preferences: theme/export behavior, editor behavior, and database path/port.
3. Start in **Chat**. Ask Tokito for a circuit, review the engineering plan and proposal card, then apply the selected edits.

No `.env` file is required for normal use; a one-time import from a legacy `.env` is supported.

## Configuration

Primary config: **`settings.toml`** in the app-data folder. Studio **Settings** exposes only product-level preferences; AI provider, MCP routing, and service endpoints are internal/developer plumbing, even though compatibility keys still exist in the file.

| Area | Purpose |
|------|---------|
| General | Theme, default export format, export open/reveal behavior |
| Editor | ERC strictness, bus tool, BOM auto-add |
| Database | Embedded Postgres port, version, data directory |
| Internal TOML keys | AI/MCP/server compatibility keys used by developer builds and migration paths |

On by default: **OS keychain**, **ERC strict**, **bus tool**, **hosted MCP catalog grounding**, **BOM auto-add**, and **open/reveal after export**. See [docs/SETTINGS.md](docs/SETTINGS.md) for the full reference.

## Keyboard shortcuts

| Key | Action |
|-----|--------|
| `Q` | Select |
| `W` | Wire |
| `K` | Sheet port (hierarchical) |
| `N` | Net label |
| `H` | Pan |
| `G` / `S` | Grid / snap (toolbar) |
| `Home` | Zoom to fit |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `Ctrl/Cmd+Enter` | Send AI build prompt |
| `Ctrl+Shift+P` | Command palette |

## Symbols

The desktop sources part symbols from the hosted **tokito-mcp** catalog (`POST /mcp` at `mcp.tokito.dev` by default). Geometry is cached in an ephemeral in-memory LRU for the session — there is no bundled `symbols.sqlite` in release builds. Import external `.tokito_sym` or `.kicad_sym` trees via **Place → Import symbol library**. The catalog server repo: [tokito-mcp](https://github.com/TokitoAI/tokito-mcp).

For a part not yet published, expand **Place > Add part by MPN**, enter the
exact manufacturer, MPN, and package, then choose **Index datasheet PDF**.
Signed-in users can follow or cancel the durable project/design job in the
same panel. Progress resumes through Companion realtime after reconnect or
restart; a successful job can then be resolved and placed normally.

### Companion sync

Sign in under **Settings → Account** once. Tokito then keeps Companion connected automatically: project/design metadata, canonical schematics, BOMs, design chat, and suggestion decisions move both ways in real time. The client persists its event cursor and mutation outbox, resumes the SSE journal after disconnects, and surfaces genuine version conflicts instead of silently overwriting either device. Physical pick-and-place remains desktop-only.

## Architecture in one paragraph

A two-member Cargo workspace (**`tokito`** + **`tokito-native`**) with git-tagged library deps: **`tokito-catalog`** ([repo](https://github.com/TokitoAI/tokito-catalog)) for hosted MCP symbol access and symbol formats; **`tokito-schematic-core`** ([repo](https://github.com/TokitoAI/tokito-schematic-core)) for stable-ID topology, validated transactions, deterministic connectivity, and local routing. The native canvas is a projection of canonical core state. Schematic JSON and its normalized graph save in one database transaction; bounded compatibility imports reject malformed/oversized documents, and automatic schema upgrades preserve the previous JSON first. Full picture: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Docs

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — System overview, AI build flow
- [docs/SCHEMATIC_EDITOR.md](docs/SCHEMATIC_EDITOR.md) — Editor capabilities and module map
- [docs/SETTINGS.md](docs/SETTINGS.md) — `settings.toml` reference
- [docs/API.md](docs/API.md) — HTTP layer (reads the same `settings.toml` when run as a service)
- [docs/RELEASES.md](docs/RELEASES.md) — Versioning, release workflow, artifacts, and signing limits
- [Project board](https://github.com/orgs/TokitoAI/projects/1) — Roadmap, status, active work

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) for build, test, and PR guidelines.

Before opening a PR:

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Windows users can run **`.\scripts\audit.ps1`** which wraps fmt, clippy, tests, and `cargo-deny`.

## Security

Vulnerability reports: see [SECURITY.md](SECURITY.md).

## License

MIT — see [LICENSE](LICENSE).
