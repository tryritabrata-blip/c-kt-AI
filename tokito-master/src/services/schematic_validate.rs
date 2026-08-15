//! Topology validation (hard errors) + light ERC (warnings) for `ReplaceSchematic`.
//!
//! ## `validate_op` — projected-doc ACI semantics
//!
//! [`validate_op`] is the tool-boundary validator: each `propose_*_schematic`
//! call runs through here against the *projected* document (the base
//! snapshot with every already-buffered op virtually applied — see the
//! Runner's `RunLoopState`). Failures bounce back to the editor as a
//! fixable tool error so the model can self-correct; they never surface as
//! a 500. See `docs/CHAT_SCHEMATIC_CONTROL.md` §Proposals,
//! `docs/RUNNER.md` §The agent loop step 4, and `memory/architecture.md`
//! for the KiCad invariants enforced here (40-unit grid, 8-state rotation,
//! refdes uniqueness).

use crate::error::{AppError, AppResult};
use crate::models::{
    DocumentNetLabel, DocumentPoint, DocumentPowerSymbol, DocumentSymbol, DocumentWireSegment,
    ElectricalPinType, ErcSeverity, ErcViolation, MirrorMode, NetLabelKind, Position,
    ReplaceSchematic, SchematicDocument, SchematicEditBatch, SchematicEditOp,
    SchematicValidationReport,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// World-unit grid (matches `SchematicSheet::default_root().grid` and the
/// `GRID` constant in `models::schematic_document`). All instance positions
/// and post-move positions must land on a multiple of this value.
pub const SCHEMATIC_GRID: f64 = 40.0;

/// Round a world-units value to the nearest [`SCHEMATIC_GRID`] multiple,
/// breaking ties away from zero. Returns `None` if `v` is not finite —
/// callers should bounce `NaN`/`±Inf` back as fixable validation errors.
///
/// Used by `validate_op` for `MoveInstance` post-move grid checks and by
/// `apply_op_to_projected` so virtually-applied positions stay on-grid for
/// subsequent ops in the same buffer.
pub fn round_to_grid(v: f64) -> Option<f64> {
    if !v.is_finite() {
        return None;
    }
    Some((v / SCHEMATIC_GRID).round() * SCHEMATIC_GRID)
}

/// True iff `v` lies on the world-units grid (within a tight float
/// tolerance). Off-grid positions are rejected by [`validate_op`] for
/// `AddInstance` and `MoveInstance`.
fn is_on_grid(v: f64) -> bool {
    if !v.is_finite() {
        return false;
    }
    let rounded = (v / SCHEMATIC_GRID).round() * SCHEMATIC_GRID;
    (v - rounded).abs() < 1e-6
}

/// True iff `degrees` is one of the four KiCad-supported orthogonal
/// orientations. The variant constrains the type (`i32`), so the runtime
/// check is the value-set enforcer.
fn is_valid_rotation_deg(degrees: i32) -> bool {
    matches!(degrees, 0 | 90 | 180 | 270)
}

/// True iff `ref_des` matches `^[A-Z]+[0-9]+$` — letters followed by digits
/// with no separators (`U3`, `R12`, `LDO1`). Refdes uniqueness is checked
/// against the projected doc separately.
fn is_valid_refdes(ref_des: &str) -> bool {
    let bytes = ref_des.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_uppercase() {
        i += 1;
    }
    if i == 0 || i == bytes.len() {
        return false;
    }
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            return false;
        }
        i += 1;
    }
    true
}

/// Set of every net name visible in `doc`, drawn from wire-segment
/// `net_name`s, every `net_label.name`, and every `power_symbol.name`.
fn net_names_in_doc(doc: &SchematicDocument) -> BTreeSet<String> {
    let mut nets: BTreeSet<String> = BTreeSet::new();
    for seg in &doc.wire_segments {
        if let Some(name) = seg.net_name.as_ref().map(|s| s.trim()) {
            if !name.is_empty() {
                nets.insert(name.to_string());
            }
        }
    }
    for lbl in &doc.net_labels {
        let n = lbl.name.trim();
        if !n.is_empty() {
            nets.insert(n.to_string());
        }
    }
    for pwr in &doc.power_symbols {
        let n = pwr.name.trim();
        if !n.is_empty() {
            nets.insert(n.to_string());
        }
    }
    nets
}

/// Find the symbol with this refdes (case-sensitive — refdes uniqueness in
/// `validate_op` is also case-sensitive). Returns `None` if absent.
fn find_symbol<'a>(doc: &'a SchematicDocument, ref_des: &str) -> Option<&'a DocumentSymbol> {
    doc.symbols.iter().find(|s| s.ref_des == ref_des)
}

fn find_symbol_mut<'a>(
    doc: &'a mut SchematicDocument,
    ref_des: &str,
) -> Option<&'a mut DocumentSymbol> {
    doc.symbols.iter_mut().find(|s| s.ref_des == ref_des)
}

/// True iff `(ref_des, pin_name)` currently sits on a wire segment carrying
/// any non-empty `net_name`. Used by `DisconnectPin` validation — we cannot
/// disconnect a pin that's already floating.
fn pin_is_connected(doc: &SchematicDocument, ref_des: &str, pin_name: &str) -> bool {
    let Some(sym) = find_symbol(doc, ref_des) else {
        return false;
    };
    let Some(pin) = sym.pins.iter().find(|p| p.name == pin_name) else {
        return false;
    };
    let pos = sym.absolute_pin_position(pin);
    doc.wire_segments.iter().any(|seg| {
        seg.net_name
            .as_ref()
            .map(|n| !n.trim().is_empty())
            .unwrap_or(false)
            && (point_eq(seg.start, pos) || point_eq(seg.end, pos))
    }) || doc
        .net_labels
        .iter()
        .any(|label| !label.name.trim().is_empty() && point_eq(label.position, pos))
        || doc
            .power_symbols
            .iter()
            .any(|power| !power.name.trim().is_empty() && point_eq(power.position, pos))
}

fn point_eq(a: DocumentPoint, b: DocumentPoint) -> bool {
    (a.x - b.x).abs() < 1e-6 && (a.y - b.y).abs() < 1e-6
}

/// Validate a single [`SchematicEditOp`] against a *projected* schematic
/// document (the base snapshot with every already-buffered op virtually
/// applied). Cross-op conflicts (two `propose_add_instance{"U3"}` in a row)
/// are caught at the second call here, not at apply time.
///
/// Returns `AppError::BadRequest` with a model-readable message for
/// fixable errors so the editor agent can self-correct. See
/// `docs/CHAT_SCHEMATIC_CONTROL.md` §Proposals and the per-variant rules
/// listed  of `docs/AI_HARNESS.md` §Implementation plan.
pub fn validate_op(op: &SchematicEditOp, projected: &SchematicDocument) -> AppResult<()> {
    match op {
        SchematicEditOp::AddInstance {
            ref_des,
            part_id: _,
            symbol_id: _,
            value: _,
            position,
            rotation,
            ..
        } => validate_add_instance(ref_des, position, *rotation, projected),
        SchematicEditOp::RemoveInstance { ref_des, .. } => {
            require_instance_exists(ref_des, projected)
        }
        SchematicEditOp::MoveInstance {
            ref_des, dx, dy, ..
        } => validate_move_instance(ref_des, *dx, *dy, projected),
        SchematicEditOp::RotateInstance {
            ref_des, degrees, ..
        } => validate_rotate_instance(ref_des, *degrees, projected),
        SchematicEditOp::ConnectPins { net_name, pins, .. } => {
            validate_connect_pins(net_name, pins, projected)
        }
        SchematicEditOp::DisconnectPin {
            ref_des, pin_name, ..
        } => validate_disconnect_pin(ref_des, pin_name, projected),
        SchematicEditOp::SetInstanceField { ref_des, field, .. } => {
            validate_set_instance_field(ref_des, field, projected)
        }
        SchematicEditOp::RenameNet { from, to, .. } => validate_rename_net(from, to, projected),
        SchematicEditOp::RenameInstance {
            from_ref_des,
            to_ref_des,
            ..
        } => validate_rename_instance(from_ref_des, to_ref_des, projected),
        SchematicEditOp::SwapPart { ref_des, .. } => {
            // `new_part_id`'s UUID-ness is enforced by `Uuid` deserialisation
            // upstream; catalog membership is slice-7 MCP work.
            require_instance_exists(ref_des, projected)
        }
    }
}

