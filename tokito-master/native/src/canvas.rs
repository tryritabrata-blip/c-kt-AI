//! Schematic canvas types and viewport math (world ↔ screen, grid snap).

use std::collections::{BTreeMap, HashMap};

use egui::{Pos2, Vec2};
use tokito::models::MirrorMode;
use uuid::Uuid;

/// Canonical schematic grid (aligned with LLM + schematic_gen guidance).
pub const GRID_PX: f32 = 40.0;
pub const CANVAS_UNDO_CAP: usize = 100;

/// Standard schematic grid pitch in millimetres (50 mil — same as common ECAD editors).
pub const SCH_MM_PER_GRID: f32 = 1.27;
/// Default pin-to-body spacing in millimetres (150 mil).
pub const SCH_PIN_PITCH_MM: f32 = 3.81;

/// World units per millimetre of library geometry (pins and graphics share this).
#[inline]
pub fn sch_world_per_mm() -> f32 {
    GRID_PX / SCH_MM_PER_GRID
}

/// ISO A4 schematic page (matches common ECAD sheet size in mm).
pub const SHEET_WIDTH_MM: f32 = 297.0;
pub const SHEET_HEIGHT_MM: f32 = 210.0;

/// Sheet border size in world units (centered on origin).
#[inline]
pub fn sheet_size_world() -> (f32, f32) {
    let wpm = sch_world_per_mm();
    (SHEET_WIDTH_MM * wpm, SHEET_HEIGHT_MM * wpm)
}

#[inline]
pub fn sheet_bounds_world() -> egui::Rect {
    let (w, h) = sheet_size_world();
    egui::Rect::from_center_size(egui::Pos2::ZERO, egui::vec2(w, h))
}

/// World-space symbol body half-extents fallback when pins are unknown.
pub const SYM_HALF_W: f32 = 56.0;
pub const SYM_HALF_H: f32 = 25.0;
/// Default pin distance from symbol origin for generated fallbacks.
pub fn pin_pitch_world() -> f32 {
    SCH_PIN_PITCH_MM * sch_world_per_mm()
}
pub const PIN_EDGE_WORLD: f32 = SCH_PIN_PITCH_MM * (GRID_PX / SCH_MM_PER_GRID);

/// Default schematic field height in mm (50 mil).
pub const SCH_FIELD_FONT_MM: f32 = 1.27;
/// Pin connection dot radius on canvas (screen px, before zoom clamp).
pub const PIN_VIS_RADIUS: f32 = 2.25;
pub const PIN_VIS_RADIUS_HOVER: f32 = 3.25;
/// Extra hit/paint margin around symbol pin bounds (world units).
pub const SYMBOL_HIT_PAD: f32 = 6.0;

#[inline]
pub fn snap_world_pos(p: Pos2) -> Pos2 {
    Pos2::new(
        (p.x / GRID_PX).round() * GRID_PX,
        (p.y / GRID_PX).round() * GRID_PX,
    )
}

/// Half-size of symbol hit/paint bounds from pin layout (world units).
pub fn symbol_hit_half_extents(sym: &Sym) -> (f32, f32) {
    if sym.pin_layout.is_empty() {
        return (SYM_HALF_W, SYM_HALF_H);
    }
    let mut hx = 16.0_f32;
    let mut hy = 16.0_f32;
    for (_, x, y) in &sym.pin_layout {
        hx = hx.max(x.abs());
        hy = hy.max(y.abs());
    }
    (hx + SYMBOL_HIT_PAD, hy + SYMBOL_HIT_PAD)
}

/// After placement, nudge the symbol so its first pin sits on the schematic grid.
pub fn snap_symbol_pins_to_grid(sym: &mut Sym) {
    sym.pos = snap_world_pos(sym.pos);
    let Some((ref pin_name, _, _)) = sym.pin_layout.first() else {
        return;
    };
    let pin_world = symbol_pin_world(sym, pin_name);
    let snapped = snap_world_pos(pin_world);
    sym.pos += snapped - pin_world;
}

