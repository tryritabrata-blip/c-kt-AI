# Chat → BOM control

The BOM-side mirror of [docs/CHAT_SCHEMATIC_CONTROL.md](CHAT_SCHEMATIC_CONTROL.md). Same Runner, same `suggestion_card` primitive, same `<untrusted>` envelope discipline. This doc covers the BOM-specific deltas.

## Op vocabulary — keyed by `bom_line_id`

```rust
pub enum BomEditOp {
    AddBomLine    { part_id, quantity, notes, summary }
    RemoveBomLine { bom_line_id, summary }
    SetBomQuantity { bom_line_id, quantity, summary }
    SetBomNotes   { bom_line_id, notes, summary }
    SwapBomPart   { bom_line_id, new_part_id, preserve_quantity, summary }
    ReplaceBomLines { lines: Vec<BomLineInput>, summary }   // reserved whole-BOM replacement
}

pub struct BomEditBatch {
    pub ops: Vec<BomEditOp>,
    pub op_provenance: Vec<EditProvenance>,
    pub provenance: Vec<EditProvenance>,
    pub summary: String,
    pub base_document_revision: DocRevision,                // [u8; 16] xxhash3
    pub failure_note: Option<String>,
}
```

**All mutating ops are keyed by `bom_line_id`, not `part_id`.** The `bom_lines` table has no `UNIQUE (design_id, part_id)` constraint — one design can legitimately carry two lines for the same MPN (variants, DNI/DNP, mounted vs spare). Keying by `part_id` would silently mutate the wrong row.

`AddBomLine` is the deliberate exception — the row doesn't exist yet, so `bom_line_id` would be meaningless. The Runner's dispatch (`bom_propose_needs_disambiguation` in `services::runner`) skips the disambiguation pass specifically for `propose_add_bom_line`.

## `part_id → bom_line_id` disambiguation

For the mutating ops, the model commonly passes `part_id` (it's what the planner's reads return). The Runner runs `bom_validate::resolve_bom_line_by_part_id` against the projected BOM:

- 0 matches → `CatalogError::NotFound` returned to the model as a fixable tool error.
- 1 match → injected as `bom_line_id` into the args; handler proceeds.
- ≥ 2 matches → fixable tool error listing all candidate IDs so the model can pick one (or the user can disambiguate with `@bom-line:<uuid>`).

## Multi-document turns

A single `Runner::run` produces **up to two** `RunEvent::Suggestion` events — one schematic, one BOM — when the planner hands off to both editors sequentially in the same run. Both batches carry the same `turn_id` so the chat surface renders them as a visually-grouped pair. Each card is applied independently and atomically.

## Apply path

Chat receives, renders, and applies `SuggestionPayload::Bom`. `App::apply_chat_suggestion` loads the current BOM, runs selected ops through `bom_validate::validate_op` + `apply_op_to_projected`, then persists the projected result with `store::bom::replace_validated`. Rejected ops stay reflected in the card status; successful applies mark the BOM cache dirty so the BOM tab reloads from Postgres.

## Reference resolution — BOM extensions

On top of the schematic `@U3` / `@VBUS` mentions, the BOM side adds:

| Form | Resolves to |
|---|---|
| `@MPN:LM2596S-5.0/NOPB` | `Mpn { mpn }` — composer autocomplete pastes `@part:<uuid>` once chosen |
| `@part:<uuid>` | `Part { part_id }` — direct reference |
| `@bom-line:<uuid>` | `BomLine { bom_line_id }` — disambiguation lever when one MPN has multiple lines |

`get_selection` returns BOM panel selection alongside canvas selection (single `Selection` struct).

## Reconciliation with the schematic

`bom_sync::diff_summary` is the truth surface for whether BOM and schematic agree. The chat agent calls `reconcile_bom` as a tool, sees the divergence, and proposes BOM edits to bring them into sync. No new model surface needed.

`bom_sync::materialize_symbol_only_parts` keeps the required `bom_lines.part_id` FK intact for MCP/library-generated schematics. Symbols with no `part_id` but a concrete `symbol_id` are grouped into stable `parts` rows under `Tokito Schematic` (or explicit `MPN`/`MFR` fields when present), stamped back onto the live editor symbols, then counted into the BOM.

## Snapshot semantics

Same as schematic side — `base_document_revision: DocRevision = [u8; 16]` (xxhash3 of canonical JSON of BOM rows for the design, sorted by `(sort_order, id)`). On Apply, drift → reject ("BOM changed; re-ask"). Not `max(updated_at)` — TIMESTAMPTZ collides on rapid edits, and `max(updated_at)` doesn't change on row deletion.