/// Re-run [`validate_op`] for every op in `batch`, building a fresh
/// projected document by virtually applying ops in order on top of `doc`.
/// Catches cross-op conflicts the editor never sent through the buffer
/// (e.g. two `AddInstance` with the same `ref_des` in the same batch).
///
/// Each op-failure carries its index for the editor's `failure_note`.
pub fn validate_batch_against(
    batch: &SchematicEditBatch,
    doc: &SchematicDocument,
) -> AppResult<()> {
    let mut projected = doc.clone();
    for (idx, op) in batch.ops.iter().enumerate() {
        if let Err(e) = validate_op(op, &projected) {
            return Err(AppError::BadRequest(format!("op[{idx}]: {e}")));
        }
        apply_op_to_projected(&mut projected, op);
    }
    Ok(())
}

// ────────────────── per-variant validators ──────────────────

fn validate_add_instance(
    ref_des: &str,
    position: &Position,
    rotation: f64,
    projected: &SchematicDocument,
) -> AppResult<()> {
    if !is_valid_refdes(ref_des) {
        return Err(AppError::BadRequest(format!(
            "ref_des '{ref_des}' must match ^[A-Z]+[0-9]+$"
        )));
    }
    if find_symbol(projected, ref_des).is_some() {
        return Err(AppError::BadRequest(format!(
            "ref_des '{ref_des}' already exists in this batch"
        )));
    }
    if !is_on_grid(position.x) || !is_on_grid(position.y) {
        return Err(AppError::BadRequest(format!(
            "position ({}, {}) must land on the {SCHEMATIC_GRID}-unit grid",
            position.x, position.y
        )));
    }
    let rot_int = rotation as i32;
    if (rotation - rot_int as f64).abs() > 1e-6 || !is_valid_rotation_deg(rot_int) {
        return Err(AppError::BadRequest(format!(
            "rotation {rotation} must be one of {{0, 90, 180, 270}}"
        )));
    }
    Ok(())
}

fn require_instance_exists(ref_des: &str, projected: &SchematicDocument) -> AppResult<()> {
    if find_symbol(projected, ref_des).is_none() {
        return Err(AppError::BadRequest(format!(
            "instance '{ref_des}' not found"
        )));
    }
    Ok(())
}

fn validate_move_instance(
    ref_des: &str,
    dx: f64,
    dy: f64,
    projected: &SchematicDocument,
) -> AppResult<()> {
    let sym = find_symbol(projected, ref_des)
        .ok_or_else(|| AppError::BadRequest(format!("instance '{ref_des}' not found")))?;
    if !dx.is_finite() || !dy.is_finite() {
        return Err(AppError::BadRequest(
            "move delta must be finite (no NaN/Inf)".into(),
        ));
    }
    // Round each axis independently. Snapshots store positions
    // pre-rounding; only the *post-move* position must land on grid.
    let new_x = sym.position.x + dx;
    let new_y = sym.position.y + dy;
    let Some(rx) = round_to_grid(new_x) else {
        return Err(AppError::BadRequest(
            "post-move position must be finite".into(),
        ));
    };
    let Some(ry) = round_to_grid(new_y) else {
        return Err(AppError::BadRequest(
            "post-move position must be finite".into(),
        ));
    };
    if (new_x - rx).abs() > 1e-6 || (new_y - ry).abs() > 1e-6 {
        return Err(AppError::BadRequest(format!(
            "post-move position ({new_x}, {new_y}) must land on the {SCHEMATIC_GRID}-unit grid"
        )));
    }
    Ok(())
}

fn validate_rotate_instance(
    ref_des: &str,
    degrees: i32,
    projected: &SchematicDocument,
) -> AppResult<()> {
    require_instance_exists(ref_des, projected)?;
    if !is_valid_rotation_deg(degrees) {
        return Err(AppError::BadRequest(format!(
            "degrees {degrees} must be one of {{0, 90, 180, 270}}"
        )));
    }
    Ok(())
}

fn validate_connect_pins(
    net_name: &str,
    pins: &[(String, String)],
    projected: &SchematicDocument,
) -> AppResult<()> {
    if net_name.trim().is_empty() {
        return Err(AppError::BadRequest("net_name must be non-empty".into()));
    }
    if pins.is_empty() {
        return Err(AppError::BadRequest(
            "ConnectPins requires at least one (ref_des, pin_name) pair".into(),
        ));
    }
    for (ref_des, pin_name) in pins {
        if find_symbol(projected, ref_des).is_none() {
            return Err(AppError::BadRequest(format!(
                "pin reference ({ref_des}, {pin_name}): instance '{ref_des}' not found"
            )));
        }
        // NOTE: validating that the pin name actually exists on the
        // symbol's pinout is slice-7 work (requires catalog resolution).
        let _ = pin_name;
    }
    Ok(())
}

fn validate_disconnect_pin(
    ref_des: &str,
    pin_name: &str,
    projected: &SchematicDocument,
) -> AppResult<()> {
    require_instance_exists(ref_des, projected)?;
    if !pin_is_connected(projected, ref_des, pin_name) {
        return Err(AppError::BadRequest(format!(
            "pin '{pin_name}' on '{ref_des}' is not currently connected to a net"
        )));
    }
    Ok(())
}

fn validate_set_instance_field(
    ref_des: &str,
    field: &str,
    projected: &SchematicDocument,
) -> AppResult<()> {
    require_instance_exists(ref_des, projected)?;
    if field.trim().is_empty() {
        return Err(AppError::BadRequest("field name must be non-empty".into()));
    }
    Ok(())
}

fn validate_rename_net(from: &str, to: &str, projected: &SchematicDocument) -> AppResult<()> {
    let from = from.trim();
    let to = to.trim();
    if from.is_empty() || to.is_empty() {
        return Err(AppError::BadRequest(
            "RenameNet requires non-empty from + to".into(),
        ));
    }
    let nets = net_names_in_doc(projected);
    if !nets.contains(from) {
        return Err(AppError::BadRequest(format!(
            "net '{from}' not found in projected doc"
        )));
    }
    if nets.contains(to) {
        return Err(AppError::BadRequest(format!(
            "net '{to}' already exists — RenameNet does not merge"
        )));
    }
    Ok(())
}

fn validate_rename_instance(
    from_ref_des: &str,
    to_ref_des: &str,
    projected: &SchematicDocument,
) -> AppResult<()> {
    require_instance_exists(from_ref_des, projected)?;
    if !is_valid_refdes(to_ref_des) {
        return Err(AppError::BadRequest(format!(
            "to_ref_des '{to_ref_des}' must match ^[A-Z]+[0-9]+$"
        )));
    }
    if find_symbol(projected, to_ref_des).is_some() {
        return Err(AppError::BadRequest(format!(
            "ref_des '{to_ref_des}' already exists in projected doc"
        )));
    }
    Ok(())
}

// ────────────────── virtual apply ──────────────────

