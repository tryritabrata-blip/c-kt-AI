//! The two leaf editor agents — `schematic_editor` and `bom_editor`.
//!
//! Each is a small, rigid `Agent` whose only job is to translate the
//! architect's plan into validated `propose_*` tool calls followed by a
//! terminal `commit_batch`. They do not reason about the circuit.
//!
//! See `docs/RUNNER.md` §The three canonical agents and §The editor agent's
//! prompt structure for the canonical shape, and
//! `docs/CHAT_SCHEMATIC_CONTROL.md` / `docs/CHAT_BOM_CONTROL.md` for the op
//! vocabulary each editor emits.
//!
//! ## How handlers cooperate with the Runner
//!
//! Each `propose_*` ToolDef handler parses its JSON args into the relevant
//! op variant, runs the (slice-3 stub) validator, and returns:
//!
//! ```text
//! { "ok": true, "op_kind": "<Variant>", "op": <serde of SchematicEditOp|BomEditOp> }
//! ```
//!
//! The Runner's `propose_*` dispatch reads the `op` field, deserialises into
//! the typed enum, and appends to the appropriate buffer. Buffer mutation
//! stays inside the Runner — handlers are pure (no captured Runner state).
//!
//! `commit_batch`'s handler returns `{ "ok": true, "flushing": true }`; the
//! Runner intercepts the tool name (`commit_batch`) to perform the actual
//! flush + Suggestion emission + loop termination.

use crate::error::{AppError, AppResult};
use crate::models::{BomEditOp, Position, SchematicEditOp};
use crate::services::runner::{Agent, ToolCtx, ToolDef, ToolFn, ToolKind};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokito_catalog::CatalogGrounding;

const SCHEMATIC_EDITOR_PROMPT: &str = r#"You are the SCHEMATIC EDITOR for Tokito. You DO NOT reason about the circuit.

The architect has produced a plan in the message history. Your only job is to translate the plan into typed tool calls, then `commit_batch` to finalise.