#[derive(Clone)]
pub struct Sym {
    /// Stable instance identity — survives refdes renames and save/load
    /// round trips (persisted as `DocumentSymbol::id`).
    pub uid: Uuid,
    pub ref_des: String,
    pub part_id: Option<Uuid>,
    pub pos: Pos2, // world coords
    /// Stored as degrees (matches `SchematicInstanceInput.rotation`).
    /// Only 90° steps are meaningful (KiCad orientation model).
    pub rotation_deg: f32,
    /// Mirror applied **before** rotation (KiCad transform order).
    pub mirror: MirrorMode,
    pub pins: Vec<String>,
    pub footprint_ref: Option<String>,
    /// Library symbol id (e.g. `Device:R`).
    pub symbol_id: Option<String>,
    /// Pin number + local world offset relative to symbol origin before
    /// mirror/rotation (Y down).
    pub pin_layout: Vec<(String, f32, f32)>,
    /// Per-pin electrical type from the catalog (`passive`, `power_in`,
    /// `no_connect`, ...). Keyed by the same string used in `pin_layout`
    /// (pin number when unnamed, otherwise pin name). Sparse — pins
    /// missing from the map default to `Unspecified` at the ERC layer.
    /// Populated at placement time from `BaseSymbolLibrary::pin_electrical_for`.
    pub pin_electrical: HashMap<String, tokito::models::ElectricalPinType>,
    /// Schematic **Value** field (e.g. `10k`, `100n`, `MCP6002`).
    pub value: String,
    /// Extra symbol fields (`Footprint`, `Datasheet`, …).
    pub fields: BTreeMap<String, String>,
}

impl Sym {
    pub fn new_placed(
        ref_des: String,
        symbol_id: Option<String>,
        value: String,
        pos: Pos2,
        pins: Vec<String>,
        pin_layout: Vec<(String, f32, f32)>,
    ) -> Self {
        Self {
            uid: Uuid::new_v4(),
            ref_des,
            part_id: None,
            pos,
            rotation_deg: 0.0,
            mirror: MirrorMode::None,
            pins,
            footprint_ref: None,
            symbol_id,
            pin_layout,
            pin_electrical: HashMap::new(),
            value,
            fields: BTreeMap::new(),
        }
    }

    pub fn pin_number(&self, key: &str) -> String {
        self.fields
            .get(&format!("tokito_pin_number:{key}"))
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    pub fn pin_display_name(&self, key: &str) -> String {
        self.fields
            .get(&format!("tokito_pin_name:{key}"))
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    pub fn set_pin_metadata(&mut self, key: &str, number: &str, name: &str) -> Result<(), String> {
        let number = number.trim();
        let name = name.trim();
        if number.is_empty() {
            return Err("pin number cannot be empty".into());
        }
        if name.is_empty() {
            return Err("pin name cannot be empty".into());
        }
        if self
            .pin_layout
            .iter()
            .map(|(other, _, _)| other)
            .any(|other| other != key && self.pin_number(other) == number)
        {
            return Err(format!(
                "pin number '{number}' is already used by this instance"
            ));
        }
        self.fields
            .insert(format!("tokito_pin_number:{key}"), number.to_string());
        self.fields
            .insert(format!("tokito_pin_name:{key}"), name.to_string());
        Ok(())
    }
}

/// Resolve a pin endpoint's symbol: stable uid first, refdes as legacy fallback.
pub fn find_endpoint_symbol<'a>(symbols: &'a [Sym], ep: &PinEndpoint) -> Option<&'a Sym> {
    if !ep.sym_uid.is_nil() {
        if let Some(sym) = symbols.iter().find(|s| s.uid == ep.sym_uid) {
            return Some(sym);
        }
    }
    symbols.iter().find(|s| s.ref_des == ep.ref_des)
}

/// Mirror a local offset (world orientation, Y down). `X` flips vertically
/// (negates y), `Y` flips horizontally (negates x) — matches
/// `DocumentSymbol::absolute_pin_position`.
#[inline]
pub fn mirror_offset(v: Vec2, mirror: MirrorMode) -> Vec2 {
    match mirror {
        MirrorMode::None => v,
        MirrorMode::X => Vec2::new(v.x, -v.y),
        MirrorMode::Y => Vec2::new(-v.x, v.y),
    }
}

/// Rotate a local offset by the symbol rotation, quantized to 90° steps.
/// Exact swap/negate keeps grid-aligned offsets grid-aligned (no float drift).
#[inline]
pub fn rotate_offset_90(v: Vec2, rotation_deg: f32) -> Vec2 {
    let turns = ((rotation_deg / 90.0).round() as i32).rem_euclid(4);
    match turns {
        1 => Vec2::new(-v.y, v.x),
        2 => Vec2::new(-v.x, -v.y),
        3 => Vec2::new(v.y, -v.x),
        _ => v,
    }
}

/// Full symbol transform: mirror first, then rotate (KiCad order).
#[inline]
pub fn sym_offset_to_world(v: Vec2, rotation_deg: f32, mirror: MirrorMode) -> Vec2 {
    rotate_offset_90(mirror_offset(v, mirror), rotation_deg)
}

