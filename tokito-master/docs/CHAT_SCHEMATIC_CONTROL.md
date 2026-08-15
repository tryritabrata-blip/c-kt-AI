# Chat → schematic control

How the chat agent drives schematic mutation. Architecture map: [docs/AI_HARNESS.md](AI_HARNESS.md). Runner mechanics: [docs/RUNNER.md](RUNNER.md). Parallel doc for BOM: [docs/CHAT_BOM_CONTROL.md](CHAT_BOM_CONTROL.md).

## Mental model

Chat is the conversational front end to the typed-op surface. Three outcomes per user message:

1. **Query** — agent answers in text; no batch emitted.
2. **Single-op proposal** — one `propose_*` + `commit_batch` → one suggestion card.
3. **Multi-op proposal** — N `propose_*` + `commit_batch` → one card with N ops.

The schematic only changes after the user clicks Apply. Runner returns when `commit_batch` fires; chat surface holds cards Pending until the user's accept/reject — that's a fresh `Runner::run`.

## Op vocabulary (`src/models/edit_ops.rs`)

```rust
pub enum SchematicEditOp {
    AddInstance { ref_des, part_id, symbol_id, value, position, rotation, summary }
    RemoveInstance { ref_des, summary }
    MoveInstance { ref_des, dx, dy, summary }              // world units, integer-rounded
    RotateInstance { ref_des, degrees, summary }           // i32 ∈ {0, 90, 180, 270}
    ConnectPins { net_name, pins: Vec<(ref_des, pin_name)>, summary }
    DisconnectPin { ref_des, pin_name, summary }
    SetInstanceField { ref_des, field, value, summary }
    SwapPart { ref_des, new_part_id, summary }             // cascades to footprint in apply
    RenameNet { from, to, summary }
    RenameInstance { from_ref_des, to_ref_des, summary }   // via SchematicEditor::rename_symbol
}

// Greenfield prompts go through the editor's `submit_design_plan` tool,
// which deterministically expands {parts, nets} into a flat sequence of
// AddInstance + ConnectPins ops (see `services::editor_agent::expand_design_plan`).
// The legacy whole-doc `ReplaceSchematic` variant was deleted in PR #100.

pub struct SchematicEditBatch {
    pub ops: Vec<SchematicEditOp>,
    pub op_provenance: Vec<EditProvenance>,
    pub provenance: Vec<EditProvenance>,
    pub summary: String,
    pub base_document_revision: DocRevision,   // [u8; 16] xxhash3 of canonical JSON
    pub failure_note: Option<String>,
}
```

Editor uses `propose_*` tools to construct ops; Runner validates against the projected doc and queues into the per-run buffer.

## Reference resolution — hybrid

Composer parses `@`-mentions out of the user's message into `Vec<EntityRef>`:

| Form | Resolves to |
|---|---|
| `@U3` | `Instance { ref_des: "U3" }` |
| `@VBUS` | `Net { name: "VBUS" }` |
| `@MPN:LM2596S-5.0/NOPB` (whitespace-terminated) | `Mpn { mpn }` |
| `@part:<uuid>` | `Part { part_id }` |
| `@bom-line:<uuid>` | `BomLine { bom_line_id }` |

V1 heuristic for bare `@<token>`: uppercase + at least one digit → `Instance`; else `Net`.

Plus `get_selection` tool returns canvas + BOM-panel + compact Place-panel snapshot. The Place context includes the current query/scope, any armed placement, and the top visible symbol/part/catalog candidates so phrases like "place the searched resistor" resolve without the user repeating `Device:R` or a part UUID. Both reach the agent — selection in a system note, references as a structured field on the user turn. Wrapped in `<untrusted>...</untrusted>` per the security baseline.

## Snapshot + staleness

Every batch carries `base_document_revision: DocRevision = [u8; 16]` — xxhash3 of canonical JSON of the schematic at the moment `commit_batch` fired. On Apply, if the document drifted (user edited the canvas while the batch was Pending) the batch is **rejected** with a chat message: "Schematic changed since this was proposed. Re-ask if you still want it." No server-side rebase. Documented LSP / ProseMirror default. Auto-retry alternative deferred per [docs/AI_ROADMAP.md §C](AI_ROADMAP.md).

## Apply path

`App::apply_chat_suggestion(design_id, thread_id, entry_id, op_selected, ctx)` routes the selected schematic batch through `App.pending_edit_batch` + `pending_edit_selected`, calls `apply_pending_edit_batch`, updates the chat entry's `SuggestionStatus::AppliedAll` / `AppliedPartial { applied, total }`, and pushes an `AppliedNote` so the agent sees the outcome on its next turn. The helper receives the rendering thread id so subchats apply to the card that rendered them, not whichever chat is active later in the frame.

## Chat transcript

`Vec<ChatEntry>` per thread, in `native/src/app/studio/chat/model.rs`:

- `UserMessage { id, body, references, selection }`
- `AssistantText { id, body, streaming, agent_name }` — `streaming = true` while Delta events append
- `ToolCallNote { id, agent_name, tool_name, brief }` — collapsed
- `SuggestionCard { id, turn_id, payload, status, card_state }`
- `AppliedNote { id, turn_id, applied_op_indices, rejected_op_indices }`
- `SystemNote { id, body }`

Persistence is in-memory — DB persistence deferred per [docs/AI_ROADMAP.md §A](AI_ROADMAP.md).

## Suggestion UI

The `tokito_ui::components::suggestion_card` primitive renders chat proposal cards. Per-op accept/reject checkbox + bulk Apply selected / Discard all. Status badge tracks `Pending → AppliedAll | AppliedPartial { applied, total } | Discarded | StaleRejected`.

Canvas hover-highlight on row hover: V1 ships highlight-affected-elements; full ghost-preview rendering (dashed adds, strikethrough removes, ghost nets) deferred per [docs/AI_ROADMAP.md §B](AI_ROADMAP.md).
