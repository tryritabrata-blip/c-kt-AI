# Schematic editor

The native studio canvas is a full schematic editor backed by the pure `tokito-schematic-core` transactional model. Canvas vectors remain a render/gesture projection; validated core state owns persistence, connectivity, and undo/redo.

## Capabilities

- **Library symbols** - Hosted Tokito MCP catalog symbols plus user `.tokito_sym` libraries; import `.kicad_sym` via Place > Import symbol library.
- **Placement** - Symbols tab, saved parts, power nets, and primitive helpers. Catalog grounding comes through the Tokito MCP backend; no bundled/local symbol database is used.
- **Wiring** - Orthogonal click-routed wires can start from pins, junctions, wire interiors, or grid points; wire-interior clicks split the target segment and add a junction; net names come from labels and power symbols.
- **Connectivity** - Deterministic immutable rebuild on edit; stable `net_id`; explicit T-junction/crossing semantics; net highlight and ERC markers.
- **Tools** - Select, wire, net label, hierarchical sheet port, power, junction, no-connect, bus, text, pan.
- **Editing** - Undo/redo, copy/paste, rotate/mirror with wire reroute, multi-select move, orthogonal endpoint/bend drag, and instance-local pin number/name overrides in Properties. Pin overrides retain an immutable electrical key, so connected wires do not detach; catalog identity and embedded source provenance remain unchanged. Accepted gestures immediately re-project from canonical state so the canvas cannot drift from save/undo state.
- **Sheets** - Multi-sheet documents with hierarchical labels (`child_sheet/net`) and per-sheet paper metadata (A4, A3, Letter, portrait/landscape). Design Manager can add, rename, and delete sheets. Deletion is confirmed, refuses the final sheet, removes parent sheet-symbol references and their anchored wires, and commits as one undoable transaction.
- **Validation** - Live ERC (light) while editing; full ERC on demand before export.

## Module map

| Path | Role |
|------|------|
| `native/src/editor/` | Canvas, tools, interaction, connectivity sync |
| `native/src/base_symbols.rs` | Symbol library load and paint |
| [`tokito-catalog` `symbol_format/`](https://github.com/TokitoAI/tokito-catalog/tree/master/src/symbol_format) | S-expression symbol files (parse + write); `convert_symbol` emits the same `Symbol` type |
| [`tokito-schematic-core`](https://github.com/TokitoAI/tokito-schematic-core) | Stable-ID topology, atomic commands, deterministic connectivity, local routing, limits |
| `src/connectivity/` | Legacy compatibility/export graph during the core migration |

## Exports

Schematic geometry flushes to `SchematicDocument` JSON, then netlists (S-expression, connectivity text), SVG, PDF, and MCAD handoff JSON.

Editor saves validate bounded document input and atomically persist both the full JSON document and its normalized database graph. Automatic schema upgrades preserve the previous JSON in a recovery record before publishing the upgrade. Undo history accounts for dynamic pin/string/embedded-symbol data, and spatial/routing searches are bounded to prevent malformed or very large designs from consuming unbounded resources.

## Compatibility and current limits

- Existing schema-v2 `SchematicDocument` JSON remains the persistence/interchange format. Stable symbol UUIDs are preferred for pin anchors; legacy refdes anchors are accepted when resolvable and are upgraded on export.
- `DocumentPin.key` is the stable per-instance anchor identity. It is optional for backward compatibility; older documents derive the same key from pin number/name. Editable pin number/name values are metadata and never rewrite that key.
- Fractional electrical coordinates and non-quarter-turn rotations are quantized with compatibility diagnostics. Unsupported future schemas, non-finite/out-of-range coordinates, duplicate identities, missing sheets, and oversized documents are rejected without changing the saved design.
- Visual crossings do not conduct. A T connection needs an explicit shared endpoint/junction; the router returns geometry but never rewrites topology by itself.
- Multi-unit symbol parsing records the unit count, but editor placement still loads unit 1 only. Per-unit placement such as U1A/U1B remains unsupported.
- Recovery rows created during automatic schema upgrades live in the local database. They are not currently exposed as a user-facing restore browser; workspace backups/export bundles remain the manual recovery path.

See [ARCHITECTURE.md](ARCHITECTURE.md) for how the editor fits the desktop app.