/// Compose a world-space flip onto an existing (rotation, mirror) state.
/// `vertical` flips across the X axis (negates world y); otherwise across the
/// Y axis (negates world x). Covers KiCad's 8 canonical orientations.
pub fn compose_world_flip(
    rotation_deg: f32,
    mirror: MirrorMode,
    vertical: bool,
) -> (f32, MirrorMode) {
    let rot = rotation_deg.rem_euclid(360.0);
    let flip = if vertical {
        MirrorMode::X
    } else {
        MirrorMode::Y
    };
    // world = R(θ)·M; new = F·R(θ)·M = R(−θ)·(F·M).
    let new_rot = (-rot).rem_euclid(360.0);
    let combined = match (flip, mirror) {
        (f, MirrorMode::None) => Some(f),
        (MirrorMode::X, MirrorMode::X) | (MirrorMode::Y, MirrorMode::Y) => None,
        // X·Y = point reflection = R(180).
        (MirrorMode::X, MirrorMode::Y) | (MirrorMode::Y, MirrorMode::X) => {
            return ((new_rot + 180.0).rem_euclid(360.0), MirrorMode::None);
        }
        (MirrorMode::None, m) => Some(m),
    };
    (new_rot, combined.unwrap_or(MirrorMode::None))
}

/// First-class orthogonal wire segment (CAD geometry).
#[derive(Clone)]
pub struct WireSegment {
    pub id: uuid::Uuid,
    pub start: Pos2,
    pub end: Pos2,
    /// Topological net identity (stable across connected copper).
    pub net_id: uuid::Uuid,
    /// Human-readable net name (from labels / power / hints).
    pub net: String,
    /// Pin-attached start; position follows symbol when set.
    pub start_pin: Option<PinEndpoint>,
    /// Pin-attached end; position follows symbol when set.
    pub end_pin: Option<PinEndpoint>,
    /// P4 hierarchy: start anchored to a sheet-symbol pin or a hierarchical port;
    /// position follows that terminal. Mutually exclusive with `start_pin`.
    pub start_hier: Option<HierAnchorRef>,
    /// P4 hierarchy: end anchored to a sheet-symbol pin or a hierarchical port.
    pub end_hier: Option<HierAnchorRef>,
}

/// P4 hierarchy: identity of a wire endpoint anchored to a sheet-symbol pin or a
/// hierarchical port (mirrors the core `Anchor::SheetPin` / `Anchor::Port`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HierAnchorRef {
    SheetPin {
        sheet_symbol: Uuid,
        pin: Uuid,
    },
    Port(Uuid),
    /// P5 buses: end anchored to a bus ripper; position follows the ripper's
    /// `wire_point` (mirrors the core `Anchor::BusEntry`).
    BusEntry(Uuid),
}

impl WireSegment {
    pub fn new(start: Pos2, end: Pos2, net: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4(),
            start,
            end,
            net_id: uuid::Uuid::new_v4(),
            net: net.into(),
            start_pin: None,
            end_pin: None,
            start_hier: None,
            end_hier: None,
        }
    }
}

/// Update segment endpoints that are anchored to symbol pins.
pub fn sync_anchored_wire_endpoints(segments: &mut [WireSegment], symbols: &[Sym]) {
    for seg in segments.iter_mut() {
        if let Some(pin) = &seg.start_pin {
            if let Some(sym) = find_endpoint_symbol(symbols, pin) {
                seg.start = symbol_pin_world(sym, &pin.pin_name);
            }
        }
        if let Some(pin) = &seg.end_pin {
            if let Some(sym) = find_endpoint_symbol(symbols, pin) {
                seg.end = symbol_pin_world(sym, &pin.pin_name);
            }
        }
    }
}

/// P4: update segment endpoints anchored to sheet-symbol pins / hierarchical
/// ports so they track the terminal's current projection position.
pub fn sync_anchored_hier_endpoints(
    segments: &mut [WireSegment],
    sheet_symbols: &[SheetSymbolProj],
    hier_ports: &[HierPortProj],
) {
    let resolve = |anchor: &HierAnchorRef| -> Option<Pos2> {
        match anchor {
            HierAnchorRef::SheetPin { sheet_symbol, pin } => sheet_symbols
                .iter()
                .find(|ss| ss.id == *sheet_symbol)
                .and_then(|ss| ss.pins.iter().find(|p| p.id == *pin).map(|p| ss.pin_pos(p))),
            HierAnchorRef::Port(id) => hier_ports.iter().find(|p| p.id == *id).map(|p| p.pos),
            // Bus rippers are not part of the P4 sheet-symbol/port drag path; a
            // ripper move syncs its anchored wires through the core MoveBusEntry
            // command instead.
            HierAnchorRef::BusEntry(_) => None,
        }
    };
    for seg in segments.iter_mut() {
        if let Some(anchor) = &seg.start_hier {
            if let Some(pos) = resolve(anchor) {
                seg.start = pos;
            }
        }
        if let Some(anchor) = &seg.end_hier {
            if let Some(pos) = resolve(anchor) {
                seg.end = pos;
            }
        }
    }
}