/// Virtually apply `op` to `doc` so the next `validate_op` against the
/// same projected state sees the change. Best-effort: mirrors the apply
/// path closely enough to catch cross-op conflicts (refdes uniqueness,
/// net-name uniqueness on rename, pin connectivity for disconnect).
///
/// **Not** a substitute for the real apply path — geometry is
/// approximated (added instances land at the requested position with a
/// minimal pin stub), and ERC / topology are not re-run here. The
/// authoritative apply still happens at `SchematicEditor::apply_*`.
pub fn apply_op_to_projected(doc: &mut SchematicDocument, op: &SchematicEditOp) {
    match op {
        SchematicEditOp::AddInstance {
            ref_des,
            part_id,
            symbol_id,
            value,
            position,
            rotation,
            ..
        } => {
            doc.symbols.push(DocumentSymbol {
                id: Uuid::new_v4(),
                sheet_id: doc
                    .sheets
                    .first()
                    .map(|s| s.id.clone())
                    .unwrap_or_else(|| "root".into()),
                part_id: *part_id,
                symbol_id: symbol_id.clone(),
                ref_des: ref_des.clone(),
                value: value.clone(),
                position: DocumentPoint {
                    x: position.x,
                    y: position.y,
                },
                rotation: *rotation,
                mirror: MirrorMode::None,
                fields: Default::default(),
                footprint_ref: None,
                pins: Vec::new(),
            });
        }
        SchematicEditOp::RemoveInstance { ref_des, .. } => {
            doc.symbols.retain(|s| &s.ref_des != ref_des);
        }
        SchematicEditOp::MoveInstance {
            ref_des, dx, dy, ..
        } => {
            if let Some(sym) = find_symbol_mut(doc, ref_des) {
                let new_x = sym.position.x + dx;
                let new_y = sym.position.y + dy;
                sym.position = DocumentPoint {
                    x: round_to_grid(new_x).unwrap_or(new_x),
                    y: round_to_grid(new_y).unwrap_or(new_y),
                };
            }
        }
        SchematicEditOp::RotateInstance {
            ref_des, degrees, ..
        } => {
            if let Some(sym) = find_symbol_mut(doc, ref_des) {
                sym.rotation = ((sym.rotation as i32 + degrees).rem_euclid(360)) as f64;
            }
        }
        SchematicEditOp::ConnectPins { net_name, pins, .. } => {
            // Drop a single-segment wire stub per pin so the projected doc
            // reports the net as present. Geometry is approximate — the
            // real apply path resolves anchors / segments properly.
            for (ref_des, _pin_name) in pins {
                if let Some(sym) = find_symbol(doc, ref_des) {
                    let p = sym.position;
                    doc.wire_segments.push(DocumentWireSegment {
                        start_hier: None,
                        end_hier: None,
                        id: Uuid::new_v4(),
                        sheet_id: sym.sheet_id.clone(),
                        start: p,
                        end: p,
                        net_name: Some(net_name.clone()),
                        net_id: None,
                        start_pin: None,
                        end_pin: None,
                    });
                }
            }
        }
        SchematicEditOp::DisconnectPin {
            ref_des, pin_name, ..
        } => {
            if let Some(sym) = find_symbol(doc, ref_des) {
                if let Some(pin) = sym.pins.iter().find(|p| p.name == *pin_name) {
                    let pos = sym.absolute_pin_position(pin);
                    doc.wire_segments
                        .retain(|seg| !(point_eq(seg.start, pos) || point_eq(seg.end, pos)));
                }
            }
        }
        SchematicEditOp::SetInstanceField {
            ref_des,
            field,
            value,
            ..
        } => {
            if let Some(sym) = find_symbol_mut(doc, ref_des) {
                sym.fields.insert(field.clone(), value.clone());
            }
        }
        SchematicEditOp::RenameNet { from, to, .. } => {
            for seg in &mut doc.wire_segments {
                if seg.net_name.as_deref() == Some(from.as_str()) {
                    seg.net_name = Some(to.clone());
                }
            }
            rename_in_labels(&mut doc.net_labels, from, to);
            rename_in_power(&mut doc.power_symbols, from, to);
        }
        SchematicEditOp::RenameInstance {
            from_ref_des,
            to_ref_des,
            ..
        } => {
            if let Some(sym) = find_symbol_mut(doc, from_ref_des) {
                sym.ref_des = to_ref_des.clone();
            }
        }
        SchematicEditOp::SwapPart {
            ref_des,
            new_part_id,
            ..
        } => {
            if let Some(sym) = find_symbol_mut(doc, ref_des) {
                sym.part_id = Some(*new_part_id);
            }
        }
    }
}

fn rename_in_labels(labels: &mut [DocumentNetLabel], from: &str, to: &str) {
    for lbl in labels.iter_mut() {
        if lbl.name == from {
            lbl.name = to.to_string();
        }
    }
}

fn rename_in_power(power: &mut [DocumentPowerSymbol], from: &str, to: &str) {
    for p in power.iter_mut() {
        if p.name == from {
            p.name = to.to_string();
        }
    }
}

/// Structural checks before persist or copilot accept.
pub fn validate_topology(s: &ReplaceSchematic) -> AppResult<()> {
    let mut refs = HashSet::new();
    for inst in &s.instances {
        let r = inst.ref_des.trim();
        if r.is_empty() {
            return Err(AppError::BadRequest("empty ref_des".into()));
        }
        if !refs.insert(r.to_string()) {
            return Err(AppError::BadRequest(format!("duplicate ref_des {r}")));
        }
    }
    let mut nets = HashSet::new();
    for n in &s.nets {
        let name = n.name.trim();
        if name.is_empty() {
            return Err(AppError::BadRequest("empty net name".into()));
        }
        if !nets.insert(name.to_string()) {
            return Err(AppError::BadRequest(format!("duplicate net {name}")));
        }
    }

    let mut pin_keys = HashSet::new();
    for p in &s.pins {
        let iref = p.instance_ref.trim();
        let nname = p.net_name.trim();
        if !refs.contains(iref) {
            return Err(AppError::BadRequest(format!(
                "pin references unknown instance {}",
                p.instance_ref
            )));
        }
        if !nets.contains(nname) {
            return Err(AppError::BadRequest(format!(
                "pin references unknown net {}",
                p.net_name
            )));
        }
        if p.pin_name.trim().is_empty() {
            return Err(AppError::BadRequest("empty pin_name".into()));
        }
        let pk = (iref.to_string(), p.pin_name.trim().to_string());
        if !pin_keys.insert(pk) {
            return Err(AppError::BadRequest(format!(
                "duplicate pin_name '{}' on instance {}",
                p.pin_name.trim(),
                p.instance_ref
            )));
        }
    }

    Ok(())
}

fn net_is_gnd_like(name: &str) -> bool {
    let x = name.trim().to_ascii_lowercase();
    x.contains("gnd") || x == "vss" || x == "vee" || x == "ground"
}

fn net_key(name: &str) -> String {
    name.trim().to_ascii_uppercase()
}

fn is_placeholder_net(name: &str) -> bool {
    let net = name.trim();
    net == "NET" || (net.starts_with("N$") && net[2..].chars().all(|c| c.is_ascii_digit()))
}

fn collect_pin_types_from_doc(
    doc: &SchematicDocument,
) -> HashMap<(String, String), ElectricalPinType> {
    let mut pin_types = HashMap::new();
    for sym in &doc.symbols {
        for pin in &sym.pins {
            pin_types.insert((sym.ref_des.clone(), pin.name.clone()), pin.electrical_type);
        }
    }
    pin_types
}

fn named_endpoint_nets_from_doc(doc: &SchematicDocument) -> HashSet<String> {
    let mut nets = HashSet::new();
    for label in &doc.net_labels {
        let name = label.name.trim();
        if !name.is_empty() {
            nets.insert(net_key(name));
        }
    }
    for power in &doc.power_symbols {
        let name = power.name.trim();
        if !name.is_empty() {
            nets.insert(net_key(name));
        }
    }
    nets
}