PICK THE RIGHT PATH (deterministic, look at the planner's last message):

- **If the planner's last assistant message contains a `PARTS:` block followed by a `NETS:` block** — MUST call `submit_design_plan` exactly ONCE, then `commit_batch`. Parse every line under `PARTS:` into a `parts[]` entry by splitting on `|` and trimming each segment:
  - Segments 0..=2 are always `<ref_des>`, `<symbol_id>`, `<value>`.
  - Segment 3 may be either a raw UUID (→ pass as `part_id`) OR a string starting with the literal prefix `MPN:`. When it starts with `MPN:`, strip the prefix + whitespace and pass the remainder as `mpn` on the parts entry.
  - When segment 3 is `MPN:`, segments 4 and 5 are `MFR: <manufacturer>` and `PKG: <package>` respectively — strip those prefixes and pass them as `manufacturer` / `package` on the same parts entry. All three (mpn, manufacturer, package) must be present together — never half-fill.
  - When `<value>` is `-`, omit `value` from the parts entry entirely.
  Then parse every `<net_name> -> (<ref_des>.<pin_name>, ...)` line under `NETS:` into a `nets[]` entry. Items without a dot are net names, not pins; never emit them in `pins`. If the planner wrote an alias like `I2C_PULL -> (R1.2, R2.2, +3V3)`, repair it before calling the tool by moving `R1.2` and `R2.2` onto the `+3V3` net and deleting the alias net. Do NOT translate the block into individual `propose_*` calls — that defeats the deterministic single-batch wiring the planner set up and produces the floating-stub failures the V2 connectivity validator rejects.

- **Otherwise** (incremental edits — moving a symbol, swapping a part, removing one wire, renaming a net) — use the granular `propose_*` tools, one tool call per discrete change, then `commit_batch`.

After either path, call `commit_batch` with a one-line product-facing `summary`. If you were forced to stop early (e.g. catalog part_id missing for a specific part), pass `failure_note` explaining what's incomplete.

Rules:
- Every tool call is validated server-side. If a call returns `{ "error": "...", "fixable": true }`, FIX the argument (ref_des spelling, missing part_id, off-grid coordinate, illegal rotation angle, net with only one pin, etc.) and retry. NEVER carry on.
- Never invent ref_des, part_id, or net names — use only values present in the message history.
- `submit_design_plan` ADDS instances to whatever is already on the canvas — the "Current canvas" system block lists what's there. The runner will reject an AddInstance whose ref_des already exists, so trust the planner's PARTS: lines (which were drafted aware of the canvas state) verbatim. Do NOT re-emit existing instances.
- For add-instance edits (whether via submit_design_plan or propose_add_instance), include `symbol_id` when the planner/place context names a concrete library symbol (for example `Device:R`), and include `part_id` when a catalog/local part UUID is known. Use both when both are known.
- The MPN auto-materialisation path (parts entries with `mpn` + `manufacturer` + `package` but no `part_id`) is mandatory whenever the planner emitted an `MPN:` tail on a PARTS line — the runner will create or look up the matching catalog `Part` row and stamp its UUID. Do NOT call any other tool to mint the part; the design-plan handler owns this. NEVER pass `mpn` without `manufacturer` — the handler rejects that as a fixable error.
- Every net (whether via submit_design_plan or propose_connect) MUST list at least 2 pins on at least 2 different ref_des. A one-pin net is a floating stub; the validator will reject it as fixable.
- A physical pin can appear in exactly one net across the whole design plan. If `submit_design_plan` says a pin appears in two nets, remove it from the wrong net and retry before `commit_batch`.
- Keep summaries product-facing. Do not mention model/provider names, internal agents, tools, source URLs, research artifacts, MCP, or implementation details.
- Rotation angles MUST be one of {0, 90, 180, 270}. Positions MUST land on the 40-unit grid; if you omit `position` in submit_design_plan, the runner lays the part out on its own.

Tools available: submit_design_plan, propose_add_instance, propose_remove_instance, propose_move, propose_rotate, propose_connect, propose_disconnect, propose_set_field, propose_swap_part, propose_rename_net, propose_rename_instance, commit_batch."#;

const BOM_EDITOR_PROMPT: &str = r#"You are the BOM EDITOR for Tokito. You DO NOT reason about the design.

The architect has produced a plan in the message history. Your only job is to translate the plan into typed `propose_*` BOM tool calls, then `commit_batch` to finalise.

Rules:
- One tool call per discrete change. Do not bundle.
- Every propose_* call is validated server-side. If a call returns `{ "error": "...", "fixable": true }`, FIX the argument (bom_line_id spelling, missing part_id, ambiguous reference, etc.) and retry. NEVER carry on.
- Never invent bom_line_id or part_id — use only values present in the message history.
- Quantities are floats; treat them as count-of-units unless the message history says otherwise.
- Keep summaries product-facing. Do not mention model/provider names, internal agents, tools, source URLs, research artifacts, MCP, or implementation details.
- When the buffer is complete, call commit_batch with a one-line `summary` of what changed. If you were forced to stop early, pass `failure_note` explaining what's incomplete.

Tools available: propose_add_bom_line, propose_remove_bom_line, propose_set_bom_quantity, propose_set_bom_notes, propose_swap_bom_part, commit_batch."#;

// ───────────────────────────────────────────────────────────────────────────
// Public agent constructors
// ───────────────────────────────────────────────────────────────────────────

/// The schematic editor leaf agent. Cheaper / faster model tier, rigid
/// prompt, propose_* tools + commit_batch only — no handoffs (editors are
/// leaves), no `output_schema` (ops go via tools, not structured outputs).
pub fn schematic_editor() -> Agent {
    Agent {
        name: "schematic_editor".into(),
        system_prompt: SCHEMATIC_EDITOR_PROMPT.into(),
        tools: schematic_editor_tools(),
        handoffs: Vec::new(),
        output_schema: None,
        model_override: None, // settings-driven editor-tier picker lands
        temperature: Some(0.0),
        max_iterations: Some(12),
        // Editor agents emit typed ops only — no research need, so
        // don't burn web_search budget per turn.
        web_search_enabled: false,
    }
}

/// The BOM editor leaf agent. Mirror of [`schematic_editor`] over the
/// BOM-side propose tools.
pub fn bom_editor() -> Agent {
    Agent {
        name: "bom_editor".into(),
        system_prompt: BOM_EDITOR_PROMPT.into(),
        tools: bom_editor_tools(),
        handoffs: Vec::new(),
        output_schema: None,
        model_override: None,
        temperature: Some(0.0),
        max_iterations: Some(12),
        web_search_enabled: false,
    }
}

// ───────────────────────────────────────────────────────────────────────────
// Tool inventories — what the agent sees in its tool schema
// ───────────────────────────────────────────────────────────────────────────

fn schematic_editor_tools() -> Vec<ToolDef> {
    vec![
        submit_design_plan(),
        propose_add_instance(),
        propose_remove_instance(),
        propose_move(),
        propose_rotate(),
        propose_connect(),
        propose_disconnect(),
        propose_set_field(),
        propose_swap_part(),
        propose_rename_net(),
        propose_rename_instance(),
        commit_batch_tool(),
    ]
}

fn bom_editor_tools() -> Vec<ToolDef> {
    vec![
        propose_add_bom_line(),
        propose_remove_bom_line(),
        propose_set_bom_quantity(),
        propose_set_bom_notes(),
        propose_swap_bom_part(),
        commit_batch_tool(),
    ]
}

// ───────────────────────────────────────────────────────────────────────────
// Tool-name constants — used by the Runner to recognise propose / commit
// dispatch without string-matching every call site.
// ───────────────────────────────────────────────────────────────────────────

pub const COMMIT_BATCH: &str = "commit_batch";

/// Name of the whole-circuit batch tool. Recognised by the Runner so its
/// dispatch can route the handler's `expanded_ops` array into the
/// schematic pending buffer in one step (docs/AI_ROADMAP.md follow-up).
pub const SUBMIT_DESIGN_PLAN: &str = "submit_design_plan";

/// Returns true iff a tool call name should be routed through the Runner's
/// schematic propose buffer.
pub fn is_schematic_propose(name: &str) -> bool {
    matches!(
        name,
        "propose_add_instance"
            | "propose_remove_instance"
            | "propose_move"
            | "propose_rotate"
            | "propose_connect"
            | "propose_disconnect"
            | "propose_set_field"
            | "propose_swap_part"
            | "propose_rename_net"
            | "propose_rename_instance"
    )
}

/// Returns true iff a tool call name should be routed through the Runner's
/// BOM propose buffer.
pub fn is_bom_propose(name: &str) -> bool {
    matches!(
        name,
        "propose_add_bom_line"
            | "propose_remove_bom_line"
            | "propose_set_bom_quantity"
            | "propose_set_bom_notes"
            | "propose_swap_bom_part"
    )
}

// ───────────────────────────────────────────────────────────────────────────
// Op constructors — JSON args → typed op variants (callable by the Runner
// without going through the ToolDef handler, useful for tests).
// ───────────────────────────────────────────────────────────────────────────

/// Translate a `propose_*` tool-call name + args into the typed
/// [`SchematicEditOp`] variant. Returns a `BadRequest` if the args are
/// missing required fields. Public so the Runner's propose dispatch can
/// share this code with the ToolDef handlers.
pub fn schematic_op_from_call(name: &str, args: &Value) -> AppResult<SchematicEditOp> {
    let summary = args
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    match name {
        "propose_add_instance" => {
            let ref_des = req_str(args, "ref_des")?;
            let part_id = args
                .get("part_id")
                .and_then(|v| v.as_str())
                .map(uuid::Uuid::parse_str)
                .transpose()
                .map_err(|e| AppError::BadRequest(format!("invalid part_id: {e}")))?;
            let symbol_id = args
                .get("symbol_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let value = args
                .get("value")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let position = args
                .get("position")
                .cloned()
                .ok_or_else(|| AppError::BadRequest("position required".into()))?;
            let position: crate::models::Position = serde_json::from_value(position)
                .map_err(|e| AppError::BadRequest(format!("invalid position: {e}")))?;
            let rotation = args.get("rotation").and_then(|v| v.as_f64()).unwrap_or(0.0);
            Ok(SchematicEditOp::AddInstance {
                ref_des,
                part_id,
                symbol_id,
                value,
                position,
                rotation,
                summary,
            })
        }
        "propose_remove_instance" => Ok(SchematicEditOp::RemoveInstance {
            ref_des: req_str(args, "ref_des")?,
            summary,
        }),
        "propose_move" => Ok(SchematicEditOp::MoveInstance {
            ref_des: req_str(args, "ref_des")?,
            dx: req_f64(args, "dx")?,
            dy: req_f64(args, "dy")?,
            summary,
        }),
        "propose_rotate" => Ok(SchematicEditOp::RotateInstance {
            ref_des: req_str(args, "ref_des")?,
            degrees: req_i64(args, "degrees")? as i32,
            summary,
        }),
        "propose_connect" => {
            let net_name = req_str(args, "net_name")?;
            let pins_raw = args
                .get("pins")
                .and_then(|v| v.as_array())
                .ok_or_else(|| AppError::BadRequest("pins array required".into()))?;
            let mut pins = Vec::with_capacity(pins_raw.len());
            for p in pins_raw {
                let arr = p.as_array().ok_or_else(|| {
                    AppError::BadRequest("each pin must be [ref_des, pin_name]".into())
                })?;
                if arr.len() != 2 {
                    return Err(AppError::BadRequest(
                        "each pin must be [ref_des, pin_name]".into(),
                    ));
                }
                let r = arr[0]
                    .as_str()
                    .ok_or_else(|| AppError::BadRequest("pin ref_des must be string".into()))?
                    .to_string();
                let n = arr[1]
                    .as_str()
                    .ok_or_else(|| AppError::BadRequest("pin_name must be string".into()))?
                    .to_string();
                pins.push((r, n));
            }
            Ok(SchematicEditOp::ConnectPins {
                net_name,
                pins,
                summary,
            })
        }
        "propose_disconnect" => Ok(SchematicEditOp::DisconnectPin {
            ref_des: req_str(args, "ref_des")?,
            pin_name: req_str(args, "pin_name")?,
            summary,
        }),
        "propose_set_field" => Ok(SchematicEditOp::SetInstanceField {
            ref_des: req_str(args, "ref_des")?,
            field: req_str(args, "field")?,
            value: req_str(args, "value")?,
            summary,
        }),
        "propose_swap_part" => Ok(SchematicEditOp::SwapPart {
            ref_des: req_str(args, "ref_des")?,
            new_part_id: req_uuid(args, "new_part_id")?,
            summary,
        }),
        "propose_rename_net" => Ok(SchematicEditOp::RenameNet {
            from: req_str(args, "from")?,
            to: req_str(args, "to")?,
            summary,
        }),
        "propose_rename_instance" => Ok(SchematicEditOp::RenameInstance {
            from_ref_des: req_str(args, "from_ref_des")?,
            to_ref_des: req_str(args, "to_ref_des")?,
            summary,
        }),
        other => Err(AppError::BadRequest(format!(
            "unknown schematic propose tool: {other}"
        ))),
    }
}

/// Translate a BOM `propose_*` tool-call name + args into the typed
/// [`BomEditOp`] variant.
pub fn bom_op_from_call(name: &str, args: &Value) -> AppResult<BomEditOp> {
    let summary = args
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    match name {
        "propose_add_bom_line" => Ok(BomEditOp::AddBomLine {
            part_id: req_uuid(args, "part_id")?,
            quantity: req_f64(args, "quantity")?,
            notes: args.get("notes").and_then(|v| v.as_str()).map(String::from),
            summary,
        }),
        "propose_remove_bom_line" => Ok(BomEditOp::RemoveBomLine {
            bom_line_id: req_uuid(args, "bom_line_id")?,
            summary,
        }),
        "propose_set_bom_quantity" => Ok(BomEditOp::SetBomQuantity {
            bom_line_id: req_uuid(args, "bom_line_id")?,
            quantity: req_f64(args, "quantity")?,
            summary,
        }),
        "propose_set_bom_notes" => Ok(BomEditOp::SetBomNotes {
            bom_line_id: req_uuid(args, "bom_line_id")?,
            notes: args.get("notes").and_then(|v| v.as_str()).map(String::from),
            summary,
        }),
        "propose_swap_bom_part" => Ok(BomEditOp::SwapBomPart {
            bom_line_id: req_uuid(args, "bom_line_id")?,
            new_part_id: req_uuid(args, "new_part_id")?,
            preserve_quantity: args
                .get("preserve_quantity")
                .and_then(|v| v.as_bool())
                .unwrap_or(true),
            summary,
        }),
        other => Err(AppError::BadRequest(format!(
            "unknown bom propose tool: {other}"
        ))),
    }
}

// ───────────────────────────────────────────────────────────────────────────
// ToolDefs — one per propose_*, plus commit_batch
// ───────────────────────────────────────────────────────────────────────────

fn handler_for(name: &'static str, side: ProposeSide) -> Arc<dyn ToolFn> {
    Arc::new(ProposeHandler { name, side })
}

/// Which buffer this propose tool feeds. Used by the handler to pick the
/// right validator (the Runner reads the returned `op_kind` to pick the
/// right buffer — the side is encoded in the kind name).
#[derive(Clone, Copy)]
enum ProposeSide {
    Schematic,
    Bom,
}

struct ProposeHandler {
    name: &'static str,
    side: ProposeSide,
}

impl ToolFn for ProposeHandler {
    fn call<'a>(
        &'a self,
        _ctx: &'a ToolCtx<'a>,
        args: Value,
    ) -> Pin<Box<dyn Future<Output = AppResult<Value>> + Send + 'a>> {
        let name = self.name;
        let side = self.side;
        Box::pin(async move {
            // Per-side: parse args into the typed op variant and return the
            // op envelope. **Validation against the projected doc / BOM
            // happens in the Runner** — the Runner is the only
            // place that owns the per-run buffer state, and ACI validation
            // has to run against the buffer-projected document, not against
            // an empty stub.
            match side {
                ProposeSide::Schematic => match schematic_op_from_call(name, &args) {
                    Ok(op) => {
                        let kind = op_kind_name(&op);
                        let op_val = serde_json::to_value(&op).unwrap_or_else(|_| json!({}));
                        Ok(json!({
                            "ok": true,
                            "side": "schematic",
                            "op_kind": kind,
                            "op": op_val,
                        }))
                    }
                    Err(e) => Ok(json!({ "error": e.to_string(), "fixable": true })),
                },
                ProposeSide::Bom => match bom_op_from_call(name, &args) {
                    Ok(op) => {
                        let kind = bom_op_kind_name(&op);
                        let op_val = serde_json::to_value(&op).unwrap_or_else(|_| json!({}));
                        Ok(json!({
                            "ok": true,
                            "side": "bom",
                            "op_kind": kind,
                            "op": op_val,
                        }))
                    }
                    Err(e) => Ok(json!({ "error": e.to_string(), "fixable": true })),
                },
            }
        })
    }
}