const ORTHO_EPS: f32 = 0.5;

/// True when a segment is strictly horizontal or vertical.
pub fn segment_is_orthogonal(seg: &WireSegment) -> bool {
    (seg.start.x - seg.end.x).abs() <= ORTHO_EPS || (seg.start.y - seg.end.y).abs() <= ORTHO_EPS
}

/// Tolerance for treating two wire endpoints as the same junction vertex.
pub const VERTEX_JOIN_EPS: f32 = 2.0;

pub(crate) const PIN_ATTACH_RADIUS: f32 = 18.0;

/// Wirable pin numbers for a symbol: the pin layout when present, else the
/// declared pin list, else a generic two-pin fallback.
pub fn display_pins_for_symbol(sym: &Sym, _segments: &[WireSegment]) -> Vec<String> {
    if !sym.pin_layout.is_empty() {
        return sym.pin_layout.iter().map(|(n, _, _)| n.clone()).collect();
    }
    if !sym.pins.is_empty() {
        return sym.pins.clone();
    }
    vec!["1".to_string(), "2".to_string()]
}

/// If endpoint touches an existing segment (not at same point), insert a junction.
pub fn junction_at_wire_crossing(
    pos: Pos2,
    segments: &[WireSegment],
    junctions: &[Junction],
) -> bool {
    let on_junction = junctions.iter().any(|j| j.pos.distance(pos) <= 6.0);
    if on_junction {
        return false;
    }
    for seg in segments {
        if crate::util::dist_point_to_segment_px(pos, seg.start, seg.end) <= 4.0
            && pos.distance(seg.start) > 4.0
            && pos.distance(seg.end) > 4.0
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, Eq)]
pub struct PinEndpoint {
    /// Stable symbol uid (`Uuid::nil()` on anchors loaded from legacy
    /// documents that predate uid tracking).
    pub sym_uid: Uuid,
    pub ref_des: String,
    pub pin_name: String,
}

impl PinEndpoint {
    pub fn of(sym: &Sym, pin_name: impl Into<String>) -> Self {
        Self {
            sym_uid: sym.uid,
            ref_des: sym.ref_des.clone(),
            pin_name: pin_name.into(),
        }
    }
}

impl PartialEq for PinEndpoint {
    fn eq(&self, other: &Self) -> bool {
        if self.pin_name != other.pin_name {
            return false;
        }
        if !self.sym_uid.is_nil() && !other.sym_uid.is_nil() {
            self.sym_uid == other.sym_uid
        } else {
            self.ref_des == other.ref_des
        }
    }
}

#[derive(Clone)]
pub struct NetLabel {
    /// Stable identity preserved across save/load (diff-friendly documents).
    pub id: Uuid,
    pub name: String,
    pub pos: Pos2,
    pub kind: tokito::models::NetLabelKind,
    pub rotation_deg: f32,
}

#[derive(Clone)]
pub struct Junction {
    pub id: Uuid,
    pub pos: Pos2,
}

impl Junction {
    pub fn at(pos: Pos2) -> Self {
        Self {
            id: Uuid::new_v4(),
            pos,
        }
    }
}

#[derive(Clone)]
pub struct NoConnect {
    pub id: Uuid,
    pub pos: Pos2,
}

#[derive(Clone)]
pub struct PowerSymbol {
    pub id: Uuid,
    pub name: String,
    pub pos: Pos2,
}

#[derive(Clone)]
pub struct TextItem {
    pub id: Uuid,
    pub text: String,
    pub pos: Pos2,
}

/// P4 hierarchy: a parent-side sheet-symbol instance in the render/gesture
/// projection. `pos` is the sheet-space origin; `body_min`/`body_max` and each
/// pin's `offset` are in the instance's own coordinates relative to `pos`.
#[derive(Clone)]
pub struct SheetSymbolProj {
    pub id: Uuid,
    pub child_sheet_id: String,
    /// Child sheet display name (resolved at hydrate for the block title).
    pub child_name: String,
    pub pos: Pos2,
    pub body_min: Vec2,
    pub body_max: Vec2,
    pub pins: Vec<SheetPinProj>,
}