/// Heuristic ERC; advisory only.
pub fn erc_light(s: &ReplaceSchematic) -> Vec<ErcViolation> {
    erc_light_with_pin_types(s, &HashMap::new())
}

/// ERC pass that knows each pin's electrical type so it can skip benign
/// single-pin nets — `no_connect`, `unspecified`, and `free` pins on
/// auto-named placeholder nets ("NET", "N$1"…) are *deliberately
/// unconnected* (the planner only wires the pins the circuit needs and
/// leaves the rest floating). Without the type info every unwired pin
/// looks like a forgotten wire, so a USB-C receptacle with 20 unused
/// pins lights up 20 false warnings.
///
/// Pass an empty map to keep the legacy behaviour (everything fires).
pub fn erc_light_with_pin_types(
    s: &ReplaceSchematic,
    pin_types: &HashMap<(String, String), ElectricalPinType>,
) -> Vec<ErcViolation> {
    erc_light_with_context(s, pin_types, &HashSet::new())
}

/// ERC pass with document-level named endpoints. A single pin tied to a
/// net label or power symbol is a valid KiCad-style off-page / power-net
/// endpoint, not a floating wire stub.
pub fn erc_light_with_context(
    s: &ReplaceSchematic,
    pin_types: &HashMap<(String, String), ElectricalPinType>,
    named_endpoint_nets: &HashSet<String>,
) -> Vec<ErcViolation> {
    let mut out = Vec::new();

    let mut pins_per_net: HashMap<String, usize> = HashMap::new();
    let mut pins_per_inst: HashMap<String, usize> = HashMap::new();
    // Track which (refdes, pin) belongs to each net so we can look up
    // the lone-pin's electrical type when SINGLE_PIN_NET would fire.
    let mut net_owner: HashMap<String, (String, String)> = HashMap::new();
    for inst in &s.instances {
        pins_per_inst
            .entry(inst.ref_des.trim().to_string())
            .or_insert(0);
    }
    for p in &s.pins {
        let nn = p.net_name.trim().to_string();
        *pins_per_net.entry(nn.clone()).or_insert(0) += 1;
        net_owner.entry(nn).or_insert_with(|| {
            (
                p.instance_ref.trim().to_string(),
                p.pin_name.trim().to_string(),
            )
        });
        let ir = p.instance_ref.trim().to_string();
        *pins_per_inst.entry(ir).or_insert(0) += 1;
    }

    for (net, n) in &pins_per_net {
        if *n != 1 {
            continue;
        }
        // Skip benign single-pin nets — pins typed no_connect / unspecified
        // / passive on an auto-named placeholder net (`NET`, `N$<digits>`)
        // are deliberately-unconnected pins on the symbol, not floating
        // stubs the user forgot.
        if named_endpoint_nets.contains(&net_key(net)) {
            continue;
        }
        if is_placeholder_net(net) {
            if let Some((rd, pn)) = net_owner.get(net) {
                let pt = pin_types
                    .get(&(rd.clone(), pn.clone()))
                    .copied()
                    .unwrap_or_default();
                if matches!(
                    pt,
                    ElectricalPinType::NoConnect
                        | ElectricalPinType::Unspecified
                        | ElectricalPinType::Passive
                ) {
                    continue;
                }
            } else {
                // No owner — can't classify. Still skip placeholder-named
                // singletons (they're never user-meaningful nets).
                continue;
            }
        }
        out.push(ErcViolation {
            code: "ERC_SINGLE_PIN_NET".into(),
            severity: ErcSeverity::Warning,
            message: format!("Net '{net}' has only one pin connection (floating stub?)"),
            detail: None,
            instance_ref: None,
            net_name: Some(net.clone()),
            pin_name: None,
        });
    }

    for net in &s.nets {
        let name = net.name.trim();
        if !pins_per_net.contains_key(name) {
            out.push(ErcViolation {
                code: "ERC_UNUSED_NET".into(),
                severity: ErcSeverity::Info,
                message: format!("Net '{name}' is declared but has no pins"),
                detail: None,
                instance_ref: None,
                net_name: Some(name.to_string()),
                pin_name: None,
            });
        }
    }

    for (ref_des, count) in &pins_per_inst {
        if *count == 0 {
            out.push(ErcViolation {
                code: "ERC_INSTANCE_NO_PINS".into(),
                severity: ErcSeverity::Warning,
                message: format!("Symbol '{ref_des}' has no pin records"),
                detail: Some(
                    "Add schematic_pins tying pins to nets, or remove the instance.".into(),
                ),
                instance_ref: Some(ref_des.clone()),
                net_name: None,
                pin_name: None,
            });
        }
    }

    let gnd_like: Vec<&str> = s
        .nets
        .iter()
        .map(|n| n.name.trim())
        .filter(|n| net_is_gnd_like(n))
        .collect();
    if gnd_like.len() > 1 {
        out.push(ErcViolation {
            code: "ERC_MULTI_GROUND_NET".into(),
            severity: ErcSeverity::Warning,
            message: format!(
                "Multiple ground-like nets defined ({}) — verify single star ground discipline.",
                gnd_like.join(", ")
            ),
            detail: None,
            instance_ref: None,
            net_name: None,
            pin_name: None,
        });
    }

    for inst in &s.instances {
        if inst.part_id.is_none() {
            out.push(ErcViolation {
                code: "ERC_MISSING_PART_ID".into(),
                severity: ErcSeverity::Info,
                message: format!("'{0}' has no catalog part_id", inst.ref_des.trim()),
                detail: Some("Link a BOM line or assign part_id for procurement.".into()),
                instance_ref: Some(inst.ref_des.trim().to_string()),
                net_name: None,
                pin_name: None,
            });
        }
    }

    out.sort_by(|a, b| a.code.cmp(&b.code));
    out
}