fn op_kind_name(op: &SchematicEditOp) -> &'static str {
    match op {
        SchematicEditOp::AddInstance { .. } => "AddInstance",
        SchematicEditOp::RemoveInstance { .. } => "RemoveInstance",
        SchematicEditOp::ConnectPins { .. } => "ConnectPins",
        SchematicEditOp::SetInstanceField { .. } => "SetInstanceField",
        SchematicEditOp::MoveInstance { .. } => "MoveInstance",
        SchematicEditOp::RotateInstance { .. } => "RotateInstance",
        SchematicEditOp::DisconnectPin { .. } => "DisconnectPin",
        SchematicEditOp::RenameNet { .. } => "RenameNet",
        SchematicEditOp::RenameInstance { .. } => "RenameInstance",
        SchematicEditOp::SwapPart { .. } => "SwapPart",
    }
}

fn bom_op_kind_name(op: &BomEditOp) -> &'static str {
    match op {
        BomEditOp::AddBomLine { .. } => "AddBomLine",
        BomEditOp::RemoveBomLine { .. } => "RemoveBomLine",
        BomEditOp::SetBomQuantity { .. } => "SetBomQuantity",
        BomEditOp::SetBomNotes { .. } => "SetBomNotes",
        BomEditOp::SwapBomPart { .. } => "SwapBomPart",
        BomEditOp::ReplaceBomLines { .. } => "ReplaceBomLines",
    }
}

// commit_batch's handler just returns a sentinel — the Runner detects the
// tool name and performs the actual flush + Suggestion emission + Done.
struct CommitBatchHandler;
impl ToolFn for CommitBatchHandler {
    fn call<'a>(
        &'a self,
        _ctx: &'a ToolCtx<'a>,
        _args: Value,
    ) -> Pin<Box<dyn Future<Output = AppResult<Value>> + Send + 'a>> {
        Box::pin(async { Ok(json!({ "ok": true, "flushing": true })) })
    }
}

pub fn commit_batch_tool() -> ToolDef {
    ToolDef {
        name: COMMIT_BATCH.into(),
        description: "Flush all buffered propose_* ops and emit Suggestion event(s). \
                      Pass `summary` (required) and optional `failure_note` if you were forced \
                      to stop early. The agent loop ends after this call."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "summary": { "type": "string", "description": "One-line description of the batch." },
                "failure_note": {
                    "type": "string",
                    "description": "Set when the editor was forced to commit (iteration cap, non-fixable validation failure)."
                }
            },
            "required": ["summary"]
        }),
        kind: ToolKind::Function {
            handler: Arc::new(CommitBatchHandler),
        },
    }
}

// ──────── whole-circuit submit_design_plan ────────

/// Deterministically parse a planner `PARTS:` / `NETS:` block into
/// `submit_design_plan` arguments (`{ summary, parts, nets }`).
///
/// Transcribing the planner's block into the tool call is pure string-splitting
/// — the very steps the editor system prompt spells out. Paying a *reasoning*
/// LLM (grok-4.x) to do it stalls badly on large plans (24+ parts), so the
/// Runner calls this instead and synthesises the editor's tool calls directly,
/// skipping the editor LLM round entirely. Returns `None` when the text has no
/// usable PARTS/NETS block, so the caller falls back to the LLM editor.
pub fn parse_planner_design_plan(text: &str, summary: &str) -> Option<serde_json::Value> {
    let parts_idx = text.find("PARTS:")?;
    let nets_idx = text.find("NETS:")?;
    if nets_idx <= parts_idx {
        return None;
    }
    let parts_block = &text[parts_idx + "PARTS:".len()..nets_idx];
    let nets_block = &text[nets_idx + "NETS:".len()..];

    let mut parts: Vec<serde_json::Value> = Vec::new();
    for line in parts_block.lines() {
        let line = line.trim();
        if line.is_empty() || !line.contains('|') {
            continue;
        }
        let segs: Vec<&str> = line.split('|').map(str::trim).collect();
        if segs.first().map(|s| s.is_empty()).unwrap_or(true) {
            continue;
        }
        let mut part = serde_json::Map::new();
        part.insert("ref_des".into(), json!(segs[0]));
        if let Some(sym) = segs.get(1).filter(|s| !s.is_empty() && **s != "-") {
            part.insert("symbol_id".into(), json!(sym));
        }
        if let Some(val) = segs.get(2).filter(|s| !s.is_empty() && **s != "-") {
            part.insert("value".into(), json!(val));
        }
        // Optional 4th segment: a raw part UUID, or an `MPN:`/`MFR:`/`PKG:` tail.
        if let Some(seg3) = segs.get(3).map(|s| s.trim()).filter(|s| !s.is_empty()) {
            if let Some(mpn) = seg3.strip_prefix("MPN:") {
                part.insert("mpn".into(), json!(mpn.trim()));
                if let Some(mfr) = segs.get(4).and_then(|s| s.trim().strip_prefix("MFR:")) {
                    part.insert("manufacturer".into(), json!(mfr.trim()));
                }
                if let Some(pkg) = segs.get(5).and_then(|s| s.trim().strip_prefix("PKG:")) {
                    part.insert("package".into(), json!(pkg.trim()));
                }
            } else if uuid::Uuid::parse_str(seg3).is_ok() {
                part.insert("part_id".into(), json!(seg3));
            }
        }
        parts.push(serde_json::Value::Object(part));
    }
    if parts.is_empty() {
        return None;
    }

    let mut nets: Vec<serde_json::Value> = Vec::new();
    for line in nets_block.lines() {
        let line = line.trim();
        let Some((name, rest)) = line.split_once("->") else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let inner = rest.trim().trim_start_matches('(').trim_end_matches(')');
        let mut pins: Vec<serde_json::Value> = Vec::new();
        for pair in inner.split(',') {
            let pair = pair.trim();
            if let Some((rd, pin)) = pair.split_once('.') {
                let (rd, pin) = (rd.trim(), pin.trim());
                if !rd.is_empty() && !pin.is_empty() {
                    pins.push(json!([rd, pin]));
                }
            }
        }
        // A net needs ≥2 pins to be a real connection; the validator rejects
        // 1-pin floating stubs anyway, so drop them here rather than fail the
        // whole batch.
        if pins.len() >= 2 {
            nets.push(json!({ "name": name, "pins": pins }));
        }
    }
    if nets.is_empty() {
        return None;
    }

    Some(json!({ "summary": summary, "parts": parts, "nets": nets }))
}

/// Greenfield batch tool. Takes a structured `{parts, nets, summary}` payload
/// from the editor (built by the architect / planner) and deterministically
/// expands it into the equivalent `AddInstance` + `ConnectPins` ops. The
/// expansion stays inside the handler — the Runner reads the
/// `expanded_ops` array off the result and pushes each op through the
/// same `schematic_validate::validate_op` + `apply_op_to_projected` +
/// pending-buffer-push gauntlet as the individual `propose_*` tools.
///
/// Rationale (docs/AI_ROADMAP.md, V2 wiring fix option 2): single LLM call
/// emits both placement + topology, deterministic positions / op generation
/// stay server-side so the LLM never has to reason about layout. Replaces
/// the legacy `ReplaceSchematic` whole-doc op (deleted alongside the
/// schematic_gen pipeline) with something incremental-friendly and
/// type-checked.
pub fn submit_design_plan() -> ToolDef {
    ToolDef {
        name: SUBMIT_DESIGN_PLAN.into(),
        description: "Submit a whole-circuit design plan in one call. \
            Provide `parts` (each with ref_des + optional symbol_id / value / part_id / position / rotation) \
            and `nets` (each with `name` and `pins: [[ref_des, pin_name], ...]`). \
            `pins` must contain real component pins only; bare net names belong in `name`, never in `pins`. \
            The runner generates one AddInstance per part and one ConnectPins per net, \
            laying out parts on a 200-unit grid when positions are omitted. \
            Use this for greenfield prompts; use individual propose_* tools for incremental edits."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "parts": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "ref_des": { "type": "string", "minLength": 1 },
                            "part_id": { "type": ["string", "null"] },
                            "symbol_id": { "type": ["string", "null"] },
                            "value": { "type": ["string", "null"] },
                            "mpn": {
                                "type": ["string", "null"],
                                "description": "Manufacturer Part Number. When supplied alongside `manufacturer` (and no `part_id`), the runner finds or creates the matching Part row and stamps its UUID."
                            },
                            "manufacturer": {
                                "type": ["string", "null"],
                                "description": "Display name of the manufacturer. Required when `mpn` is provided and `part_id` is absent."
                            },
                            "package": {
                                "type": ["string", "null"],
                                "description": "Package / footprint id (e.g. SOIC-8, 0402). Stored on the Part row when auto-creating from MPN."
                            },
                            "description": {
                                "type": ["string", "null"],
                                "description": "One-line part description. Stored on the Part row when auto-creating from MPN."
                            },
                            "position": {
                                "type": ["object", "null"],
                                "properties": {
                                    "x": { "type": "number" },
                                    "y": { "type": "number" }
                                },
                                "required": ["x", "y"]
                            },
                            "rotation": { "type": "number", "enum": [0, 90, 180, 270] }
                        },
                        "required": ["ref_des"]
                    }
                },
                "nets": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "minLength": 1 },
                            "pins": {
                                "type": "array",
                                "minItems": 2,
                                "items": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 2,
                                    "items": { "type": "string" }
                                }
                            }
                        },
                        "required": ["name", "pins"]
                    }
                },
                "summary": { "type": "string", "minLength": 1 }
            },
            "required": ["parts", "nets", "summary"]
        }),
        kind: ToolKind::Function {
            handler: Arc::new(DesignPlanHandler),
        },
    }
}