impl SheetSymbolProj {
    /// Absolute (sheet-space) connection point of one of this instance's pins.
    pub fn pin_pos(&self, pin: &SheetPinProj) -> Pos2 {
        self.pos + pin.offset
    }
}

#[derive(Clone)]
pub struct SheetPinProj {
    pub id: Uuid,
    pub name: String,
    pub direction: tokito::models::PortDirection,
    pub side: tokito::models::SheetPinSide,
    /// Connection-point offset from the owning instance's `pos`.
    pub offset: Vec2,
}

/// P4 hierarchy: a child-side hierarchical port in the render/gesture projection.
#[derive(Clone)]
pub struct HierPortProj {
    pub id: Uuid,
    pub name: String,
    pub direction: tokito::models::PortDirection,
    pub pos: Pos2,
    pub orientation: tokito::models::PinOrientation,
}

/// P5 buses: a real routed bus in the render/gesture projection. `name` is the
/// canonical [`BusName`](tokito_schematic_core::BusName) string; `edges` are the
/// bus's orthogonal segments in document order (pure geometry — buses are not in
/// the wire node lifecycle).
#[derive(Clone)]
pub struct BusPathProj {
    pub id: Uuid,
    pub name: String,
    pub edges: Vec<BusEdgeProj>,
}

/// P5 buses: one orthogonal bus segment, carrying its stable core edge id so the
/// flush/hydrate round-trip preserves identity.
#[derive(Clone)]
pub struct BusEdgeProj {
    pub id: Uuid,
    pub start: Pos2,
    pub end: Pos2,
}

/// P5 buses: a ripper tapping one member of a [`BusPathProj`]. `bus_point` sits
/// on a bus edge; `wire_point` is the wire-attachable free end a wire binds to
/// via [`HierAnchorRef::BusEntry`].
#[derive(Clone)]
pub struct BusEntryProj {
    pub id: Uuid,
    pub bus: Uuid,
    pub member: String,
    pub bus_point: Pos2,
    pub wire_point: Pos2,
}

#[derive(Clone)]
pub struct CanvasSnapshot {
    pub symbols: Vec<Sym>,
    pub wire_segments: Vec<WireSegment>,
    pub net_labels: Vec<NetLabel>,
    pub junctions: Vec<Junction>,
    pub no_connects: Vec<NoConnect>,
    pub power_symbols: Vec<PowerSymbol>,
    pub text_items: Vec<TextItem>,
    pub bus_paths: Vec<BusPathProj>,
    pub bus_entries: Vec<BusEntryProj>,
    pub sheet_symbols: Vec<SheetSymbolProj>,
    pub hier_ports: Vec<HierPortProj>,
}