/// Deeper ERC using document geometry and pin electrical classes.
pub fn erc_deep(s: &ReplaceSchematic, doc: &SchematicDocument) -> Vec<ErcViolation> {
    let mut out = Vec::new();

    let pin_types = collect_pin_types_from_doc(doc);

    let mut drivers_per_net: HashMap<String, usize> = HashMap::new();
    let mut outputs_per_net: HashMap<String, usize> = HashMap::new();
    let mut power_in_per_net: HashMap<String, usize> = HashMap::new();
    // Per net: (refdes, pin, electrical type) for the pin-conflict matrix.
    let mut net_pins: HashMap<String, Vec<(String, String, ElectricalPinType)>> = HashMap::new();

    for p in &s.pins {
        let net = p.net_name.trim().to_string();
        let key = (
            p.instance_ref.trim().to_string(),
            p.pin_name.trim().to_string(),
        );
        let et = pin_types.get(&key).copied().unwrap_or_default();
        net_pins
            .entry(net.clone())
            .or_default()
            .push((key.0.clone(), key.1.clone(), et));
        match et {
            ElectricalPinType::PowerOut
            | ElectricalPinType::Output
            | ElectricalPinType::OpenCollector
            | ElectricalPinType::OpenEmitter => {
                *drivers_per_net.entry(net.clone()).or_insert(0) += 1;
            }
            ElectricalPinType::PowerIn => {
                *power_in_per_net.entry(net.clone()).or_insert(0) += 1;
            }
            _ => {}
        }
        if matches!(
            et,
            ElectricalPinType::Output | ElectricalPinType::PowerOut | ElectricalPinType::TriState
        ) {
            *outputs_per_net.entry(net).or_insert(0) += 1;
        }
    }

    out.extend(pin_matrix_violations(&net_pins));
    out.extend(input_not_driven_violations(&net_pins, &doc.power_symbols));

    for pwr in &doc.power_symbols {
        let net = pwr.name.trim().to_string();
        *drivers_per_net.entry(net.clone()).or_insert(0) += 1;
    }

    for (net, count) in &power_in_per_net {
        let drivers = drivers_per_net.get(net).copied().unwrap_or(0)
            + doc
                .power_symbols
                .iter()
                .filter(|p| p.name.trim() == net.as_str())
                .count();
        if drivers == 0 && *count > 0 {
            out.push(ErcViolation {
                code: "ERC_POWER_IN_NO_DRIVER".into(),
                severity: ErcSeverity::Warning,
                message: format!(
                    "Power input on net '{net}' has no driver (power symbol or output)"
                ),
                detail: None,
                instance_ref: None,
                net_name: Some(net.clone()),
                pin_name: None,
            });
        }
    }

    for (net, count) in &outputs_per_net {
        if *count > 1 {
            out.push(ErcViolation {
                code: "ERC_OUTPUT_CONFLICT".into(),
                severity: ErcSeverity::Warning,
                message: format!("Net '{net}' has multiple output drivers ({count})"),
                detail: None,
                instance_ref: None,
                net_name: Some(net.clone()),
                pin_name: None,
            });
        }
    }

    for label in &doc.net_labels {
        let pos = label.position;
        let attached = doc.wire_segments.iter().any(|seg| {
            point_on_segment(
                pos.x,
                pos.y,
                seg.start.x,
                seg.start.y,
                seg.end.x,
                seg.end.y,
                8.0,
            )
        });
        if !attached && label.kind == NetLabelKind::Local {
            out.push(ErcViolation {
                code: "ERC_DANGLING_LABEL".into(),
                severity: ErcSeverity::Info,
                message: format!("Label '{}' is not attached to a wire segment", label.name),
                detail: None,
                instance_ref: None,
                net_name: Some(label.name.clone()),
                pin_name: None,
            });
        }
    }

    for sym in &doc.symbols {
        if sym.footprint_ref.as_deref().unwrap_or("").trim().is_empty() && sym.part_id.is_some() {
            out.push(ErcViolation {
                code: "ERC_MISSING_FOOTPRINT".into(),
                severity: ErcSeverity::Info,
                message: format!("'{0}' has no footprint assigned", sym.ref_des),
                detail: None,
                instance_ref: Some(sym.ref_des.clone()),
                net_name: None,
                pin_name: None,
            });
        }
    }

    out.sort_by(|a, b| a.code.cmp(&b.code));
    out
}

/// KiCad-style default pin-to-pin conflict matrix (subset of the 12×12
/// `ERC_SETTINGS::m_defaultPinMap`): `None` = OK, otherwise the severity.
fn pin_pair_severity(a: ElectricalPinType, b: ElectricalPinType) -> Option<ErcSeverity> {
    use ElectricalPinType as T;
    let pair = |x: T, y: T| (a == x && b == y) || (a == y && b == x);

    // A no-connect pin wired to anything is always an error.
    if a == T::NoConnect || b == T::NoConnect {
        return Some(ErcSeverity::Error);
    }
    // Driver-vs-driver conflicts.
    if pair(T::Output, T::Output)
        || pair(T::Output, T::PowerOut)
        || pair(T::PowerOut, T::PowerOut)
        || pair(T::Output, T::OpenCollector)
        || pair(T::Output, T::OpenEmitter)
        || pair(T::PowerOut, T::OpenCollector)
        || pair(T::PowerOut, T::OpenEmitter)
    {
        return Some(ErcSeverity::Error);
    }
    if pair(T::Output, T::TriState) || pair(T::TriState, T::TriState) {
        return Some(ErcSeverity::Warning);
    }
    if a == T::Unspecified || b == T::Unspecified {
        // KiCad warns on unspecified pairs; stay quiet against passive to
        // avoid noise from legacy symbols without typed pins.
        if a == T::Passive || b == T::Passive || (a == T::Unspecified && b == T::Unspecified) {
            return None;
        }
        return Some(ErcSeverity::Info);
    }
    None
}

fn pin_matrix_violations(
    net_pins: &HashMap<String, Vec<(String, String, ElectricalPinType)>>,
) -> Vec<ErcViolation> {
    let mut out = Vec::new();
    for (net, pins) in net_pins {
        if pins.len() < 2 {
            continue;
        }
        for i in 0..pins.len() {
            for j in (i + 1)..pins.len() {
                let (ra, pa, ta) = &pins[i];
                let (rb, pb, tb) = &pins[j];
                let Some(severity) = pin_pair_severity(*ta, *tb) else {
                    continue;
                };
                out.push(ErcViolation {
                    code: "ERC_PIN_CONFLICT".into(),
                    severity,
                    message: format!(
                        "Net '{net}': {ra}.{pa} ({ta:?}) conflicts with {rb}.{pb} ({tb:?})"
                    ),
                    detail: None,
                    instance_ref: Some(ra.clone()),
                    net_name: Some(net.clone()),
                    pin_name: Some(pa.clone()),
                });
            }
        }
    }
    out
}

fn input_not_driven_violations(
    net_pins: &HashMap<String, Vec<(String, String, ElectricalPinType)>>,
    power_symbols: &[crate::models::DocumentPowerSymbol],
) -> Vec<ErcViolation> {
    use ElectricalPinType as T;
    let mut out = Vec::new();
    for (net, pins) in net_pins {
        let has_input = pins.iter().any(|(_, _, t)| *t == T::Input);
        if !has_input {
            continue;
        }
        // KiCad drivers for ordinary nets: output, bidi, tri-state, passive,
        // power_out — plus a power symbol naming the net.
        let driven = pins.iter().any(|(_, _, t)| {
            matches!(
                t,
                T::Output
                    | T::Bidirectional
                    | T::TriState
                    | T::Passive
                    | T::PowerOut
                    | T::OpenCollector
                    | T::OpenEmitter
            )
        }) || power_symbols.iter().any(|p| p.name.trim() == net.as_str());
        if !driven {
            out.push(ErcViolation {
                code: "ERC_INPUT_NOT_DRIVEN".into(),
                severity: ErcSeverity::Warning,
                message: format!("Net '{net}' connects input pins but has no driver"),
                detail: None,
                instance_ref: None,
                net_name: Some(net.clone()),
                pin_name: None,
            });
        }
    }
    out
}

fn point_on_segment(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64, tol: f64) -> bool {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-9 {
        return (px - x1).hypot(py - y1) <= tol;
    }
    let t = ((px - x1) * dx + (py - y1) * dy) / len2;
    let t = t.clamp(0.0, 1.0);
    let qx = x1 + t * dx;
    let qy = y1 + t * dy;
    (px - qx).hypot(py - qy) <= tol
}

/// Light + deep ERC combined.
pub fn erc_full(s: &ReplaceSchematic, doc: &SchematicDocument) -> Vec<ErcViolation> {
    erc_full_with_options(s, doc, false)
}

pub fn erc_full_with_options(
    s: &ReplaceSchematic,
    doc: &SchematicDocument,
    strict: bool,
) -> Vec<ErcViolation> {
    let pin_types = collect_pin_types_from_doc(doc);
    let named_endpoint_nets = named_endpoint_nets_from_doc(doc);
    let mut out = erc_light_with_context(s, &pin_types, &named_endpoint_nets);
    out.extend(erc_deep_with_options(s, doc, strict));
    out.sort_by(|a, b| a.code.cmp(&b.code));
    out.dedup_by(|a, b| a.code == b.code && a.message == b.message);
    out
}

pub fn has_blocking_erc(violations: &[ErcViolation]) -> bool {
    violations.iter().any(|v| v.severity == ErcSeverity::Error)
}