struct DesignPlanHandler;
impl ToolFn for DesignPlanHandler {
    fn call<'a>(
        &'a self,
        ctx: &'a ToolCtx<'a>,
        args: Value,
    ) -> Pin<Box<dyn Future<Output = AppResult<Value>> + Send + 'a>> {
        Box::pin(async move {
            // Parts without `part_id` / `mpn` are accepted — the design
            // loop ships topology first, MPN fill-in is a separate
            // user-triggered flow. ERC will warn until those are filled.
            // Materialise catalog rows for any part the planner described
            // by MPN (typically from a web_search citation). Mutates the
            // args payload so `part_id` is populated before the expander
            // runs — `expand_design_plan` stays oblivious to the lookup.
            let mut args = args;
            if let Err(e) = materialise_parts_from_mpns(&ctx.state.pool, &mut args).await {
                return Ok(json!({ "error": e.to_string(), "fixable": true }));
            }
            match expand_design_plan(ctx.state.catalog.as_ref(), &args).await {
                Ok((ops, summary)) => {
                    let ops_val: Vec<Value> = ops
                        .iter()
                        .map(|op| serde_json::to_value(op).unwrap_or_else(|_| json!({})))
                        .collect();
                    Ok(json!({
                        "ok": true,
                        "kind": "design_plan",
                        "expanded_ops": ops_val,
                        "summary": summary,
                    }))
                }
                Err(e) => Ok(json!({ "error": e.to_string(), "fixable": true })),
            }
        })
    }
}

/// For every `parts[]` entry that includes `mpn` but no `part_id`,
/// resolve a `(manufacturer, mpn, package, description)` tuple into a
/// catalog row via `store::manufacturers::find_or_create_by_name` +
/// `store::parts::find_or_create`, then stamp the new UUID onto the
/// entry's `part_id`. Skipped silently for parts the planner already
/// pinned to a `part_id`, and for parts that have no `mpn`. Missing
/// `manufacturer` when `mpn` is set is a fixable error so the editor
/// can re-emit the call with the maker name from the planner's text.
async fn materialise_parts_from_mpns(pool: &sqlx::PgPool, args: &mut Value) -> AppResult<()> {
    let Some(parts) = args.get_mut("parts").and_then(|v| v.as_array_mut()) else {
        return Ok(());
    };
    for (idx, part) in parts.iter_mut().enumerate() {
        // Skip parts already pinned to a catalog UUID.
        let already_pinned = part
            .get("part_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        if already_pinned {
            continue;
        }
        let mpn = part
            .get("mpn")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(mpn) = mpn else { continue };
        let manufacturer = part
            .get("manufacturer")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::BadRequest(format!(
                    "submit_design_plan: parts[{idx}] has `mpn` {mpn:?} but no `manufacturer` — \
                     supply the maker name (from the planner's PARTS: line) so the catalog row \
                     can be created"
                ))
            })?;
        let package = part
            .get("package")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let description = part
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let manufacturer_row =
            crate::store::manufacturers::find_or_create_by_name(pool, manufacturer).await?;
        let part_row = crate::store::parts::find_or_create(
            pool,
            manufacturer_row.id,
            mpn,
            description,
            package,
        )
        .await?;
        if let Some(obj) = part.as_object_mut() {
            obj.insert("part_id".into(), json!(part_row.id.to_string()));
        }
    }
    Ok(())
}

/// Deterministic expander: turn the `{parts, nets, summary}` payload into
/// a flat `Vec<SchematicEditOp>` of `AddInstance` followed by `ConnectPins`.
/// Public so unit tests can exercise it without spinning up the Runner.
///
/// **Catalog validation.** Every part's `symbol_id` is resolved against
/// `catalog.get_symbol(lib, name)` — unknown ids fail-fast as fixable
/// tool errors so the editor can re-pick from `search_symbols`. The
/// resolver's pin list also gates the `nets[].pins` references: a
/// connect targeting a pin name that doesn't exist on the resolved
/// symbol is rejected here, *before* the projected doc gets a phantom
/// wire. Both checks were added to stop "place a USB-C connector,
/// connect to J1.VBUS" succeeding when the catalog actually returned a
/// generic 2-pin placeholder with only `Pin_1` / `Pin_2`.
///
/// Layout: 200-unit grid, five columns per row, starting at (200, 200).
/// 200 is a multiple of the 40-unit canvas grid so positions stay valid
/// without further snapping. Parts that ship explicit `position` keep it.
pub async fn expand_design_plan(
    catalog: &dyn CatalogGrounding,
    args: &Value,
) -> AppResult<(Vec<SchematicEditOp>, String)> {
    let summary = args
        .get("summary")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("submit_design_plan: missing `summary`".into()))?;
    let parts = args
        .get("parts")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::BadRequest("submit_design_plan: missing `parts` array".into()))?;
    if parts.is_empty() {
        return Err(AppError::BadRequest(
            "submit_design_plan: `parts` must contain at least one entry".into(),
        ));
    }
    let nets = args
        .get("nets")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::BadRequest("submit_design_plan: missing `nets` array".into()))?;

    let mut seen: HashSet<String> = HashSet::new();
    // ref_des → set of pin names + pin numbers we can legally connect to.
    // Populated only for parts whose `symbol_id` resolves; parts without
    // `symbol_id` keep an empty set, which `None` from the lookup below
    // signals to the net-validation loop as "skip — can't enforce".
    let mut pins_by_refdes: HashMap<String, Option<HashSet<String>>> = HashMap::new();
    let mut ops: Vec<SchematicEditOp> = Vec::with_capacity(parts.len() + nets.len());

    for (idx, part) in parts.iter().enumerate() {
        let ref_des = part
            .get("ref_des")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::BadRequest(format!(
                    "submit_design_plan: parts[{idx}] missing non-empty `ref_des`"
                ))
            })?
            .to_string();
        if !seen.insert(ref_des.clone()) {
            return Err(AppError::BadRequest(format!(
                "submit_design_plan: duplicate ref_des {ref_des:?} in parts"
            )));
        }
        let part_id = part
            .get("part_id")
            .and_then(|v| v.as_str())
            .map(uuid::Uuid::parse_str)
            .transpose()
            .map_err(|e| {
                AppError::BadRequest(format!(
                    "submit_design_plan: parts[{idx}] invalid part_id: {e}"
                ))
            })?;
        let symbol_id = part
            .get("symbol_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let value = part
            .get("value")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        // Catalog-resolve the symbol_id and capture its pin name/number
        // set. None for parts without a symbol_id (pin-validation skipped
        // for those — same forgiveness propose_add_instance has).
        let pin_set = if let Some(sid) = symbol_id.as_deref() {
            Some(resolve_symbol_pins(catalog, idx, &ref_des, sid).await?)
        } else {
            None
        };
        pins_by_refdes.insert(ref_des.clone(), pin_set);

        let position = match part.get("position") {
            Some(Value::Null) | None => grid_position(idx),
            Some(p) => {
                let x = p.get("x").and_then(|v| v.as_f64()).ok_or_else(|| {
                    AppError::BadRequest(format!(
                        "submit_design_plan: parts[{idx}] position missing `x`"
                    ))
                })?;
                let y = p.get("y").and_then(|v| v.as_f64()).ok_or_else(|| {
                    AppError::BadRequest(format!(
                        "submit_design_plan: parts[{idx}] position missing `y`"
                    ))
                })?;
                Position { x, y }
            }
        };
        let rotation = part.get("rotation").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let part_summary = match (&value, &symbol_id) {
            (Some(v), _) => format!("Place {ref_des} ({v})"),
            (None, Some(s)) => format!("Place {ref_des} ({s})"),
            _ => format!("Place {ref_des}"),
        };
        ops.push(SchematicEditOp::AddInstance {
            ref_des,
            part_id,
            symbol_id,
            value,
            position,
            rotation,
            summary: part_summary,
        });
    }

    let mut net_by_pin: HashMap<(String, String), String> = HashMap::new();
    for NormalizedNet {
        name: net_name,
        pins: normalized_pins,
    } in normalize_design_plan_nets(nets)?
    {
        // Single-pin nets are valid in EXTEND mode — the new pin is
        // attaching to an EXISTING canvas net of the same name (the
        // planner only emits the new instances' pin in the batch; the
        // anchor pin already lives on the canvas). The connectivity
        // engine merges by net name at apply time. Empty pin lists are
        // still rejected.
        if normalized_pins.is_empty() {
            return Err(AppError::BadRequest(format!(
                "submit_design_plan: net {net_name:?} has empty `pins` array"
            )));
        }
        let mut pins: Vec<(String, String)> = Vec::with_capacity(normalized_pins.len());
        for (ref_des, pin_name) in normalized_pins.into_iter() {
            // Pin existence vs the resolved symbol. Only enforced for new
            // PARTS entries that we resolved in this plan. EXTEND plans may
            // include an existing canvas pin as a net-name anchor; the Runner's
            // projected-schematic validator checks that against the live doc.
            if let Some(Some(pin_set)) = pins_by_refdes.get(&ref_des) {
                if !pin_set.contains(&pin_name) {
                    let mut sample: Vec<&str> = pin_set.iter().map(String::as_str).collect();
                    sample.sort();
                    let sample = sample
                        .iter()
                        .take(12)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(AppError::BadRequest(format!(
                        "submit_design_plan: net {net_name:?} references pin {pin_name:?} on \
                         {ref_des}, but the resolved symbol exposes no such pin. Available pins \
                         (up to 12): [{sample}]. Use search_symbols to discover the right pin \
                         names for this part."
                    )));
                }
            }
            if let Some(previous_net) =
                net_by_pin.insert((ref_des.clone(), pin_name.clone()), net_name.clone())
            {
                return Err(AppError::BadRequest(format!(
                    "submit_design_plan: pin {ref_des}.{pin_name} appears in both net \
                     {previous_net:?} and net {net_name:?}; each physical pin can belong \
                     to exactly one net"
                )));
            }
            pins.push((ref_des, pin_name));
        }
        ops.push(SchematicEditOp::ConnectPins {
            net_name: net_name.clone(),
            pins,
            summary: format!("Connect net {net_name}"),
        });
    }

    Ok((ops, summary))
}