impl CanvasSnapshot {
    /// Geometric equality — used to skip storing no-op undo snapshots
    /// (gestures that start but change nothing).
    pub fn content_eq(&self, other: &Self) -> bool {
        self.symbols.len() == other.symbols.len()
            && self.wire_segments.len() == other.wire_segments.len()
            && self.net_labels.len() == other.net_labels.len()
            && self.junctions.len() == other.junctions.len()
            && self.no_connects.len() == other.no_connects.len()
            && self.power_symbols.len() == other.power_symbols.len()
            && self.text_items.len() == other.text_items.len()
            && self.bus_paths.len() == other.bus_paths.len()
            && self.bus_entries.len() == other.bus_entries.len()
            && self.symbols.iter().zip(&other.symbols).all(|(a, b)| {
                a.uid == b.uid
                    && a.ref_des == b.ref_des
                    && a.pos == b.pos
                    && a.rotation_deg == b.rotation_deg
                    && a.mirror == b.mirror
                    && a.value == b.value
                    && a.symbol_id == b.symbol_id
                    && a.fields == b.fields
            })
            && self
                .wire_segments
                .iter()
                .zip(&other.wire_segments)
                .all(|(a, b)| {
                    a.id == b.id
                        && a.start == b.start
                        && a.end == b.end
                        && a.net == b.net
                        && a.start_pin == b.start_pin
                        && a.end_pin == b.end_pin
                        && a.start_hier == b.start_hier
                        && a.end_hier == b.end_hier
                })
            && self.net_labels.iter().zip(&other.net_labels).all(|(a, b)| {
                a.id == b.id && a.name == b.name && a.pos == b.pos && a.kind == b.kind
            })
            && self
                .junctions
                .iter()
                .zip(&other.junctions)
                .all(|(a, b)| a.id == b.id && a.pos == b.pos)
            && self
                .no_connects
                .iter()
                .zip(&other.no_connects)
                .all(|(a, b)| a.id == b.id && a.pos == b.pos)
            && self
                .power_symbols
                .iter()
                .zip(&other.power_symbols)
                .all(|(a, b)| a.id == b.id && a.name == b.name && a.pos == b.pos)
            && self
                .text_items
                .iter()
                .zip(&other.text_items)
                .all(|(a, b)| a.id == b.id && a.text == b.text && a.pos == b.pos)
            && self.sheet_symbols.len() == other.sheet_symbols.len()
            && self.hier_ports.len() == other.hier_ports.len()
            && self
                .sheet_symbols
                .iter()
                .zip(&other.sheet_symbols)
                .all(|(a, b)| {
                    a.id == b.id
                        && a.pos == b.pos
                        && a.child_sheet_id == b.child_sheet_id
                        && a.pins.len() == b.pins.len()
                        && a.pins
                            .iter()
                            .zip(&b.pins)
                            .all(|(p, q)| p.id == q.id && p.name == q.name && p.offset == q.offset)
                })
            && self
                .hier_ports
                .iter()
                .zip(&other.hier_ports)
                .all(|(a, b)| a.id == b.id && a.name == b.name && a.pos == b.pos)
            // P5 buses: compare per item, not just by length — a same-count
            // rename, reroute or ripper move must register as a real change so
            // it is never mistaken for a no-op gesture and dropped from undo.
            && self.bus_paths.iter().zip(&other.bus_paths).all(|(a, b)| {
                a.id == b.id
                    && a.name == b.name
                    && a.edges.len() == b.edges.len()
                    && a.edges
                        .iter()
                        .zip(&b.edges)
                        .all(|(p, q)| p.id == q.id && p.start == q.start && p.end == q.end)
            })
            && self
                .bus_entries
                .iter()
                .zip(&other.bus_entries)
                .all(|(a, b)| {
                    a.id == b.id
                        && a.bus == b.bus
                        && a.member == b.member
                        && a.bus_point == b.bus_point
                        && a.wire_point == b.wire_point
                })
    }
}

pub fn symbol_pin_world(sym: &Sym, pin_name: &str) -> Pos2 {
    let local = symbol_pin_local_offset(sym, pin_name);
    sym.pos + sym_offset_to_world(local, sym.rotation_deg, sym.mirror)
}

pub fn symbol_pin_local_offset(sym: &Sym, pin_name: &str) -> Vec2 {
    if let Some((_, x, y)) = sym.pin_layout.iter().find(|(n, _, _)| n == pin_name) {
        return Vec2::new(*x, *y);
    }
    // No resolved layout (catalog miss): derive the same spread a placeholder
    // symbol would get, so a pin still has a unique, reachable position.
    placeholder_pin_layout(&sym.pins)
        .into_iter()
        .find(|(n, _, _)| n == pin_name)
        .map(|(_, x, y)| Vec2::new(x, y))
        .unwrap_or_else(|| Vec2::new(-pin_pitch_world(), 0.0))
}

/// Synthesize a pin layout for a symbol whose real geometry is unavailable.
///
/// Two pins must NEVER share an offset: coincident pins anchor wires inside
/// the body, stack their net labels on one point (shorting those nets), and
/// fire spurious ERC conflicts — tokito#319 (a diode's K and A both landed
/// left) and tokito#323 (a 16-pin USB-C receptacle replaced by a 2-pin part
/// piled seven labels on one coordinate). Conventional names keep their
/// expected side; the rest split first-half-left / second-half-right, and each
/// side staggers one grid per pin, centred on the body.
pub fn placeholder_pin_layout(pin_names: &[String]) -> Vec<(String, f32, f32)> {
    let n = pin_names.len();
    if n == 0 {
        return vec![];
    }
    let on_right = |index: usize, name: &str| -> bool {
        let lower = name.trim().to_ascii_lowercase();
        let named_right = matches!(
            lower.as_str(),
            "2" | "b" | "k" | "out" | "vout" | "sda" | "scl" | "tx" | "miso"
        ) || name.ends_with("_b");
        let named_left = matches!(lower.as_str(), "1" | "a" | "in" | "vin" | "rx" | "mosi")
            || name.ends_with("_a");
        named_right || (!named_left && index >= n.div_ceil(2))
    };

    let sides: Vec<bool> = pin_names
        .iter()
        .enumerate()
        .map(|(i, name)| on_right(i, name))
        .collect();
    let left_count = sides.iter().filter(|r| !**r).count();
    let right_count = n - left_count;

    let mut left_slot = 0usize;
    let mut right_slot = 0usize;
    let mut layout = Vec::with_capacity(n);
    for (name, right) in pin_names.iter().zip(sides.iter()) {
        let column_height = left_count.max(right_count);
        let (slot, count) = if *right {
            let s = right_slot;
            right_slot += 1;
            (s, right_count)
        } else {
            let s = left_slot;
            left_slot += 1;
            (s, left_count)
        };
        // Centre each side's column on the origin, in WHOLE grid steps.
        // Half-grid centring (odd pin counts) puts pins off the 40-unit grid,
        // where user-drawn wires cannot land on them.
        let y = (slot as f32 - (count.saturating_sub(1) / 2) as f32) * GRID_PX;
        // Push the column out far enough that every pin's exit stays
        // HORIZONTAL. `pin_exit_orientation` picks the dominant axis, so once a
        // column grows taller than the x offset (about 10 pins a side) the exit
        // flips vertical and the net stub — and its label — lands on the
        // neighbouring pin (tokito#331).
        // Integer centring leaves the lower half one slot taller, so the true
        // extent is ceil((n-1)/2), not floor.
        let last_slot = column_height.saturating_sub(1);
        let half_height = (last_slot - last_slot / 2) as f32 * GRID_PX;
        let x_magnitude = pin_pitch_world().max(half_height + GRID_PX);
        let x = if *right { x_magnitude } else { -x_magnitude };
        layout.push((name.clone(), x, y));
    }
    layout
}