fn erc_deep_with_options(
    s: &ReplaceSchematic,
    doc: &SchematicDocument,
    strict: bool,
) -> Vec<ErcViolation> {
    let mut out = erc_deep(s, doc);
    if strict {
        for v in &mut out {
            if v.code == "ERC_OUTPUT_CONFLICT" {
                v.severity = ErcSeverity::Error;
            }
        }
    }
    out
}

/// Map ERC violations to document markers for canvas display / persistence.
pub fn violations_to_erc_markers(
    violations: &[ErcViolation],
    sheet_id: &str,
    default_pos: (f64, f64),
) -> Vec<crate::models::DocumentErcMarker> {
    use crate::models::{DocumentErcMarker, DocumentPoint};
    violations
        .iter()
        .map(|v| DocumentErcMarker {
            id: uuid::Uuid::new_v4(),
            sheet_id: sheet_id.to_string(),
            severity: format!("{:?}", v.severity).to_ascii_lowercase(),
            code: v.code.clone(),
            message: v.message.clone(),
            position: DocumentPoint {
                x: default_pos.0,
                y: default_pos.1,
            },
            instance_ref: v.instance_ref.clone(),
            net_name: v.net_name.clone(),
        })
        .collect()
}

pub fn validation_report(s: &ReplaceSchematic) -> SchematicValidationReport {
    match validate_topology(s) {
        Ok(()) => SchematicValidationReport {
            topology_ok: true,
            topology_error: None,
            erc_warnings: erc_light(s),
        },
        Err(e) => SchematicValidationReport {
            topology_ok: false,
            topology_error: Some(e.to_string()),
            erc_warnings: vec![],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        Position, ReplaceSchematic, SchematicInstanceInput, SchematicNetInput, SchematicPinInput,
    };

    fn minimal_ok() -> ReplaceSchematic {
        ReplaceSchematic {
            instances: vec![SchematicInstanceInput {
                id: None,
                part_id: None,
                ref_des: "U1".into(),
                position: Some(Position { x: 0.0, y: 0.0 }),
                rotation: 0.0,
                meta: None,
            }],
            nets: vec![SchematicNetInput {
                id: None,
                name: "GND".into(),
            }],
            pins: vec![SchematicPinInput {
                instance_ref: "U1".into(),
                pin_name: "g".into(),
                net_name: "GND".into(),
            }],
        }
    }

    #[test]
    fn topology_accepts_minimal() {
        validate_topology(&minimal_ok()).unwrap();
    }

    #[test]
    fn topology_rejects_duplicate_refdes() {
        let mut s = minimal_ok();
        s.instances.push(SchematicInstanceInput {
            id: None,
            part_id: None,
            ref_des: "U1".into(),
            position: None,
            rotation: 0.0,
            meta: None,
        });
        assert!(validate_topology(&s).is_err());
    }

    #[test]
    fn topology_rejects_unknown_net_on_pin() {
        let mut s = minimal_ok();
        s.pins[0].net_name = "MISSING".into();
        assert!(validate_topology(&s).is_err());
    }

    #[test]
    fn erc_flags_single_pin_net() {
        let w = erc_light(&minimal_ok());
        assert!(w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"));
    }

    #[test]
    fn erc_full_skips_single_pin_net_with_document_label() {
        let s = single_pin_replace("LED_PATH");
        let mut doc = doc_with_typed_pins(&[("J1", "D+", ElectricalPinType::Passive)]);
        doc.net_labels.push(crate::models::DocumentNetLabel {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            name: "LED_PATH".into(),
            kind: NetLabelKind::Local,
            position: DocumentPoint { x: 0.0, y: 0.0 },
            orientation: crate::models::PinOrientation::Right,
        });

        let w = erc_full_with_options(&s, &doc, false);
        assert!(
            !w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"),
            "net-label endpoint should not look like a floating stub: {w:?}"
        );
    }

    #[test]
    fn erc_full_skips_single_pin_net_with_power_symbol() {
        let s = single_pin_replace("GND");
        let mut doc = doc_with_typed_pins(&[("J1", "GND", ElectricalPinType::PowerIn)]);
        doc.power_symbols.push(crate::models::DocumentPowerSymbol {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            name: "GND".into(),
            position: DocumentPoint { x: 0.0, y: 0.0 },
        });

        let w = erc_full_with_options(&s, &doc, false);
        assert!(
            !w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"),
            "power symbol endpoint should not look like a floating stub: {w:?}"
        );
    }

    // ───────────────────────────────────────────────────────────────────
    // erc_light_with_pin_types — the noise-killer.
    //
    // Setup: a single placed instance with one pin attached to a net,
    // the net name varies between "real" (`VBUS`) and auto-generated
    // placeholder (`NET`, `N$1`). Lone-pin nets fire SINGLE_PIN_NET
    // unconditionally with the empty type map (legacy behaviour) and
    // get filtered by pin electrical type when the map is populated.
    // ───────────────────────────────────────────────────────────────────

    fn single_pin_replace(net_name: &str) -> ReplaceSchematic {
        ReplaceSchematic {
            instances: vec![SchematicInstanceInput {
                id: None,
                part_id: None,
                ref_des: "J1".into(),
                position: Some(Position { x: 0.0, y: 0.0 }),
                rotation: 0.0,
                meta: None,
            }],
            nets: vec![SchematicNetInput {
                id: None,
                name: net_name.into(),
            }],
            pins: vec![SchematicPinInput {
                instance_ref: "J1".into(),
                pin_name: "D+".into(),
                net_name: net_name.into(),
            }],
        }
    }

    fn pin_types(
        rd: &str,
        pn: &str,
        et: ElectricalPinType,
    ) -> HashMap<(String, String), ElectricalPinType> {
        let mut m = HashMap::new();
        m.insert((rd.into(), pn.into()), et);
        m
    }

    #[test]
    fn erc_light_legacy_call_unchanged_with_empty_map() {
        // erc_light(s) must behave exactly like erc_light_with_pin_types(s, &HashMap::new()).
        // This is the back-compat guarantee — existing callers see no change.
        let s = single_pin_replace("VBUS");
        let legacy = erc_light(&s);
        let new = erc_light_with_pin_types(&s, &HashMap::new());
        assert_eq!(
            legacy.iter().map(|v| &v.code).collect::<Vec<_>>(),
            new.iter().map(|v| &v.code).collect::<Vec<_>>(),
            "erc_light and erc_light_with_pin_types(empty) must agree"
        );
    }

    #[test]
    fn erc_skips_single_pin_net_for_no_connect_pin_on_placeholder_net() {
        // The flagship case: USB-C receptacle pin marked as no_connect by
        // the catalog, wired only to an auto-named placeholder net. This
        // is the noise pattern users were drowning in. With the type map
        // populated, ERC must SKIP this warning.
        let s = single_pin_replace("NET");
        let types = pin_types("J1", "D+", ElectricalPinType::NoConnect);
        let w = erc_light_with_pin_types(&s, &types);
        assert!(
            !w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"),
            "no_connect pin on placeholder net should be silent, got: {w:?}"
        );
    }

    #[test]
    fn erc_skips_single_pin_net_for_unspecified_pin_on_generated_n_dollar_net() {
        // N$<digits> is the document-side autogen name; `NET` is the
        // connectivity-rebuild fallback. Both are placeholder patterns;
        // both must be filtered for benign pin types.
        let s = single_pin_replace("N$7");
        let types = pin_types("J1", "D+", ElectricalPinType::Unspecified);
        let w = erc_light_with_pin_types(&s, &types);
        assert!(
            !w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"),
            "Unspecified pin on N$N net should be silent, got: {w:?}"
        );
    }

    #[test]
    fn erc_skips_single_pin_net_for_passive_pin_on_placeholder_net() {
        let s = single_pin_replace("NET");
        let types = pin_types("J1", "D+", ElectricalPinType::Passive);
        let w = erc_light_with_pin_types(&s, &types);
        assert!(!w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"));
    }

    #[test]
    fn erc_keeps_single_pin_net_for_input_pin_on_placeholder_net() {
        // An Input pin on a placeholder net is a REAL bug — the input is
        // not being driven by anything. Must fire even on placeholder
        // names. Same goes for PowerIn and Output.
        let s = single_pin_replace("NET");
        let types = pin_types("J1", "D+", ElectricalPinType::Input);
        let w = erc_light_with_pin_types(&s, &types);
        assert!(
            w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"),
            "Input pin should still fire — it's a real floating input"
        );
    }

    #[test]
    fn erc_keeps_single_pin_net_for_user_named_real_net() {
        // User-named nets fire unconditionally even with benign pin
        // types — if the user wrote `VBUS -> (J1.VBUS)` and forgot the
        // decap, that's a real topology bug, not auto-generated noise.
        let s = single_pin_replace("VBUS");
        let types = pin_types("J1", "D+", ElectricalPinType::NoConnect);
        let w = erc_light_with_pin_types(&s, &types);
        assert!(
            w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"),
            "user-named single-pin net should still fire regardless of pin type"
        );
    }

    #[test]
    fn erc_skips_placeholder_named_singleton_even_with_no_pin_type_known() {
        // Edge case: net is placeholder-named but we have no type info
        // for the lone pin (Sym.pin_electrical was empty for that
        // symbol). The connectivity rebuild only emits `NET` / `N$N`
        // for *implicit* groups — those are never user-meaningful nets
        // so we conservatively skip rather than spam. Real connections
        // would have been given a user-defined net name upstream.
        let s = single_pin_replace("NET");
        let w = erc_light_with_pin_types(&s, &HashMap::new());
        assert!(
            !w.iter().any(|v| v.code == "ERC_SINGLE_PIN_NET"),
            "placeholder-named net with unknown lone-pin type should be skipped"
        );
    }

    #[test]
    fn erc_markers_from_violations() {
        let v = erc_light(&minimal_ok());
        let markers = violations_to_erc_markers(&v, "root", (0.0, 0.0));
        assert_eq!(markers.len(), v.len());
    }

    fn doc_with_typed_pins(
        types: &[(&str, &str, ElectricalPinType)],
    ) -> crate::models::SchematicDocument {
        use crate::models::{
            DocumentPin, DocumentPoint, DocumentSymbol, MirrorMode, PinOrientation,
        };
        use std::collections::BTreeMap;
        let mut doc = crate::models::SchematicDocument::empty();
        let mut by_ref: BTreeMap<&str, Vec<(&str, ElectricalPinType)>> = BTreeMap::new();
        for (r, p, t) in types {
            by_ref.entry(r).or_default().push((p, *t));
        }
        for (r, pins) in by_ref {
            doc.symbols.push(DocumentSymbol {
                id: uuid::Uuid::new_v4(),
                sheet_id: "root".into(),
                part_id: None,
                symbol_id: None,
                ref_des: r.to_string(),
                value: None,
                position: DocumentPoint { x: 0.0, y: 0.0 },
                rotation: 0.0,
                mirror: MirrorMode::None,
                fields: BTreeMap::new(),
                footprint_ref: None,
                pins: pins
                    .into_iter()
                    .map(|(p, t)| DocumentPin {
                        key: Some(p.to_string()),
                        number: Some(p.to_string()),
                        name: p.to_string(),
                        electrical_type: t,
                        offset: DocumentPoint { x: 0.0, y: 0.0 },
                        orientation: PinOrientation::Right,
                        visible: true,
                    })
                    .collect(),
            });
        }
        doc
    }

    fn replace_with_net(pins: &[(&str, &str)], net: &str) -> ReplaceSchematic {
        ReplaceSchematic {
            instances: pins
                .iter()
                .map(|(r, _)| SchematicInstanceInput {
                    id: None,
                    part_id: None,
                    ref_des: r.to_string(),
                    position: None,
                    rotation: 0.0,
                    meta: None,
                })
                .collect(),
            nets: vec![SchematicNetInput {
                id: None,
                name: net.into(),
            }],
            pins: pins
                .iter()
                .map(|(r, p)| SchematicPinInput {
                    instance_ref: r.to_string(),
                    pin_name: p.to_string(),
                    net_name: net.into(),
                })
                .collect(),
        }
    }

    #[test]
    fn erc_pin_matrix_flags_output_vs_output() {
        let doc = doc_with_typed_pins(&[
            ("U1", "1", ElectricalPinType::Output),
            ("U2", "1", ElectricalPinType::Output),
        ]);
        let s = replace_with_net(&[("U1", "1"), ("U2", "1")], "CLK");
        let v = erc_deep(&s, &doc);
        assert!(
            v.iter()
                .any(|x| x.code == "ERC_PIN_CONFLICT" && x.severity == ErcSeverity::Error),
            "{v:?}"
        );
    }

    #[test]
    fn erc_pin_matrix_flags_connected_no_connect_pin() {
        let doc = doc_with_typed_pins(&[
            ("U1", "1", ElectricalPinType::NoConnect),
            ("R1", "1", ElectricalPinType::Passive),
        ]);
        let s = replace_with_net(&[("U1", "1"), ("R1", "1")], "N1");
        let v = erc_deep(&s, &doc);
        assert!(
            v.iter()
                .any(|x| x.code == "ERC_PIN_CONFLICT" && x.severity == ErcSeverity::Error),
            "{v:?}"
        );
    }

    #[test]
    fn erc_input_without_driver_warns_and_passive_drives() {
        let doc = doc_with_typed_pins(&[
            ("U1", "1", ElectricalPinType::Input),
            ("U2", "1", ElectricalPinType::Input),
        ]);
        let s = replace_with_net(&[("U1", "1"), ("U2", "1")], "SIG");
        let v = erc_deep(&s, &doc);
        assert!(v.iter().any(|x| x.code == "ERC_INPUT_NOT_DRIVEN"), "{v:?}");

        let doc = doc_with_typed_pins(&[
            ("U1", "1", ElectricalPinType::Input),
            ("R1", "1", ElectricalPinType::Passive),
        ]);
        let s = replace_with_net(&[("U1", "1"), ("R1", "1")], "SIG");
        let v = erc_deep(&s, &doc);
        assert!(
            !v.iter().any(|x| x.code == "ERC_INPUT_NOT_DRIVEN"),
            "passive drives: {v:?}"
        );
    }

    // ─────────────────────────────────────────────────────────────────────
    // validate_op against a projected document
    // ─────────────────────────────────────────────────────────────────────

    fn doc_with_symbol(ref_des: &str, x: f64, y: f64) -> SchematicDocument {
        use crate::models::{DocumentPin, DocumentPoint, PinOrientation};
        let mut doc = SchematicDocument::empty();
        doc.symbols.push(DocumentSymbol {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            part_id: None,
            symbol_id: None,
            ref_des: ref_des.into(),
            value: None,
            position: DocumentPoint { x, y },
            rotation: 0.0,
            mirror: MirrorMode::None,
            fields: Default::default(),
            footprint_ref: None,
            pins: vec![DocumentPin {
                key: Some("1".into()),
                number: Some("1".into()),
                name: "1".into(),
                electrical_type: ElectricalPinType::Passive,
                offset: DocumentPoint { x: 0.0, y: 0.0 },
                orientation: PinOrientation::Right,
                visible: true,
            }],
        });
        doc
    }

    #[test]
    fn validate_add_instance_rejects_duplicate_refdes() {
        let projected = doc_with_symbol("U3", 0.0, 0.0);
        let op = SchematicEditOp::AddInstance {
            ref_des: "U3".into(),
            part_id: None,
            symbol_id: None,
            value: None,
            position: Position { x: 0.0, y: 0.0 },
            rotation: 0.0,
            summary: "dup".into(),
        };
        let err = validate_op(&op, &projected).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)), "{err:?}");
    }

    #[test]
    fn validate_add_instance_rejects_off_grid_position() {
        let projected = SchematicDocument::empty();
        let op = SchematicEditOp::AddInstance {
            ref_des: "U1".into(),
            part_id: None,
            symbol_id: None,
            value: None,
            position: Position { x: 17.0, y: 0.0 },
            rotation: 0.0,
            summary: "off".into(),
        };
        let err = validate_op(&op, &projected).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[test]
    fn validate_add_instance_rejects_bad_refdes_shape() {
        let projected = SchematicDocument::empty();
        let op = SchematicEditOp::AddInstance {
            ref_des: "U-3".into(),
            part_id: None,
            symbol_id: None,
            value: None,
            position: Position { x: 0.0, y: 0.0 },
            rotation: 0.0,
            summary: "shape".into(),
        };
        assert!(validate_op(&op, &projected).is_err());
    }

    #[test]
    fn validate_rotate_rejects_arbitrary_degrees() {
        let projected = doc_with_symbol("U1", 0.0, 0.0);
        let op = SchematicEditOp::RotateInstance {
            ref_des: "U1".into(),
            degrees: 45,
            summary: "rot45".into(),
        };
        let err = validate_op(&op, &projected).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[test]
    fn validate_move_rejects_nan_dx() {
        let projected = doc_with_symbol("U1", 0.0, 0.0);
        let op = SchematicEditOp::MoveInstance {
            ref_des: "U1".into(),
            dx: f64::NAN,
            dy: 0.0,
            summary: "nan".into(),
        };
        let err = validate_op(&op, &projected).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[test]
    fn validate_move_rejects_off_grid_result() {
        let projected = doc_with_symbol("U1", 0.0, 0.0);
        // Pre-position 0 + dx 17 = 17, not on the 40-grid.
        let op = SchematicEditOp::MoveInstance {
            ref_des: "U1".into(),
            dx: 17.0,
            dy: 0.0,
            summary: "off".into(),
        };
        assert!(validate_op(&op, &projected).is_err());
    }

    #[test]
    fn validate_move_accepts_grid_aligned_delta() {
        let projected = doc_with_symbol("U1", 0.0, 0.0);
        let op = SchematicEditOp::MoveInstance {
            ref_des: "U1".into(),
            dx: 40.0,
            dy: -80.0,
            summary: "ok".into(),
        };
        validate_op(&op, &projected).expect("on-grid delta validates");
    }

    #[test]
    fn validate_rename_net_rejects_existing_target() {
        let mut projected = SchematicDocument::empty();
        // Seed the projected doc with both VBUS and VCC via power_symbols.
        projected.power_symbols.push(DocumentPowerSymbol {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            name: "VBUS".into(),
            position: DocumentPoint { x: 0.0, y: 0.0 },
        });
        projected.power_symbols.push(DocumentPowerSymbol {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            name: "VCC".into(),
            position: DocumentPoint { x: 40.0, y: 0.0 },
        });
        let op = SchematicEditOp::RenameNet {
            from: "VBUS".into(),
            to: "VCC".into(),
            summary: "merge".into(),
        };
        let err = validate_op(&op, &projected).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[test]
    fn validate_rename_net_rejects_missing_source() {
        let projected = SchematicDocument::empty();
        let op = SchematicEditOp::RenameNet {
            from: "VBUS".into(),
            to: "VIN".into(),
            summary: "missing".into(),
        };
        assert!(validate_op(&op, &projected).is_err());
    }

    #[test]
    fn validate_rename_instance_rejects_collision() {
        let mut projected = doc_with_symbol("U3", 0.0, 0.0);
        let mut other = doc_with_symbol("U2", 40.0, 0.0);
        projected.symbols.append(&mut other.symbols);
        let op = SchematicEditOp::RenameInstance {
            from_ref_des: "U3".into(),
            to_ref_des: "U2".into(),
            summary: "collide".into(),
        };
        assert!(validate_op(&op, &projected).is_err());
    }

    #[test]
    fn validate_connect_pins_requires_existing_instances() {
        let projected = doc_with_symbol("U1", 0.0, 0.0);
        let op = SchematicEditOp::ConnectPins {
            net_name: "VBUS".into(),
            pins: vec![("U1".into(), "1".into()), ("U2".into(), "1".into())],
            summary: "missing U2".into(),
        };
        assert!(validate_op(&op, &projected).is_err());
    }

    #[test]
    fn validate_disconnect_pin_rejects_floating_pin() {
        // pin '1' on U1 has no connected wire in `doc_with_symbol`
        let projected = doc_with_symbol("U1", 0.0, 0.0);
        let op = SchematicEditOp::DisconnectPin {
            ref_des: "U1".into(),
            pin_name: "1".into(),
            summary: "no-op".into(),
        };
        assert!(validate_op(&op, &projected).is_err());
    }

    #[test]
    fn validate_disconnect_pin_accepts_direct_power_terminal() {
        let mut projected = doc_with_symbol("U1", 0.0, 0.0);
        projected.power_symbols.push(DocumentPowerSymbol {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            name: "GND".into(),
            position: DocumentPoint { x: 0.0, y: 0.0 },
        });
        let op = SchematicEditOp::DisconnectPin {
            ref_des: "U1".into(),
            pin_name: "1".into(),
            summary: "direct power terminal".into(),
        };

        validate_op(&op, &projected).expect("power terminal on pin is a real connection");
    }

    #[test]
    fn validate_batch_against_catches_cross_op_conflict() {
        // Two AddInstance ops with the same refdes.
        let doc = SchematicDocument::empty();
        let op1 = SchematicEditOp::AddInstance {
            ref_des: "U3".into(),
            part_id: None,
            symbol_id: None,
            value: None,
            position: Position { x: 0.0, y: 0.0 },
            rotation: 0.0,
            summary: "first".into(),
        };
        let op2 = SchematicEditOp::AddInstance {
            ref_des: "U3".into(),
            part_id: None,
            symbol_id: None,
            value: None,
            position: Position { x: 40.0, y: 0.0 },
            rotation: 0.0,
            summary: "dup".into(),
        };
        // Each op validates individually against the empty pre-batch doc.
        validate_op(&op1, &doc).expect("op1 standalone");
        validate_op(&op2, &doc).expect("op2 standalone against empty doc");

        let batch = SchematicEditBatch {
            ops: vec![op1, op2],
            op_provenance: vec![],
            provenance: vec![],
            base_document_revision: [0u8; 16],
            failure_note: None,
        };
        let err = validate_batch_against(&batch, &doc).unwrap_err();
        let msg = format!("{err}");
        assert!(msg.contains("op[1]"), "got {msg}");
    }

    #[test]
    fn apply_add_then_validate_move_uses_projected_position() {
        // Virtual apply leaves the new symbol at (40, 0); a MoveInstance
        // with dx=40 then validates against the post-add projected doc.
        let mut projected = SchematicDocument::empty();
        let add = SchematicEditOp::AddInstance {
            ref_des: "C1".into(),
            part_id: None,
            symbol_id: None,
            value: None,
            position: Position { x: 40.0, y: 0.0 },
            rotation: 0.0,
            summary: "add".into(),
        };
        validate_op(&add, &projected).unwrap();
        apply_op_to_projected(&mut projected, &add);

        let mv = SchematicEditOp::MoveInstance {
            ref_des: "C1".into(),
            dx: 40.0,
            dy: 0.0,
            summary: "shift".into(),
        };
        validate_op(&mv, &projected).expect("move sees added symbol");
    }
}