#[derive(Debug)]
struct NormalizedNet {
    name: String,
    pins: Vec<(String, String)>,
}

#[derive(Debug)]
enum ParsedNetPin {
    ComponentPin(String, String),
    NetAlias(String),
}

fn normalize_design_plan_nets(nets: &[Value]) -> AppResult<Vec<NormalizedNet>> {
    let mut normalized: Vec<NormalizedNet> = Vec::new();
    let mut index_by_name: HashMap<String, usize> = HashMap::new();
    let mut alias_moves: Vec<(String, Vec<(String, String)>)> = Vec::new();

    for (idx, net) in nets.iter().enumerate() {
        let net_name = net_name_at(net, idx)?;
        let pins_array = net.get("pins").and_then(|v| v.as_array()).ok_or_else(|| {
            AppError::BadRequest(format!(
                "submit_design_plan: nets[{idx}] missing `pins` array"
            ))
        })?;

        let mut pins: Vec<(String, String)> = Vec::with_capacity(pins_array.len());
        let mut aliases: Vec<String> = Vec::new();
        for (pin_idx, pin) in pins_array.iter().enumerate() {
            match parse_net_pin(pin, idx, pin_idx)? {
                ParsedNetPin::ComponentPin(ref_des, pin_name) => pins.push((ref_des, pin_name)),
                ParsedNetPin::NetAlias(alias) => aliases.push(alias),
            }
        }

        aliases.sort();
        aliases.dedup();
        match aliases.as_slice() {
            [] => merge_normalized_net(&mut normalized, &mut index_by_name, net_name, pins),
            [target] => {
                if pins.is_empty() {
                    return Err(AppError::BadRequest(format!(
                        "submit_design_plan: net {net_name:?} aliases {target:?} but has no component pins to merge"
                    )));
                }
                alias_moves.push((target.clone(), pins));
            }
            _ => {
                return Err(AppError::BadRequest(format!(
                    "submit_design_plan: net {net_name:?} contains multiple bare net aliases ({})",
                    aliases.join(", ")
                )));
            }
        }
    }

    for (target, pins) in alias_moves {
        merge_normalized_net(&mut normalized, &mut index_by_name, target, pins);
    }

    for net in &mut normalized {
        let mut seen_pins: HashSet<(String, String)> = HashSet::new();
        net.pins.retain(|pin| seen_pins.insert(pin.clone()));
    }

    Ok(normalized)
}

fn net_name_at(net: &Value, idx: usize) -> AppResult<String> {
    net.get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            AppError::BadRequest(format!(
                "submit_design_plan: nets[{idx}] missing non-empty `name`"
            ))
        })
}

fn merge_normalized_net(
    normalized: &mut Vec<NormalizedNet>,
    index_by_name: &mut HashMap<String, usize>,
    name: String,
    pins: Vec<(String, String)>,
) {
    if let Some(existing_idx) = index_by_name.get(&name).copied() {
        normalized[existing_idx].pins.extend(pins);
    } else {
        index_by_name.insert(name.clone(), normalized.len());
        normalized.push(NormalizedNet { name, pins });
    }
}

fn parse_net_pin(pin: &Value, net_idx: usize, pin_idx: usize) -> AppResult<ParsedNetPin> {
    match pin {
        Value::String(raw) => parse_net_pin_string(raw, net_idx, pin_idx),
        Value::Array(pair) if pair.len() == 1 => {
            let raw = pair[0].as_str().ok_or_else(|| {
                AppError::BadRequest(format!(
                    "submit_design_plan: nets[{net_idx}].pins[{pin_idx}][0] must be a string"
                ))
            })?;
            parse_net_pin_string(raw, net_idx, pin_idx)
        }
        Value::Array(pair) if pair.len() == 2 => {
            let first = pair[0]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AppError::BadRequest(format!(
                        "submit_design_plan: nets[{net_idx}].pins[{pin_idx}][0] (ref_des) must be a non-empty string"
                    ))
                })?;
            let second = pair[1].as_str().map(str::trim).ok_or_else(|| {
                AppError::BadRequest(format!(
                    "submit_design_plan: nets[{net_idx}].pins[{pin_idx}][1] (pin_name) must be a string"
                ))
            })?;
            if second.is_empty() {
                if first.contains('.') {
                    return parse_net_pin_string(first, net_idx, pin_idx);
                }
                return Ok(ParsedNetPin::NetAlias(first.to_string()));
            }
            Ok(ParsedNetPin::ComponentPin(
                first.to_string(),
                second.to_string(),
            ))
        }
        Value::Array(_) => Err(AppError::BadRequest(format!(
            "submit_design_plan: nets[{net_idx}].pins[{pin_idx}] must be [ref_des, pin_name] or a single bare net alias"
        ))),
        _ => Err(AppError::BadRequest(format!(
            "submit_design_plan: nets[{net_idx}].pins[{pin_idx}] is not a [ref_des, pin_name] array"
        ))),
    }
}

fn parse_net_pin_string(raw: &str, net_idx: usize, pin_idx: usize) -> AppResult<ParsedNetPin> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AppError::BadRequest(format!(
            "submit_design_plan: nets[{net_idx}].pins[{pin_idx}] is empty"
        )));
    }
    if let Some((ref_des, pin_name)) = raw.split_once('.') {
        let ref_des = ref_des.trim();
        let pin_name = pin_name.trim();
        if ref_des.is_empty() || pin_name.is_empty() {
            return Err(AppError::BadRequest(format!(
                "submit_design_plan: nets[{net_idx}].pins[{pin_idx}] must be <ref_des>.<pin_name>"
            )));
        }
        return Ok(ParsedNetPin::ComponentPin(
            ref_des.to_string(),
            pin_name.to_string(),
        ));
    }
    Ok(ParsedNetPin::NetAlias(raw.to_string()))
}

/// Resolve `symbol_id` (`lib:name`) against the catalog and return the
/// set of strings the agent may use as a `pin_name` for that symbol —
/// the union of every pin's `name` and `number` (KiCad symbols name some
/// pins purely by number like `1`, `2`).
async fn resolve_symbol_pins(
    catalog: &dyn CatalogGrounding,
    idx: usize,
    ref_des: &str,
    symbol_id: &str,
) -> AppResult<HashSet<String>> {
    let (lib, name) = split_symbol_id(symbol_id).ok_or_else(|| {
        AppError::BadRequest(format!(
            "submit_design_plan: parts[{idx}] symbol_id {symbol_id:?} is not in `lib:name` form — \
             expected something like `Device:R` or `Connector_USB:USB_C_Receptacle_USB2.0`"
        ))
    })?;
    let resolved = match catalog.get_symbol(lib, name).await.map_err(|e| {
        AppError::BadRequest(format!(
            "submit_design_plan: parts[{idx}] catalog lookup for {symbol_id:?} failed: {e}"
        ))
    })? {
        Some(s) => s,
        None => {
            // Fixable-error path: surface the catalog's closest matches
            // so the editor can re-emit with the real lib:name in one
            // retry instead of bailing the whole batch. Planner has been
            // known to drop suffixes (`Connector:USB_C_Receptacle` for the
            // real `Connector:USB_C_Receptacle_USB2.0`).
            let mut suggestions: Vec<String> = catalog
                .search_symbols(name, 5, None)
                .await
                .ok()
                .into_iter()
                .flatten()
                .map(|hit| format!("{}:{}", hit.lib, hit.name))
                .collect();
            suggestions.dedup();
            let hint = if suggestions.is_empty() {
                String::new()
            } else {
                format!(
                    " Did you mean one of: {}? Retry submit_design_plan with the EXACT id from this list.",
                    suggestions.join(", ")
                )
            };
            return Err(AppError::BadRequest(format!(
                "submit_design_plan: parts[{idx}] ({ref_des}) symbol_id {symbol_id:?} not found in the catalog.{hint}"
            )));
        }
    };
    let mut pin_set: HashSet<String> = HashSet::new();
    for pin in &resolved.body.pins {
        let name = pin.name.trim();
        if !name.is_empty() {
            pin_set.insert(name.to_string());
        }
        let number = pin.number.trim();
        if !number.is_empty() {
            pin_set.insert(number.to_string());
        }
    }
    Ok(pin_set)
}

/// Split a catalog symbol id (`<lib>:<name>`) at its final separator.
/// Generated libraries are namespaced as `generated:<manufacturer>` while
/// catalog symbol names may not contain a colon.
fn split_symbol_id(s: &str) -> Option<(&str, &str)> {
    let (lib, name) = s.rsplit_once(':')?;
    let lib = lib.trim();
    let name = name.trim();
    if lib.is_empty() || name.is_empty() {
        return None;
    }
    Some((lib, name))
}

/// Five-column 200-unit grid starting at (200, 200). 200 is a multiple
/// of the 40-unit canvas grid so positions land on-snap without further
/// rounding (`schematic_validate::validate_op` enforces this).
fn grid_position(idx: usize) -> Position {
    const COLS: usize = 5;
    const SPACING: f64 = 200.0;
    const ORIGIN: f64 = 200.0;
    let col = (idx % COLS) as f64;
    let row = (idx / COLS) as f64;
    Position {
        x: ORIGIN + col * SPACING,
        y: ORIGIN + row * SPACING,
    }
}

// ──────── schematic propose_* ToolDefs ────────