#[derive(Default)]
pub struct Viewport {
    pub pan: Vec2,
    pub zoom: f32,
}

impl Viewport {
    pub fn world_to_screen(&self, origin: Pos2, w: Pos2) -> Pos2 {
        origin + self.pan + (w.to_vec2() * self.zoom)
    }
    pub fn screen_to_world(&self, origin: Pos2, s: Pos2) -> Pos2 {
        let v = (s - origin - self.pan) / self.zoom;
        Pos2::new(v.x, v.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;

    // tokito#319: pins with no resolved layout must never share a fallback
    // offset — a diode's K and A both fell to the same left slot, anchoring
    // wires inside the body and firing a spurious ERC pin conflict.
    #[test]
    fn fallback_pin_offsets_are_never_coincident() {
        let mk = |pins: Vec<&str>| Sym {
            uid: Uuid::new_v4(),
            ref_des: "D1".into(),
            part_id: None,
            pos: Pos2::new(0.0, 0.0),
            rotation_deg: 0.0,
            mirror: MirrorMode::None,
            pins: pins.into_iter().map(String::from).collect(),
            footprint_ref: None,
            symbol_id: None,
            pin_layout: vec![],
            pin_electrical: HashMap::new(),
            value: String::new(),
            fields: BTreeMap::new(),
        };
        for pins in [
            vec!["K", "A"],
            vec!["1", "2", "3"],
            vec!["IN", "OUT", "GND", "EN", "FB"],
        ] {
            let sym = mk(pins.clone());
            let mut seen: Vec<Pos2> = Vec::new();
            for pin in &sym.pins {
                let p = sym.pos + symbol_pin_local_offset(&sym, pin);
                assert!(
                    !seen.iter().any(|q| q.distance(p) < 1.0),
                    "pins {pins:?}: '{pin}' coincides with another fallback pin"
                );
                seen.push(p);
            }
        }
        // Anode/cathode keep their conventional sides.
        let diode = mk(vec!["K", "A"]);
        assert!(symbol_pin_local_offset(&diode, "A").x < 0.0, "anode left");
        assert!(
            symbol_pin_local_offset(&diode, "K").x > 0.0,
            "cathode right"
        );
    }

    #[test]
    fn sync_anchored_wire_endpoints_follows_symbol_move() {
        let mut sym = Sym {
            uid: Uuid::new_v4(),
            ref_des: "R1".into(),
            part_id: None,
            pos: Pos2::new(0.0, 0.0),
            rotation_deg: 0.0,
            mirror: MirrorMode::None,
            pins: vec!["1".into(), "2".into()],
            footprint_ref: None,
            symbol_id: Some("Device:R".into()),
            pin_layout: vec![
                ("1".into(), -pin_pitch_world(), 0.0),
                ("2".into(), pin_pitch_world(), 0.0),
            ],
            pin_electrical: HashMap::new(),
            value: "R".into(),
            fields: BTreeMap::new(),
        };
        let pin2 = symbol_pin_world(&sym, "2");
        let mut segments = vec![WireSegment {
            id: Uuid::new_v4(),
            start: Pos2::new(-pin_pitch_world(), 0.0),
            end: pin2,
            net_id: Uuid::new_v4(),
            net: "NET1".into(),
            start_pin: None,
            end_pin: Some(PinEndpoint::of(&sym, "2")),
            start_hier: None,
            end_hier: None,
        }];
        sym.pos = Pos2::new(200.0, 100.0);
        sync_anchored_wire_endpoints(&mut segments, &[sym.clone()]);
        let expected = symbol_pin_world(&sym, "2");
        assert!(
            segments[0].end.distance(expected) < 0.01,
            "end should follow pin after move"
        );
    }

    #[test]
    fn mirror_then_rotate_matches_document_transform() {
        // Pin at (+x, +y); mirror Y negates x, then rotate 90° CW maps (x,y)→(−y,x).
        let v = Vec2::new(80.0, 40.0);
        let out = sym_offset_to_world(v, 90.0, MirrorMode::Y);
        assert_eq!(out, Vec2::new(-40.0, -80.0));
        let out_x = sym_offset_to_world(v, 0.0, MirrorMode::X);
        assert_eq!(out_x, Vec2::new(80.0, -40.0));
    }

    #[test]
    fn rotation_keeps_grid_exact_offsets() {
        let v = Vec2::new(120.0, -40.0);
        for rot in [0.0, 90.0, 180.0, 270.0] {
            let out = rotate_offset_90(v, rot);
            assert_eq!(out.x.fract(), 0.0);
            assert_eq!(out.y.fract(), 0.0);
        }
    }

    #[test]
    fn pin_metadata_rejects_empty_and_duplicate_numbers() {
        let mut sym = Sym::new_placed(
            "U1".into(),
            Some("MCU:Example".into()),
            "Example".into(),
            Pos2::ZERO,
            vec!["1".into(), "2".into()],
            vec![("1".into(), -40.0, 0.0), ("2".into(), 40.0, 0.0)],
        );

        assert!(sym.set_pin_metadata("1", "", "VIN").is_err());
        assert!(sym.set_pin_metadata("1", "2", "VIN").is_err());
        assert!(sym.set_pin_metadata("1", "A1", "VIN").is_ok());
        assert_eq!(sym.pin_number("1"), "A1");
        assert_eq!(sym.pin_display_name("1"), "VIN");
    }
}

#[cfg(test)]
mod placeholder_tests {
    use super::*;

    // tokito#323: a placeholder built from the pins a design actually wires
    // must give every pin its own reachable position. Coincident pins are what
    // piled 7 net labels + 4 GND symbols onto one coordinate, shorting
    // VBUS/CC1/CC2/SHIELD to GND.
    #[test]
    fn placeholder_pins_are_distinct_for_a_usb_c_receptacle() {
        let names: Vec<String> = [
            "VBUS", "GND", "CC1", "CC2", "DP", "DM", "SBU1", "SBU2", "SHIELD", "A4", "A9", "B4",
            "B5", "A6", "A7", "B6",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        let layout = placeholder_pin_layout(&names);
        assert_eq!(layout.len(), names.len(), "every pin is laid out");

        let mut seen: Vec<(f32, f32)> = Vec::new();
        for (name, x, y) in &layout {
            assert!(
                !seen
                    .iter()
                    .any(|(sx, sy)| (sx - x).abs() < 1.0 && (sy - y).abs() < 1.0),
                "pin '{name}' coincides with another pin"
            );
            seen.push((*x, *y));
        }
        // Split across both sides rather than stacked on one.
        assert!(
            layout.iter().any(|(_, x, _)| *x < 0.0) && layout.iter().any(|(_, x, _)| *x > 0.0),
            "pins use both sides of the body"
        );
    }

    // tokito#331: a tall placeholder must keep every pin's exit horizontal.
    // `pin_exit_orientation` picks the dominant axis, so once a column is
    // taller than the x offset the exit flips vertical and the net stub — with
    // its label — lands on the neighbouring pin.
    #[test]
    fn tall_placeholders_keep_pin_exits_horizontal() {
        for n in [20usize, 24, 32, 48, 64] {
            let names: Vec<String> = (0..n).map(|i| format!("P{i}")).collect();
            let layout = placeholder_pin_layout(&names);
            for (name, x, y) in &layout {
                assert!(
                    x.abs() > y.abs(),
                    "n={n}: pin {name} at ({x},{y}) would exit vertically"
                );
            }
        }
    }

    #[test]
    fn placeholder_handles_one_pin_and_empty() {
        assert!(placeholder_pin_layout(&[]).is_empty());
        let one = placeholder_pin_layout(&["A".to_string()]);
        assert_eq!(one.len(), 1);
    }
}
