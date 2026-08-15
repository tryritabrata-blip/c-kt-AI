# How Tokito works

Tokito is **desktop software**: one window, local data, and internal AI/catalog services used only when configured.

## What runs on your computer

The **Tokito** application bundles:

- **Studio UI**: Chat-first shell, egui schematic canvas, BOM panel, PCB placeholder, 3D preview/dock panels, command palette, Settings modal, and Export modal.
- **Design engine**: Shared Rust core: transactional schematic model, deterministic connectivity/routing, validation (ERC), exports, AI runner orchestration, SQL data access.
- **Local database**: PostgreSQL binaries managed in-process (pg-embed). Your designs, parts, BOM, and research artifacts are stored here. Data directory is under the OS app-data path (e.g. `%LOCALAPPDATA%\tokito\` on Windows).

There are no extra servers for you to install or containers to run for normal use.

```mermaid
flowchart TB
  subgraph app[Tokito desktop]
    UI[Studio UI]
    ENG[Design engine]
  end
  subgraph local[On your machine]
    DB[(Local PostgreSQL)]
  end
  subgraph external[Internal / configured services]
    A[LLM provider gateway]
    C[Tokito MCP catalog]
  end
  UI <--> ENG
  ENG <--> DB
  ENG --> A
  ENG --> C
```

## AI build flow (simplified)

1. You describe the hardware in **Chat**.
2. The planner gathers the current schematic/BOM state, selection, symbol context, and catalog grounding.
3. The planner hands off to editor agents that emit typed schematic/BOM operations.
4. Tokito renders proposal cards; you **review** and apply selected edits before they mutate the canvas or BOM.

```mermaid
flowchart TD
  P[Chat prompt] --> C[Context + grounding]
  C --> E[Editor agents]
  E --> B[Typed schematic/BOM batch]
  B --> S[Suggestion card]
  S --> Y[Your review and edits]
```

## Data model (overview)

- **Identity**: local user for single-seat workflows.
- **Catalog**: manufacturers, parts, offers.
- **Designs**: metadata, intent, research, schematic tables, JSON document for the editor, BOM lines.

## Native studio modules (high level)

| Area | Role |
|------|------|
| `native/src/editor/` | Canvas, tools, connectivity sync, ERC markers, undo |
| `native/src/app/studio/` | Chat shell, schematic panels, inspector, command palette |
| `native/src/mcad_viewer/` | 3D board preview |
| `native/src/base_symbols.rs` | Warm symbol cache + KiCad-style canvas painting over the catalog symbols |
| [`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog) | Hosted MCP catalog client, symbol conversion, and shared symbol format parser |
| [`tokito-schematic-core`](https://github.com/TokitoAI/tokito-schematic-core) | Stable-ID topology, atomic commands, connectivity, local routing, and resource limits |
| `src/connectivity/` | Legacy compatibility/export connectivity used during the editor strangler migration |

Editor behavior and exports: [SCHEMATIC_EDITOR.md](SCHEMATIC_EDITOR.md).

## Repository layout

The Cargo workspace has two members (`tokito`, `tokito-native`) and git-tagged library dependencies:

- `tokito` — persistence, services, v2 compatibility adapters, migrations, and the optional HTTP binary.
- `tokito-native` — the egui desktop app and editor projection.
- [`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog) — hosted MCP catalog access and symbol formats.
- [`tokito-schematic-core`](https://github.com/TokitoAI/tokito-schematic-core) — pure integer geometry/topology, commands, connectivity, routing, validation, and limits. It has no egui, rendering, database, persistence, or network dependencies.

The native canvas is a projection of `tokito-schematic-core::CoreDocument`. Human gestures and accepted AI batches stage in v2 compatibility form, then publish one validated `CommandStack` transaction; undo/redo restores exact canonical snapshots and connectivity rebuilds as immutable derived state. Preview geometry never mutates the canonical document.

The v2 adapter preserves `SchematicDocument` compatibility while upgrading stable pin anchors by symbol UUID. Fractional coordinates and non-quarter-turn rotations are quantized with diagnostics; unresolved legacy pin anchors preserve geometry as explicit free nodes. Future schemas, duplicate/missing identities, non-finite or out-of-range coordinates, and oversized documents fail before publication. Production bounds include 16 MiB HTTP document bodies, 128 sheets, 100,000 symbols, 1,000,000 pins/wire segments, bounded routing/spatial expansion, and undo history capped at 256 transactions or an estimated 256 MiB.

Document saves atomically update the editor JSON and normalized graph. Reading an older supported document first writes its original JSON to `design_schematic_document_backups` and publishes the upgraded document in the same SQL transaction; subsequent reads do not create duplicate upgrade backups. These database recovery rows are separate from user-created workspace backup folders.

---

## Maintainer note: HTTP surface

The same `tokito` library can drive an optional **in-process HTTP stack** used for automated tests and advanced setups. It is **not** the primary way you use the product day to day. Route-level detail for that layer lives in [`API.md`](API.md).