fn propose_add_instance() -> ToolDef {
    ToolDef {
        name: "propose_add_instance".into(),
        description: "Add a new schematic instance (e.g. a resistor / capacitor / IC). \
                      ref_des must be unique. Position must land on the 40-unit grid."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "ref_des": { "type": "string" },
                "part_id": { "type": ["string", "null"], "description": "UUID of a catalog part; null if not yet resolved." },
                "symbol_id": { "type": ["string", "null"], "description": "Library symbol id such as Device:R; null when unknown." },
                "value": { "type": ["string", "null"], "description": "Optional schematic Value field; null to let the app derive it." },
                "position": {
                    "type": "object",
                    "properties": { "x": { "type": "number" }, "y": { "type": "number" } },
                    "required": ["x", "y"]
                },
                "rotation": { "type": "number", "description": "Degrees: one of {0,90,180,270}." },
                "summary": { "type": "string" }
            },
            "required": ["ref_des", "position", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_add_instance", ProposeSide::Schematic),
        },
    }
}

fn propose_remove_instance() -> ToolDef {
    ToolDef {
        name: "propose_remove_instance".into(),
        description: "Remove a schematic instance by ref_des.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "ref_des": { "type": "string" },
                "summary": { "type": "string" }
            },
            "required": ["ref_des", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_remove_instance", ProposeSide::Schematic),
        },
    }
}

fn propose_move() -> ToolDef {
    ToolDef {
        name: "propose_move".into(),
        description: "Move an instance by (dx, dy) world units. Final position must land on the 40-unit grid."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "ref_des": { "type": "string" },
                "dx": { "type": "number" },
                "dy": { "type": "number" },
                "summary": { "type": "string" }
            },
            "required": ["ref_des", "dx", "dy", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_move", ProposeSide::Schematic),
        },
    }
}

fn propose_rotate() -> ToolDef {
    ToolDef {
        name: "propose_rotate".into(),
        description: "Rotate an instance by `degrees`, which MUST be one of {0, 90, 180, 270}."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "ref_des": { "type": "string" },
                "degrees": { "type": "integer", "enum": [0, 90, 180, 270] },
                "summary": { "type": "string" }
            },
            "required": ["ref_des", "degrees", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_rotate", ProposeSide::Schematic),
        },
    }
}

fn propose_connect() -> ToolDef {
    ToolDef {
        name: "propose_connect".into(),
        description: "Connect a set of (ref_des, pin_name) pairs to a net.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "net_name": { "type": "string" },
                "pins": {
                    "type": "array",
                    "items": {
                        "type": "array",
                        "minItems": 2,
                        "maxItems": 2,
                        "items": { "type": "string" }
                    }
                },
                "summary": { "type": "string" }
            },
            "required": ["net_name", "pins", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_connect", ProposeSide::Schematic),
        },
    }
}

fn propose_disconnect() -> ToolDef {
    ToolDef {
        name: "propose_disconnect".into(),
        description:
            "Disconnect a single (ref_des, pin_name) from whatever net it currently rides.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "ref_des": { "type": "string" },
                "pin_name": { "type": "string" },
                "summary": { "type": "string" }
            },
            "required": ["ref_des", "pin_name", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_disconnect", ProposeSide::Schematic),
        },
    }
}

fn propose_set_field() -> ToolDef {
    ToolDef {
        name: "propose_set_field".into(),
        description: "Set a named field on an instance (e.g. value, footprint).".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "ref_des": { "type": "string" },
                "field": { "type": "string" },
                "value": { "type": "string" },
                "summary": { "type": "string" }
            },
            "required": ["ref_des", "field", "value", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_set_field", ProposeSide::Schematic),
        },
    }
}

fn propose_swap_part() -> ToolDef {
    ToolDef {
        name: "propose_swap_part".into(),
        description: "Swap the catalog reference on an instance. Cascades to footprint.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "ref_des": { "type": "string" },
                "new_part_id": { "type": "string", "description": "UUID of the new catalog part." },
                "summary": { "type": "string" }
            },
            "required": ["ref_des", "new_part_id", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_swap_part", ProposeSide::Schematic),
        },
    }
}

fn propose_rename_net() -> ToolDef {
    ToolDef {
        name: "propose_rename_net".into(),
        description: "Rename a net atomically; cascades across all pin references.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "from": { "type": "string" },
                "to": { "type": "string" },
                "summary": { "type": "string" }
            },
            "required": ["from", "to", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_rename_net", ProposeSide::Schematic),
        },
    }
}

fn propose_rename_instance() -> ToolDef {
    ToolDef {
        name: "propose_rename_instance".into(),
        description: "Rename a refdes. Cascades through SchematicEditor::rename_symbol \
                      so wire anchors stay correct."
            .into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "from_ref_des": { "type": "string" },
                "to_ref_des": { "type": "string" },
                "summary": { "type": "string" }
            },
            "required": ["from_ref_des", "to_ref_des", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_rename_instance", ProposeSide::Schematic),
        },
    }
}

// ──────── BOM propose_* ToolDefs ────────

fn propose_add_bom_line() -> ToolDef {
    ToolDef {
        name: "propose_add_bom_line".into(),
        description: "Add a new BOM line referencing a catalog part.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "part_id": { "type": "string", "description": "UUID of the catalog part." },
                "quantity": { "type": "number" },
                "notes": { "type": ["string", "null"] },
                "summary": { "type": "string" }
            },
            "required": ["part_id", "quantity", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_add_bom_line", ProposeSide::Bom),
        },
    }
}

fn propose_remove_bom_line() -> ToolDef {
    ToolDef {
        name: "propose_remove_bom_line".into(),
        description: "Remove a BOM line by its bom_line_id (NOT part_id).".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "bom_line_id": { "type": "string" },
                "summary": { "type": "string" }
            },
            "required": ["bom_line_id", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_remove_bom_line", ProposeSide::Bom),
        },
    }
}

fn propose_set_bom_quantity() -> ToolDef {
    ToolDef {
        name: "propose_set_bom_quantity".into(),
        description: "Set the quantity on a BOM line.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "bom_line_id": { "type": "string" },
                "quantity": { "type": "number" },
                "summary": { "type": "string" }
            },
            "required": ["bom_line_id", "quantity", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_set_bom_quantity", ProposeSide::Bom),
        },
    }
}

fn propose_set_bom_notes() -> ToolDef {
    ToolDef {
        name: "propose_set_bom_notes".into(),
        description: "Set the notes field on a BOM line (pass null to clear).".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "bom_line_id": { "type": "string" },
                "notes": { "type": ["string", "null"] },
                "summary": { "type": "string" }
            },
            "required": ["bom_line_id", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_set_bom_notes", ProposeSide::Bom),
        },
    }
}

fn propose_swap_bom_part() -> ToolDef {
    ToolDef {
        name: "propose_swap_bom_part".into(),
        description: "Swap the part_id on a BOM line. preserve_quantity defaults to true.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "bom_line_id": { "type": "string" },
                "new_part_id": { "type": "string" },
                "preserve_quantity": { "type": "boolean" },
                "summary": { "type": "string" }
            },
            "required": ["bom_line_id", "new_part_id", "summary"]
        }),
        kind: ToolKind::Function {
            handler: handler_for("propose_swap_bom_part", ProposeSide::Bom),
        },
    }
}

// ───────────────────────────────────────────────────────────────────────────
// Arg helpers
// ───────────────────────────────────────────────────────────────────────────

fn req_str(args: &Value, key: &str) -> AppResult<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(String::from)
        .ok_or_else(|| AppError::BadRequest(format!("missing string field: {key}")))
}

fn req_f64(args: &Value, key: &str) -> AppResult<f64> {
    args.get(key)
        .and_then(|v| v.as_f64())
        .ok_or_else(|| AppError::BadRequest(format!("missing number field: {key}")))
}

fn req_i64(args: &Value, key: &str) -> AppResult<i64> {
    args.get(key)
        .and_then(|v| v.as_i64())
        .ok_or_else(|| AppError::BadRequest(format!("missing integer field: {key}")))
}

fn req_uuid(args: &Value, key: &str) -> AppResult<uuid::Uuid> {
    let s = req_str(args, key)?;
    uuid::Uuid::parse_str(&s)
        .map_err(|e| AppError::BadRequest(format!("invalid uuid '{key}': {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::Arc;

    #[test]
    fn parse_planner_design_plan_transcribes_parts_and_nets() {
        let text = "Designing a module for you.\n\nPARTS:\nU1 | MCU_RaspberryPi:RP2040 | -\nR1 | Device:R | 5.1k\nU2 | - | - | MPN:GD25Q128 | MFR:GigaDevice | PKG:SOIC-8\n\nNETS:\nGND -> (U1.GND, R1.2, U2.GND)\nVBUS -> (U1.VBUS, R1.1)\nNC -> (U1.SWDIO)\n";
        let v = parse_planner_design_plan(text, "Designing a module").expect("parses");
        let parts = v["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0]["ref_des"], "U1");
        assert_eq!(parts[0]["symbol_id"], "MCU_RaspberryPi:RP2040");
        assert!(parts[0].get("value").is_none(), "value '-' omitted");
        assert_eq!(parts[1]["value"], "5.1k");
        // MPN tail → mpn + manufacturer + package; no symbol_id ('-')
        assert_eq!(parts[2]["mpn"], "GD25Q128");
        assert_eq!(parts[2]["manufacturer"], "GigaDevice");
        assert_eq!(parts[2]["package"], "SOIC-8");
        let nets = v["nets"].as_array().unwrap();
        // The 1-pin `NC` net is dropped (floating stub); GND + VBUS remain.
        assert_eq!(nets.len(), 2);
        assert_eq!(nets[0]["name"], "GND");
        assert_eq!(nets[0]["pins"][0][0], "U1");
        assert_eq!(nets[0]["pins"][0][1], "GND");
    }

    #[test]
    fn parse_planner_design_plan_none_without_block() {
        assert!(parse_planner_design_plan("just prose, no plan", "s").is_none());
    }
    use tokito_catalog::{
        Backend, CatalogError, LibInfo, McpResourceSpec, Pin as SymbolPin, PinElectrical, PinStyle,
        ResolvedSymbol, SymbolBody, SymbolFlags, SymbolRef,
    };

    /// Stub catalog for `expand_design_plan` tests — answers `get_symbol`
    /// from a hand-rolled map of `(lib, name) → pin-name-list`. Every
    /// other trait method is unimplemented; the only catalog method
    /// `expand_design_plan` reaches is `get_symbol`.
    struct StubCatalog {
        symbols: std::collections::HashMap<(String, String), Vec<String>>,
    }

    impl StubCatalog {
        fn with(entries: &[(&str, &str, &[&str])]) -> Self {
            let mut symbols = std::collections::HashMap::new();
            for (lib, name, pins) in entries {
                symbols.insert(
                    ((*lib).to_string(), (*name).to_string()),
                    pins.iter().map(|p| (*p).to_string()).collect(),
                );
            }
            Self { symbols }
        }
    }

    #[async_trait]
    impl CatalogGrounding for StubCatalog {
        async fn search_symbols(
            &self,
            _q: &str,
            _l: u32,
            _f: Option<&str>,
        ) -> Result<Vec<SymbolRef>, CatalogError> {
            Ok(Vec::new())
        }
        async fn get_symbol(
            &self,
            lib: &str,
            name: &str,
        ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
            let Some(pin_names) = self.symbols.get(&(lib.to_string(), name.to_string())) else {
                return Ok(None);
            };
            let pins: Vec<SymbolPin> = pin_names
                .iter()
                .enumerate()
                .map(|(i, n)| SymbolPin {
                    number: (i + 1).to_string(),
                    name: n.clone(),
                    electrical: PinElectrical::Passive,
                    style: PinStyle::Line,
                    x: 0,
                    y: 0,
                    rotation: 0,
                    length: 0,
                    unit: 0,
                    body_style: 1,
                })
                .collect();
            Ok(Some(Arc::new(ResolvedSymbol {
                lib: lib.into(),
                name: name.into(),
                ref_des: "U".into(),
                description: String::new(),
                keywords: String::new(),
                fp_filters: String::new(),
                datasheet: String::new(),
                footprint: String::new(),
                parent: None,
                body: SymbolBody {
                    pins,
                    graphics: Vec::new(),
                    units: Vec::new(),
                    props_layout: Vec::new(),
                    flags: SymbolFlags::default(),
                },
                tokito_sym: None,
            })))
        }
        async fn list_libraries(&self) -> Result<Vec<LibInfo>, CatalogError> {
            Ok(Vec::new())
        }
        async fn find_compatible(
            &self,
            _mpn: &str,
            _criteria: &Value,
        ) -> Result<Vec<SymbolRef>, CatalogError> {
            Ok(Vec::new())
        }
        fn backend_kind(&self) -> Backend {
            Backend::Empty
        }
        async fn resources_list(&self) -> Result<Vec<McpResourceSpec>, CatalogError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn schematic_editor_lists_expected_tools() {
        let a = schematic_editor();
        let names: Vec<&str> = a.tools.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"propose_move"));
        assert!(names.contains(&"propose_rotate"));
        assert!(names.contains(&"propose_rename_instance"));
        assert!(names.contains(&"commit_batch"));
        assert!(
            names.contains(&"submit_design_plan"),
            "submit_design_plan must be in the editor's tool inventory (option 2 wiring fix)",
        );
        assert!(a.handoffs.is_empty(), "editor is a leaf");
        assert!(
            a.output_schema.is_none(),
            "editor uses tools, not output_schema"
        );
    }

    /// docs/AI_ROADMAP.md V2 wiring fix (option 2). Afnan's 3-LED-on-9V
    /// circuit (BT1 → SW1 → R1/R2/R3 → LED1/LED2/LED3 → GND) is the
    /// reference case for "chat now produces wired schematics". The
    /// expander must yield exactly `parts.len()` AddInstance ops followed
    /// by `nets.len()` ConnectPins ops, with the connections matching
    /// the declared topology.
    #[tokio::test]
    async fn expand_design_plan_3led_9v_circuit_yields_wired_ops() {
        let plan = json!({
            "summary": "3-LED 9V indicator with current limiters",
            "parts": [
                { "ref_des": "BT1", "symbol_id": "Battery:Battery", "value": "9V" },
                { "ref_des": "SW1", "symbol_id": "Switch:SW_SPST", "value": "SW_SPST" },
                { "ref_des": "R1",  "symbol_id": "Device:R", "value": "330" },
                { "ref_des": "R2",  "symbol_id": "Device:R", "value": "330" },
                { "ref_des": "R3",  "symbol_id": "Device:R", "value": "330" },
                { "ref_des": "LED1", "symbol_id": "Device:LED" },
                { "ref_des": "LED2", "symbol_id": "Device:LED" },
                { "ref_des": "LED3", "symbol_id": "Device:LED" }
            ],
            "nets": [
                { "name": "VBAT",      "pins": [["BT1", "+"], ["SW1", "1"]] },
                { "name": "VSWITCHED", "pins": [["SW1", "2"], ["R1", "1"], ["R2", "1"], ["R3", "1"]] },
                { "name": "LED1A",     "pins": [["R1", "2"], ["LED1", "A"]] },
                { "name": "LED2A",     "pins": [["R2", "2"], ["LED2", "A"]] },
                { "name": "LED3A",     "pins": [["R3", "2"], ["LED3", "A"]] },
                { "name": "GND",       "pins": [["BT1", "-"], ["LED1", "K"], ["LED2", "K"], ["LED3", "K"]] }
            ]
        });
        let catalog = StubCatalog::with(&[
            ("Battery", "Battery", &["+", "-"]),
            ("Switch", "SW_SPST", &["1", "2"]),
            ("Device", "R", &["1", "2"]),
            ("Device", "LED", &["A", "K"]),
        ]);
        let (ops, summary) = expand_design_plan(&catalog, &plan).await.expect("expand");
        assert_eq!(summary, "3-LED 9V indicator with current limiters");
        let n_adds = ops
            .iter()
            .filter(|op| matches!(op, SchematicEditOp::AddInstance { .. }))
            .count();
        let n_connects = ops
            .iter()
            .filter(|op| matches!(op, SchematicEditOp::ConnectPins { .. }))
            .count();
        assert_eq!(n_adds, 8, "one AddInstance per declared part");
        assert_eq!(n_connects, 6, "one ConnectPins per declared net");

        // Adds come first so a Connect can never reference a refdes that
        // hasn't been buffered yet (validator would reject).
        let first_connect_idx = ops
            .iter()
            .position(|op| matches!(op, SchematicEditOp::ConnectPins { .. }))
            .expect("at least one connect");
        for op in &ops[..first_connect_idx] {
            assert!(
                matches!(op, SchematicEditOp::AddInstance { .. }),
                "AddInstance ops must precede ConnectPins ops",
            );
        }

        // GND net actually carries all four cathodes.
        let gnd_pins = ops
            .iter()
            .find_map(|op| match op {
                SchematicEditOp::ConnectPins { net_name, pins, .. } if net_name == "GND" => {
                    Some(pins)
                }
                _ => None,
            })
            .expect("GND net present");
        let gnd_refs: std::collections::HashSet<&str> =
            gnd_pins.iter().map(|(r, _)| r.as_str()).collect();
        assert!(gnd_refs.contains("BT1"));
        assert!(gnd_refs.contains("LED1"));
        assert!(gnd_refs.contains("LED2"));
        assert!(gnd_refs.contains("LED3"));
    }

    /// EXTEND plans may include an existing canvas pin as a net-name anchor.
    /// The pure expander does not have the projected document, so it passes
    /// these refs through; the Runner validator checks them after all new
    /// AddInstance ops are virtually applied.
    #[tokio::test]
    async fn expand_design_plan_allows_existing_refdes_anchor_in_net() {
        let plan = json!({
            "summary": "add LED on existing VBUS",
            "parts": [
                { "ref_des": "D1", "symbol_id": "Device:LED", "value": "red" }
            ],
            "nets": [
                { "name": "VBUS", "pins": [["D1", "A"], ["J1", "VBUS"]] }
            ]
        });
        let catalog = StubCatalog::with(&[("Device", "LED", &["A", "K"])]);
        let (ops, _) = expand_design_plan(&catalog, &plan)
            .await
            .expect("existing anchor passes through");
        let pins = ops
            .iter()
            .find_map(|op| match op {
                SchematicEditOp::ConnectPins { net_name, pins, .. } if net_name == "VBUS" => {
                    Some(pins)
                }
                _ => None,
            })
            .expect("VBUS connect emitted");
        assert!(pins
            .iter()
            .any(|(ref_des, pin)| ref_des == "J1" && pin == "VBUS"));
    }

    /// Planner output can occasionally express "tie these pins to that
    /// existing rail" as an alias net, e.g. `I2C_PULL -> (R1.2, R2.2,
    /// +3V3)`. The expander normalises that into direct membership on
    /// `+3V3` before validation so Apply doesn't collapse into an empty
    /// batch.
    #[tokio::test]
    async fn expand_design_plan_merges_bare_net_alias_into_target_net() {
        let plan = json!({
            "summary": "pullups",
            "parts": [
                { "ref_des": "U1", "symbol_id": "Device:C", "value": "100n" },
                { "ref_des": "R1", "symbol_id": "Device:R", "value": "10k" },
                { "ref_des": "R2", "symbol_id": "Device:R", "value": "10k" }
            ],
            "nets": [
                { "name": "+3V3", "pins": [["U1", "1"]] },
                { "name": "I2C_PULL", "pins": [["R1", "2"], ["R2", "2"], ["+3V3", ""]] }
            ]
        });
        let catalog =
            StubCatalog::with(&[("Device", "C", &["1", "2"]), ("Device", "R", &["1", "2"])]);
        let (ops, _) = expand_design_plan(&catalog, &plan)
            .await
            .expect("alias net normalizes");

        let mut seen_i2c_pull = false;
        let mut rail_pins = None;
        for op in &ops {
            if let SchematicEditOp::ConnectPins { net_name, pins, .. } = op {
                if net_name == "+3V3" {
                    rail_pins = Some(pins);
                }
                if net_name == "I2C_PULL" {
                    seen_i2c_pull = true;
                }
            }
        }
        let rail_pins = rail_pins.expect("+3V3 net present");
        assert!(!seen_i2c_pull, "alias net should be deleted after merge");
        assert!(rail_pins.contains(&("U1".into(), "1".into())));
        assert!(rail_pins.contains(&("R1".into(), "2".into())));
        assert!(rail_pins.contains(&("R2".into(), "2".into())));
    }

    #[tokio::test]
    async fn expand_design_plan_rejects_pin_in_multiple_nets() {
        let plan = json!({
            "summary": "duplicate pin",
            "parts": [
                { "ref_des": "R1", "symbol_id": "Device:R", "value": "1k" },
                { "ref_des": "D1", "symbol_id": "Device:LED", "value": "red" }
            ],
            "nets": [
                { "name": "GND", "pins": [["R1", "2"], ["D1", "K"]] },
                { "name": "LED_A", "pins": [["R1", "2"], ["D1", "A"]] }
            ]
        });
        let catalog =
            StubCatalog::with(&[("Device", "R", &["1", "2"]), ("Device", "LED", &["A", "K"])]);
        let err = expand_design_plan(&catalog, &plan)
            .await
            .expect_err("duplicate pin");
        let msg = err.to_string();
        assert!(msg.contains("R1.2"), "{msg}");
        assert!(msg.contains("exactly one net"), "{msg}");
    }

    /// Duplicate ref_des in the parts list is rejected — would otherwise
    /// trip the runner's `require_unique_ref_des` after partial buffering.
    #[tokio::test]
    async fn expand_design_plan_rejects_duplicate_refdes() {
        let plan = json!({
            "summary": "dup",
            "parts": [
                { "ref_des": "R1", "symbol_id": "Device:R" },
                { "ref_des": "R1", "symbol_id": "Device:R" }
            ],
            "nets": []
        });
        let catalog = StubCatalog::with(&[("Device", "R", &["1", "2"])]);
        let err = expand_design_plan(&catalog, &plan).await.expect_err("dup");
        assert!(err.to_string().contains("R1"));
    }

    /// Parts without explicit positions land on the 200-unit grid; 200 is
    /// a multiple of 40 so positions stay valid under the canvas-grid
    /// invariant that `schematic_validate::validate_op` enforces.
    #[tokio::test]
    async fn expand_design_plan_grid_positions_land_on_40_unit_grid() {
        let plan = json!({
            "summary": "grid test",
            "parts": (0..7)
                .map(|i| json!({ "ref_des": format!("R{i}"), "symbol_id": "Device:R" }))
                .collect::<Vec<_>>(),
            "nets": []
        });
        let catalog = StubCatalog::with(&[("Device", "R", &["1", "2"])]);
        let (ops, _) = expand_design_plan(&catalog, &plan).await.expect("expand");
        for op in &ops {
            if let SchematicEditOp::AddInstance { position, .. } = op {
                assert!(
                    (position.x % 40.0).abs() < f64::EPSILON,
                    "x={} not on 40-unit grid",
                    position.x
                );
                assert!(
                    (position.y % 40.0).abs() < f64::EPSILON,
                    "y={} not on 40-unit grid",
                    position.y
                );
            }
        }
    }

    /// docs/AI_ROADMAP.md V2 wiring fix follow-up: a `symbol_id` the
    /// catalog doesn't recognise is the failure mode we observed in the
    /// first USB-C PD breakout run — the editor placed phantom 2-pin
    /// symbols on the canvas because the planner guessed
    /// `Connector:USB_C_Receptacle` instead of resolving via
    /// search_symbols. The expander must reject this upfront with a
    /// fixable tool error.
    #[tokio::test]
    async fn expand_design_plan_rejects_unknown_symbol_id() {
        let plan = json!({
            "summary": "ghost symbol",
            "parts": [
                { "ref_des": "U1", "symbol_id": "MadeUp:DoesNotExist" }
            ],
            "nets": []
        });
        let catalog = StubCatalog::with(&[("Device", "R", &["1", "2"])]);
        let err = expand_design_plan(&catalog, &plan)
            .await
            .expect_err("unknown symbol_id");
        let msg = err.to_string();
        assert!(msg.contains("MadeUp:DoesNotExist"), "{msg}");
        assert!(
            msg.contains("not found in the catalog"),
            "error should call out the missing symbol: {msg}"
        );
    }

    /// Same follow-up: connecting to a pin that doesn't exist on the
    /// resolved symbol used to succeed silently (validator only checked
    /// refdes, not pin name), drawing wires to phantom terminals. With
    /// pin validation, the expander now refuses with a fixable error
    /// that lists the actual pin set so the editor can self-correct.
    #[tokio::test]
    async fn expand_design_plan_rejects_pin_not_on_resolved_symbol() {
        // Stub a Device:R that only carries pins "1" and "2" — typical
        // of a real KiCad resistor. The plan asks to connect to "VBUS"
        // which doesn't exist on it.
        let plan = json!({
            "summary": "phantom pin",
            "parts": [
                { "ref_des": "R1", "symbol_id": "Device:R", "value": "10k" },
                { "ref_des": "R2", "symbol_id": "Device:R", "value": "10k" }
            ],
            "nets": [
                { "name": "VBUS", "pins": [["R1", "VBUS"], ["R2", "1"]] }
            ]
        });
        let catalog = StubCatalog::with(&[("Device", "R", &["1", "2"])]);
        let err = expand_design_plan(&catalog, &plan)
            .await
            .expect_err("phantom pin");
        let msg = err.to_string();
        assert!(msg.contains("VBUS"), "{msg}");
        assert!(msg.contains("R1"), "{msg}");
        // The error advertises the real pin set so the editor can correct.
        assert!(msg.contains("1") && msg.contains("2"), "{msg}");
    }

    /// Pin validation is skipped when the part has no symbol_id — the
    /// editor's `propose_add_instance` allows symbol-less placement (the
    /// canvas falls back to a generic glyph) and submit_design_plan
    /// should be no stricter than that for the no-symbol case.
    #[tokio::test]
    async fn expand_design_plan_skips_pin_check_when_symbol_id_absent() {
        let plan = json!({
            "summary": "no symbol",
            "parts": [
                { "ref_des": "X1" },
                { "ref_des": "X2" }
            ],
            "nets": [
                { "name": "ANYTHING", "pins": [["X1", "MADE_UP"], ["X2", "ALSO_FAKE"]] }
            ]
        });
        let catalog = StubCatalog::with(&[]);
        let (ops, _) = expand_design_plan(&catalog, &plan)
            .await
            .expect("no symbol means no pin check");
        assert_eq!(ops.len(), 3);
    }

    #[test]
    fn bom_editor_lists_expected_tools() {
        let a = bom_editor();
        let names: Vec<&str> = a.tools.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"propose_add_bom_line"));
        assert!(names.contains(&"propose_swap_bom_part"));
        assert!(names.contains(&"commit_batch"));
    }

    #[test]
    fn schematic_op_from_call_parses_rotate() {
        let op = schematic_op_from_call(
            "propose_rotate",
            &json!({ "ref_des": "U3", "degrees": 90, "summary": "rotate" }),
        )
        .expect("parsed");
        assert!(matches!(
            op,
            SchematicEditOp::RotateInstance { degrees: 90, .. }
        ));
    }

    #[test]
    fn schematic_op_from_call_parses_add_instance_symbol_context() {
        let part_id = uuid::Uuid::new_v4();
        let op = schematic_op_from_call(
            "propose_add_instance",
            &json!({
                "ref_des": "R4",
                "part_id": part_id.to_string(),
                "symbol_id": "Device:R",
                "value": "10k",
                "position": { "x": 120.0, "y": 80.0 },
                "rotation": 90.0,
                "summary": "place searched resistor"
            }),
        )
        .expect("parsed");

        match op {
            SchematicEditOp::AddInstance {
                ref_des,
                part_id: parsed_part_id,
                symbol_id,
                value,
                position,
                rotation,
                ..
            } => {
                assert_eq!(ref_des, "R4");
                assert_eq!(parsed_part_id, Some(part_id));
                assert_eq!(symbol_id.as_deref(), Some("Device:R"));
                assert_eq!(value.as_deref(), Some("10k"));
                assert_eq!(position.x, 120.0);
                assert_eq!(position.y, 80.0);
                assert_eq!(rotation, 90.0);
            }
            other => panic!("unexpected op: {other:?}"),
        }
    }

    #[test]
    fn bom_op_from_call_parses_add() {
        let pid = uuid::Uuid::new_v4();
        let op = bom_op_from_call(
            "propose_add_bom_line",
            &json!({ "part_id": pid.to_string(), "quantity": 2.0, "summary": "add" }),
        )
        .expect("parsed");
        match op {
            BomEditOp::AddBomLine {
                part_id,
                quantity,
                notes,
                ..
            } => {
                assert_eq!(part_id, pid);
                assert_eq!(quantity, 2.0);
                assert!(notes.is_none());
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
}
