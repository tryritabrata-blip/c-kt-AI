//! Schematic editor state: geometry, selection, undo, and viewport.

use egui::{Pos2, Rect, Vec2};
use std::collections::{BTreeMap, HashMap, HashSet};
use tokito::models::PageSize;
use uuid::Uuid;

use crate::canvas::{
    display_pins_for_symbol, junction_at_wire_crossing, snap_world_pos, symbol_pin_world,
    BusEdgeProj, BusEntryProj, BusPathProj, CanvasSnapshot, HierPortProj, Junction, NetLabel,
    NoConnect, PinEndpoint, PowerSymbol, SheetSymbolProj, Sym, TextItem, Viewport, WireSegment,
    GRID_PX, PIN_ATTACH_RADIUS, VERTEX_JOIN_EPS,
};

use super::core_runtime::EditorCore;
use super::geometry::paste_nudge;
use super::tools::CanvasTool;

/// In-memory clipboard for canvas copy/cut/paste.
///
/// Carries the full typed set of selected objects — symbols, wires, and every
/// annotation kind (net labels, power symbols, junctions, no-connects, text,
/// buses + rippers) — so copy/cut/paste and duplicate round-trip losslessly
/// (plan §3, §7 P3). Paste mints fresh ids for every object, so deleting the
/// original never disturbs the copy and vice-versa.
#[derive(Clone, Default)]
pub struct CanvasClipboard {
    pub symbols: Vec<Sym>,
    pub wire_segments: Vec<WireSegment>,
    pub net_labels: Vec<NetLabel>,
    pub junctions: Vec<Junction>,
    pub no_connects: Vec<NoConnect>,
    pub power_symbols: Vec<PowerSymbol>,
    pub text_items: Vec<TextItem>,
    /// P5 buses: copied bus paths (fresh ids minted at paste).
    pub bus_paths: Vec<BusPathProj>,
    /// P5 buses: copied rippers. A ripper whose bus is not also in the clipboard
    /// is dropped at paste — a ripper without its bus is not representable
    /// (core `BusEntryMissingBus`).
    pub bus_entries: Vec<BusEntryProj>,
}

impl CanvasClipboard {
    fn is_empty(&self) -> bool {
        self.symbols.is_empty()
            && self.wire_segments.is_empty()
            && self.net_labels.is_empty()
            && self.junctions.is_empty()
            && self.no_connects.is_empty()
            && self.power_symbols.is_empty()
            && self.text_items.is_empty()
            && self.bus_paths.is_empty()
            && self.bus_entries.is_empty()
    }
}

/// Pending symbol placement from library / parts catalog.
#[derive(Clone)]
pub struct PlaceSymbolRequest {
    pub prefix: String,
    pub part_id: Option<Uuid>,
    pub symbol_id: Option<String>,
    pub pin_layout: Vec<(String, f32, f32)>,
    /// Per-pin electrical type from the catalog. Keyed by the same
    /// string used in `pin_layout` (pin number when unnamed, otherwise
    /// pin name). Populated by callers from
    /// `BaseSymbolLibrary::pin_electrical_for` at arm time so ERC
    /// classifies pins correctly on the very first placement.
    pub pin_electrical: Vec<(String, tokito::models::ElectricalPinType)>,
    pub default_value: String,
    pub footprint_ref: Option<String>,
    pub fields: BTreeMap<String, String>,
}

impl PlaceSymbolRequest {
    /// Materialize the exact document symbol used by pointer placement.
    /// Kept deterministic so the complete placement contract can be tested
    /// without synthesizing egui input.
    pub fn instantiate(&self, uid: Uuid, ref_des: String, world: Pos2) -> Sym {
        let pins = if self.pin_layout.is_empty() {
            vec!["1".to_string(), "2".to_string()]
        } else {
            self.pin_layout
                .iter()
                .map(|(name, _, _)| name.clone())
                .collect()
        };
        let mut symbol = Sym {
            uid,
            ref_des,
            part_id: self.part_id,
            pos: world,
            rotation_deg: 0.0,
            mirror: tokito::models::MirrorMode::None,
            pins,
            footprint_ref: self.footprint_ref.clone(),
            symbol_id: self.symbol_id.clone(),
            pin_layout: self.pin_layout.clone(),
            pin_electrical: self.pin_electrical.iter().cloned().collect(),
            value: self.default_value.clone(),
            fields: self.fields.clone(),
        };
        crate::canvas::snap_symbol_pins_to_grid(&mut symbol);
        symbol
    }
}

/// P5 buses: an open ripper member-picker. Built when the bus tool clicks an
/// existing bus edge; the app renders a modal of `members` and calls
/// `place_ripper` with the chosen one.
#[derive(Clone, Debug)]
pub struct PendingRipper {
    pub bus_id: Uuid,
    pub bus_name: String,
    pub bus_point: Pos2,
    /// Perpendicular offset (one grid) from `bus_point` to the wire point.
    pub wire_offset: Vec2,
    pub members: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnnotationDragTarget {
    NetLabel(usize),
    Junction(usize),
    NoConnect(usize),
    PowerSymbol(usize),
    TextItem(usize),
}

#[derive(Clone)]
struct AnnotationMoveAttachment {
    target: AnnotationDragTarget,
    attach_points: Vec<Pos2>,
}

/// The set of moved annotation terminals plus the wire-endpoint positions that
/// were attached to each one before the drag. Captured cheaply at gesture start
/// (no geometry snapshot); the incident wires are rerouted through the core
/// engine once, at release (plan §3/§8 settle-at-commit).
#[derive(Clone)]
struct AnnotationMoveSnapshot {
    attachments: Vec<AnnotationMoveAttachment>,
}

pub struct SchematicEditor {
    /// Canonical persistent document, transactional history, and immutable
    /// connectivity. The vectors below are the active-sheet render projection.
    pub core: EditorCore,
    pub viewport: Viewport,
    pub symbols: Vec<Sym>,
    pub wire_segments: Vec<WireSegment>,
    pub net_labels: Vec<NetLabel>,
    pub junctions: Vec<Junction>,
    pub no_connects: Vec<NoConnect>,
    pub power_symbols: Vec<PowerSymbol>,
    pub text_items: Vec<TextItem>,
    /// P5 buses: real routed buses on the active sheet (projection of the core
    /// `bus_paths`).
    pub bus_paths: Vec<BusPathProj>,
    /// P5 buses: bus rippers on the active sheet (projection of `bus_entries`).
    pub bus_entries: Vec<BusEntryProj>,
    /// P5 buses: in-progress bus-tool chain corner points (orthogonalized, grid
    /// snapped). Empty when no bus is being drawn. Mirrors the wire-tool chain.
    pub bus_chain_points: Vec<Pos2>,
    /// P5 buses: the canonical `BusName` string the in-progress chain will commit
    /// as. Set from the sidebar Net field (parsed) when the chain starts.
    pub bus_chain_name: Option<String>,
    /// P5 buses: last delete refusal (a bus still tapped by a ripper, or a ripper
    /// still wired) for the app to surface as a warning toast. Taken once.
    pub bus_delete_refusal: Option<String>,
    /// P5 buses: rippers skipped by the last paste/duplicate because their bus
    /// was not part of the copied selection, for the app to surface as a
    /// warning toast. Taken once.
    pub paste_ripper_skips: usize,
    /// P5 buses: an open ripper member-picker (set when the bus tool clicks an
    /// existing bus edge). The app renders a modal from this and calls
    /// `place_ripper` on the chosen member.
    pub pending_ripper: Option<PendingRipper>,
    /// P4 hierarchy: parent-side sheet-symbol instances on the active sheet.
    pub sheet_symbols: Vec<SheetSymbolProj>,
    /// P4 hierarchy: child-side hierarchical ports on the active sheet.
    pub hier_ports: Vec<HierPortProj>,

    pub sheets: Vec<SheetInfo>,
    pub active_sheet_id: String,

    /// ERC markers rendered on canvas (from last save / run).
    pub erc_markers: Vec<ErcMarkerOnCanvas>,
    /// Last connectivity rebuild: pin → net id (for live ERC).
    pub connectivity_pin_net: HashMap<(String, String), Uuid>,
    pub connectivity_net_names: HashMap<Uuid, String>,

    pub selected_syms: HashSet<String>,
    pub selected_segments: HashSet<Uuid>,
    pub selected_net_labels: HashSet<usize>,
    pub selected_junctions: HashSet<usize>,
    pub selected_no_connects: HashSet<usize>,
    pub selected_power_symbols: HashSet<usize>,
    pub selected_text_items: HashSet<usize>,
    /// P5 buses: selected bus paths (by projection index).
    pub selected_bus_paths: HashSet<usize>,
    /// P5 buses: selected bus rippers (by projection index).
    pub selected_bus_entries: HashSet<usize>,
    pub selected_erc_markers: HashSet<usize>,
    pub selected_sheet_symbols: HashSet<usize>,
    pub selected_hier_ports: HashSet<usize>,
    pub selected_net_label: Option<usize>,
    pub selected_junction: Option<usize>,
    pub selected_no_connect: Option<usize>,
    pub selected_power_symbol: Option<usize>,
    pub selected_text_item: Option<usize>,
    pub selected_bus_path: Option<usize>,
    pub selected_bus_entry: Option<usize>,
    pub selected_erc_marker: Option<usize>,
    pub selected_sheet_symbol: Option<usize>,
    pub selected_hier_port: Option<usize>,

    /// Primary selection for inspector (last clicked).
    pub selected_sym: Option<String>,
    pub selected_segment: Option<Uuid>,

    pub dragging_sym: Option<String>,
    symbol_drag_moved_refs: Option<HashSet<String>>,
    annotation_move_snapshot: Option<AnnotationMoveSnapshot>,
    /// Index of the wire segment currently being nudged (core `MoveWireEdge`).
    pub dragging_segment: Option<usize>,
    pub dragging_annotation: Option<AnnotationDragTarget>,
    /// P4: index of the sheet symbol / hierarchical port being dragged.
    pub dragging_sheet_symbol: Option<usize>,
    pub dragging_hier_port: Option<usize>,
    /// P5 buses: the ripper (projection index) currently being dragged.
    pub dragging_ripper: Option<usize>,
    pub wire_drag_from: Option<PinEndpoint>,
    pub wire_chain_last: Option<Pos2>,
    /// Net name inherited from a first-class named terminal, such as GND/VCC or a net label.
    pub wire_chain_net_hint: Option<String>,
    /// P4: hier anchor to stamp on the first segment when a wire chain starts on a
    /// sheet-symbol pin or hierarchical port (applied at chain commit).
    pub wire_chain_start_hier: Option<crate::canvas::HierAnchorRef>,
    /// `wire_segments.len()` when the current wire chain started (in-progress clicks).
    pub wire_chain_segment_start: Option<usize>,

    /// Orthogonal drag-preview overlay (plan §3, P2). While a symbol drag is in
    /// flight the affected wires are rubber-banded by the core `preview_move`
    /// projection and rendered from these world-space polylines; the underlying
    /// `wire_segments` whose ids are in `drag_preview_suppressed` are hidden so
    /// the canvas shows exactly one route per affected path. Zero document
    /// mutation happens mid-gesture (plan §2.2 / §2.7); both are cleared at
    /// release before the single committing transaction re-projects.
    pub drag_preview_routes: Vec<Vec<Pos2>>,
    pub drag_preview_suppressed: std::collections::BTreeSet<Uuid>,

    pub box_select_start: Option<Pos2>,
    pub box_select_current: Option<Pos2>,

    pub tool: CanvasTool,
    pub show_grid: bool,
    pub snap_enabled: bool,
    pub new_wire_net: String,
    pub label_kind: tokito::models::NetLabelKind,
    /// P4: direction applied to the next placed hierarchical port / sheet pin.
    pub port_direction: tokito::models::PortDirection,
    /// P4: set when the user double-clicks a sheet symbol; the App consumes it to
    /// navigate into the child sheet (`switch_active_sheet`) after rendering.
    pub pending_navigate_to_sheet: Option<String>,
    /// P4: when set (via the design manager), the next canvas click places a
    /// sheet symbol referencing this child sheet on the active sheet.
    pub place_sheet_symbol_child: Option<String>,
    pub hovered_sym: Option<String>,
    pub pending_zoom_fit: bool,
    /// A world-space rect to frame (center + zoom to a legible scale) on the
    /// next render. Used by ERC-navigate to focus the offending item rather than
    /// zoom-to-fit the whole sheet (plan §7 P3).
    pub pending_zoom_frame: Option<Rect>,
    pub screen_rect: Option<Rect>,
    pub cursor_world: Option<Pos2>,
    pub erc_marker_index: Option<usize>,
    pub place_request: Option<PlaceSymbolRequest>,
    pub selection_filter: SelectionFilter,

    /// Set each frame when the schematic canvas panel has keyboard focus.
    pub canvas_has_focus: bool,
    pub clipboard: Option<CanvasClipboard>,

    /// docs/AI_ROADMAP.md §B — canvas ghost overlay for the chat
    /// suggestion-card hover state. The chat surface sets this when the
    /// user hovers an op row; the render pass paints a translucent
    /// rectangle + label at the affected world position to communicate
    /// "this op touches *here*". Cleared when hover leaves the card.
    pub ghost_overlay: Option<GhostOverlay>,

    /// Projection captured at gesture start. It is never persistence truth.
    pending_edit_snapshot: Option<CanvasSnapshot>,
    /// Projection as of the last core re-projection. When a following
    /// `commit_projection` finds the projection unchanged against this, it is a
    /// no-op (the geometry was already published by a self-committing gesture),
    /// so a symbol-transform gesture stays exactly one undo step.
    core_synced_snapshot: Option<CanvasSnapshot>,
    /// Most recent canonical publication failure, retained for actionable UX.
    last_core_error: Option<String>,
}

/// Immutable active-sheet view consumed by rendering and hit testing. It is a
/// projection of `EditorCore`, never an independently persisted model.
#[derive(Clone, Copy)]
pub struct EditorProjection<'a> {
    pub symbols: &'a [Sym],
    pub wire_segments: &'a [WireSegment],
    pub net_labels: &'a [NetLabel],
    pub junctions: &'a [Junction],
    pub no_connects: &'a [NoConnect],
    pub power_symbols: &'a [PowerSymbol],
    pub text_items: &'a [TextItem],
    pub sheet_symbols: &'a [SheetSymbolProj],
    pub hier_ports: &'a [HierPortProj],
}

/// docs/AI_ROADMAP.md §B — minimal ghost-preview shape. The render pass
/// paints `world_pos` as a translucent rectangle in `kind`-colored ink with
/// `label` next to it; full dashed-glyph rendering for Add/Move is a
/// follow-up once the V1 hover affordance proves itself.
#[derive(Clone, Debug)]
pub struct GhostOverlay {
    pub world_pos: egui::Pos2,
    pub label: String,
    pub kind: GhostKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GhostKind {
    /// New instance / new BOM line being proposed.
    Add,
    /// Existing instance / line being removed.
    Remove,
    /// Move / rotate / swap of an existing instance.
    Modify,
    /// Connect / disconnect / rename of an existing net.
    Net,
}

#[derive(Clone)]
pub struct SheetInfo {
    pub id: String,
    pub name: String,
    pub page_size: PageSize,
    pub grid: f64,
    pub title_block: BTreeMap<String, String>,
}

impl SheetInfo {
    pub fn from_document(sheet: &tokito::models::SchematicSheet) -> Self {
        Self {
            id: sheet.id.clone(),
            name: sheet.name.clone(),
            page_size: sheet.page_size.clone(),
            grid: sheet.grid,
            title_block: sheet.title_block.clone(),
        }
    }

    pub fn root() -> Self {
        Self::from_document(&tokito::models::SchematicSheet::default_root())
    }

    pub fn new_named(id: impl Into<String>, name: impl Into<String>, page_size: PageSize) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            page_size,
            grid: 40.0,
            title_block: BTreeMap::new(),
        }
    }

    pub fn with_title_block(mut self, title_block: BTreeMap<String, String>) -> Self {
        self.title_block = title_block;
        self
    }
}

#[derive(Clone)]
pub struct ErcMarkerOnCanvas {
    pub code: String,
    pub message: String,
    pub severity: String,
    pub position: Pos2,
    pub instance_ref: Option<String>,
    pub net_name: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionFilter {
    #[default]
    All,
    Symbols,
    Wires,
    Labels,
    Annotations,
}

impl SelectionFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Symbols => "Symbols",
            Self::Wires => "Wires",
            Self::Labels => "Labels",
            Self::Annotations => "Annotations",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::All => Self::Symbols,
            Self::Symbols => Self::Wires,
            Self::Wires => Self::Labels,
            Self::Labels => Self::Annotations,
            Self::Annotations => Self::All,
        }
    }

    pub fn allows_symbols(self) -> bool {
        matches!(self, Self::All | Self::Symbols)
    }

    pub fn allows_wires(self) -> bool {
        matches!(self, Self::All | Self::Wires)
    }

    pub fn allows_labels(self) -> bool {
        matches!(self, Self::All | Self::Labels)
    }

    pub fn allows_annotations(self) -> bool {
        matches!(self, Self::All | Self::Annotations)
    }
}

fn selected_index_count<T: Eq + std::hash::Hash + Copy>(
    indices: &HashSet<T>,
    primary: Option<T>,
) -> usize {
    indices.len() + usize::from(primary.is_some_and(|i| !indices.contains(&i)))
}

fn selected_indices<T: Eq + std::hash::Hash + Copy>(
    indices: &HashSet<T>,
    primary: Option<T>,
) -> HashSet<T> {
    let mut out = indices.clone();
    if let Some(i) = primary {
        out.insert(i);
    }
    out
}

/// Clone the index-selected items (multi-select set plus the primary index) in
/// stable ascending order, for the clipboard.
fn collect_selected<T: Clone>(
    items: &[T],
    indices: &HashSet<usize>,
    primary: Option<usize>,
) -> Vec<T> {
    let mut chosen: Vec<usize> = selected_indices(indices, primary).into_iter().collect();
    chosen.sort_unstable();
    chosen
        .into_iter()
        .filter_map(|i| items.get(i).cloned())
        .collect()
}

fn remove_indices<T>(items: &mut Vec<T>, indices: &HashSet<usize>) {
    if indices.is_empty() {
        return;
    }
    let mut i = 0usize;
    items.retain(|_| {
        let keep = !indices.contains(&i);
        i += 1;
        keep
    });
}

/// Clamp `p` onto the orthogonal segment `a`-`b` (world space).
fn project_point_onto_orthogonal(p: Pos2, a: Pos2, b: Pos2) -> Pos2 {
    if (a.x - b.x).abs() <= 0.5 {
        Pos2::new(a.x, p.y.clamp(a.y.min(b.y), a.y.max(b.y)))
    } else if (a.y - b.y).abs() <= 0.5 {
        Pos2::new(p.x.clamp(a.x.min(b.x), a.x.max(b.x)), a.y)
    } else {
        p
    }
}

/// A grid-snapped `Pos2` to an integer core `Point`.
fn world_point(p: Pos2) -> tokito_schematic_core::Point {
    tokito_schematic_core::Point::new(p.x.round() as i64, p.y.round() as i64)
}

/// Whether `p` lies on the orthogonal segment `a`-`b` (with a small tolerance).
fn point_on_segment(p: Pos2, a: Pos2, b: Pos2) -> bool {
    let eps = 0.6;
    if (a.x - b.x).abs() <= eps {
        (p.x - a.x).abs() <= eps && p.y >= a.y.min(b.y) - eps && p.y <= a.y.max(b.y) + eps
    } else if (a.y - b.y).abs() <= eps {
        (p.y - a.y).abs() <= eps && p.x >= a.x.min(b.x) - eps && p.x <= a.x.max(b.x) + eps
    } else {
        false
    }
}

fn nearest_point_on_wire_segment(seg: &WireSegment, point: Pos2) -> Pos2 {
    let min_x = seg.start.x.min(seg.end.x);
    let max_x = seg.start.x.max(seg.end.x);
    let min_y = seg.start.y.min(seg.end.y);
    let max_y = seg.start.y.max(seg.end.y);
    if (seg.start.x - seg.end.x).abs() <= 0.5 {
        snap_world_pos(Pos2::new(seg.start.x, point.y.clamp(min_y, max_y)))
    } else if (seg.start.y - seg.end.y).abs() <= 0.5 {
        snap_world_pos(Pos2::new(point.x.clamp(min_x, max_x), seg.start.y))
    } else {
        snap_world_pos(point)
    }
}

impl Default for SchematicEditor {
    fn default() -> Self {
        Self {
            core: EditorCore::default(),
            viewport: Viewport {
                pan: egui::Vec2::new(40.0, 40.0),
                zoom: 1.0,
            },
            symbols: vec![],
            wire_segments: vec![],
            net_labels: vec![],
            junctions: vec![],
            no_connects: vec![],
            power_symbols: vec![],
            text_items: vec![],
            bus_paths: vec![],
            bus_entries: vec![],
            bus_chain_points: vec![],
            bus_chain_name: None,
            bus_delete_refusal: None,
            paste_ripper_skips: 0,
            pending_ripper: None,
            sheet_symbols: vec![],
            hier_ports: vec![],
            sheets: vec![SheetInfo::root()],
            active_sheet_id: tokito::models::DEFAULT_SHEET_ID.to_string(),
            erc_markers: vec![],
            connectivity_pin_net: HashMap::new(),
            connectivity_net_names: HashMap::new(),
            selected_syms: HashSet::new(),
            selected_segments: HashSet::new(),
            selected_net_labels: HashSet::new(),
            selected_junctions: HashSet::new(),
            selected_no_connects: HashSet::new(),
            selected_power_symbols: HashSet::new(),
            selected_text_items: HashSet::new(),
            selected_bus_paths: HashSet::new(),
            selected_bus_entries: HashSet::new(),
            selected_erc_markers: HashSet::new(),
            selected_sheet_symbols: HashSet::new(),
            selected_hier_ports: HashSet::new(),
            selected_net_label: None,
            selected_junction: None,
            selected_no_connect: None,
            selected_power_symbol: None,
            selected_text_item: None,
            selected_bus_path: None,
            selected_bus_entry: None,
            selected_erc_marker: None,
            selected_sheet_symbol: None,
            selected_hier_port: None,
            selected_sym: None,
            selected_segment: None,
            dragging_sym: None,
            symbol_drag_moved_refs: None,
            annotation_move_snapshot: None,
            dragging_segment: None,
            dragging_annotation: None,
            wire_drag_from: None,
            dragging_sheet_symbol: None,
            dragging_hier_port: None,
            dragging_ripper: None,
            wire_chain_last: None,
            wire_chain_start_hier: None,
            wire_chain_net_hint: None,
            wire_chain_segment_start: None,
            drag_preview_routes: Vec::new(),
            drag_preview_suppressed: std::collections::BTreeSet::new(),
            box_select_start: None,
            box_select_current: None,
            tool: CanvasTool::default(),
            show_grid: true,
            snap_enabled: true,
            new_wire_net: DEFAULT_NET_NAME.to_string(),
            label_kind: tokito::models::NetLabelKind::Local,
            port_direction: tokito::models::PortDirection::Bidirectional,
            pending_navigate_to_sheet: None,
            place_sheet_symbol_child: None,
            hovered_sym: None,
            pending_zoom_fit: true,
            pending_zoom_frame: None,
            screen_rect: None,
            cursor_world: None,
            erc_marker_index: None,
            place_request: None,
            selection_filter: SelectionFilter::default(),
            canvas_has_focus: false,
            clipboard: None,
            ghost_overlay: None,
            pending_edit_snapshot: None,
            core_synced_snapshot: None,
            last_core_error: None,
        }
    }
}

impl SchematicEditor {
    /// Drop every piece of per-design state before another design is loaded.
    ///
    /// Rebuilt from `Default` so a field added later is reset automatically,
    /// and only genuine cross-design *preferences* (grid, snap, active tool,
    /// selection filter, annotation defaults) are carried over. A
    /// hand-maintained clear list is precisely what let one design's canonical
    /// `core` document survive into the next: `commit_projection` exports the
    /// stale core and flushes the new sheet onto it, so the previous design's
    /// sheets, buses, and hierarchy got written into the design that replaced
    /// it (tokito#327). Callers must run this on EVERY open path, before
    /// either the stored-document or legacy-view branch.
    pub fn reset_for_design_open(&mut self) {
        let show_grid = self.show_grid;
        let snap_enabled = self.snap_enabled;
        let tool = self.tool;
        let selection_filter = self.selection_filter;
        let label_kind = self.label_kind;
        let port_direction = self.port_direction;

        *self = Self::default();

        self.show_grid = show_grid;
        self.snap_enabled = snap_enabled;
        self.tool = tool;
        self.selection_filter = selection_filter;
        self.label_kind = label_kind;
        self.port_direction = port_direction;
    }
}

/// A signal net whose pin bounding-box spans more than this many grids is
/// connected by net label instead of drawn wires (#160 Phase 1) — a genuinely
/// sheet-crossing net drawn as copper is spaghetti.
///
/// Derived from the auto-layout's own column gap rather than picked
/// independently: the layout places connected parts one column apart, so a
/// fixed 8-grid budget was smaller than a SINGLE column step once a symbol's
/// body was included (a 16-pin USB-C receptacle is ~10 grids wide on its own).
/// Every multi-part net therefore became labels and the schematic came out
/// with no drawn connections at all. Three columns keeps neighbourly nets as
/// real wires while still labelling the long hauls. Routing them is safe now
/// that the core A* router avoids symbol bodies — the tangle this threshold
/// was written to prevent was a property of the deleted native geometry layer.
const FAR_NET_SPAN_GRIDS: f32 = super::layout_cleanup::GRAPH_COLUMN_GAP_GRIDS * 4.0;
const NAMED_TERMINAL_ATTACH_RADIUS: f32 = GRID_PX;
/// Pin is close enough to a named terminal to route directly (no exit stub).
const PIN_TO_TERMINAL_DIRECT_SPAN: f32 = GRID_PX * 1.5;
/// Segment count above which a same-net path is treated as bend-heavy spaghetti.
const BEND_HEAVY_SEG_THRESHOLD: usize = 4;
const DEFAULT_NET_NAME: &str = "NET";

fn looks_like_power_net(name: &str) -> bool {
    let n = name.trim().to_ascii_uppercase();
    n == "VCC"
        || n == "VDD"
        || n == "VEE"
        || n == "VSS"
        || n == "GND"
        || n == "GROUND"
        || n.starts_with('+')
        || n.starts_with('-')
        || n.ends_with("V")
}

/// Cardinal core `Orientation` for a native world-space direction vector. Native
/// world y increases downward, matching core's convention (Up = -y, Down = +y).
fn core_dir_to_v2(d: tokito_schematic_core::PortDirection) -> tokito::models::PortDirection {
    use tokito::models::PortDirection as V;
    use tokito_schematic_core::PortDirection as C;
    match d {
        C::Input => V::Input,
        C::Output => V::Output,
        C::Bidirectional => V::Bidirectional,
        C::Passive => V::Passive,
    }
}

fn vec2_to_orientation(v: Vec2) -> tokito_schematic_core::Orientation {
    use tokito_schematic_core::Orientation;
    if v.x.abs() >= v.y.abs() {
        if v.x >= 0.0 {
            Orientation::Right
        } else {
            Orientation::Left
        }
    } else if v.y >= 0.0 {
        Orientation::Down
    } else {
        Orientation::Up
    }
}

/// Cardinal native world-space unit vector for a core `Orientation` (native
/// world y increases downward, matching core: Up = -y, Down = +y).
fn orientation_to_vec2(o: tokito_schematic_core::Orientation) -> Vec2 {
    use tokito_schematic_core::Orientation;
    match o {
        Orientation::Right => Vec2::new(1.0, 0.0),
        Orientation::Left => Vec2::new(-1.0, 0.0),
        Orientation::Down => Vec2::new(0.0, 1.0),
        Orientation::Up => Vec2::new(0.0, -1.0),
    }
}

fn terminal_net_matches(segment_net: &str, terminal_net: &str) -> bool {
    let segment_net = segment_net.trim();
    let terminal_net = terminal_net.trim();
    segment_net.is_empty()
        || terminal_net.is_empty()
        || segment_net.eq_ignore_ascii_case(terminal_net)
}

impl SchematicEditor {
    pub fn projection(&self) -> EditorProjection<'_> {
        EditorProjection {
            symbols: &self.symbols,
            wire_segments: &self.wire_segments,
            net_labels: &self.net_labels,
            junctions: &self.junctions,
            no_connects: &self.no_connects,
            power_symbols: &self.power_symbols,
            text_items: &self.text_items,
            sheet_symbols: &self.sheet_symbols,
            hier_ports: &self.hier_ports,
        }
    }

    pub fn select_tool(&mut self, tool: CanvasTool) {
        match tool {
            CanvasTool::NetLabel => {
                self.label_kind = tokito::models::NetLabelKind::Local;
                if self.new_wire_net.trim().is_empty() || looks_like_power_net(&self.new_wire_net) {
                    self.new_wire_net = DEFAULT_NET_NAME.to_string();
                }
            }
            CanvasTool::SheetPort => {
                if self.new_wire_net.trim().is_empty() || looks_like_power_net(&self.new_wire_net) {
                    self.new_wire_net = DEFAULT_NET_NAME.to_string();
                }
            }
            CanvasTool::Power => {
                self.new_wire_net = "VCC".to_string();
            }
            _ => {}
        }
        self.tool = tool;
    }

    pub fn snapshot(&self) -> CanvasSnapshot {
        CanvasSnapshot {
            symbols: self.symbols.clone(),
            wire_segments: self.wire_segments.clone(),
            net_labels: self.net_labels.clone(),
            junctions: self.junctions.clone(),
            no_connects: self.no_connects.clone(),
            power_symbols: self.power_symbols.clone(),
            text_items: self.text_items.clone(),
            bus_paths: self.bus_paths.clone(),
            bus_entries: self.bus_entries.clone(),
            sheet_symbols: self.sheet_symbols.clone(),
            hier_ports: self.hier_ports.clone(),
        }
    }

    pub fn restore_snapshot(&mut self, snap: CanvasSnapshot) {
        self.symbols = snap.symbols;
        self.wire_segments = snap.wire_segments;
        self.net_labels = snap.net_labels;
        self.junctions = snap.junctions;
        self.no_connects = snap.no_connects;
        self.power_symbols = snap.power_symbols;
        self.text_items = snap.text_items;
        self.bus_paths = snap.bus_paths;
        self.bus_entries = snap.bus_entries;
        self.sheet_symbols = snap.sheet_symbols;
        self.hier_ports = snap.hier_ports;
    }

    pub fn before_edit(&mut self) {
        if self.pending_edit_snapshot.is_none() {
            self.pending_edit_snapshot = Some(self.snapshot());
        }
    }

    pub fn discard_last_undo_snapshot_if(&mut self, snap: &CanvasSnapshot) {
        if self
            .pending_edit_snapshot
            .as_ref()
            .is_some_and(|pending| pending.content_eq(snap))
        {
            self.pending_edit_snapshot = None;
        }
    }

    pub fn undo(&mut self) {
        self.pending_edit_snapshot = None;
        if self.core.undo().is_ok() {
            self.restore_projection_from_core();
        }
    }

    pub fn redo(&mut self) {
        self.pending_edit_snapshot = None;
        if self.core.redo().is_ok() {
            self.restore_projection_from_core();
        }
    }

    /// Publish the active render projection through the canonical command
    /// stack. On adapter/validation failure, roll the projection back to the
    /// last valid core revision.
    pub fn commit_projection(&mut self) -> bool {
        self.commit_projection_with_mode(true)
    }

    /// Publish the active canvas without re-hydrating wire geometry from core.
    /// Use after rubber-band symbol drags where the editor already holds the
    /// repaired route and a core round-trip can drop pin anchors.
    pub fn commit_projection_in_place(&mut self) -> bool {
        self.commit_projection_with_mode(false)
    }

    fn commit_projection_with_mode(&mut self, reload_from_core: bool) -> bool {
        // A self-committing symbol gesture already published its geometry and
        // re-projected. If nothing has changed since, this commit is a no-op —
        // publishing again would add a spurious second undo step (plan §3: one
        // gesture is one transaction).
        if let Some(synced) = self.core_synced_snapshot.clone() {
            if self.snapshot().content_eq(&synced) {
                self.pending_edit_snapshot = None;
                self.last_core_error = None;
                return true;
            }
        }
        let stable_selection = self.stable_selection();
        let mut staged = match self.core.export_v2() {
            Ok(document) => document,
            Err(error) => {
                let message = format!("could not export the canonical schematic: {error}");
                tracing::error!(%error, "could not stage schematic projection");
                self.last_core_error = Some(message);
                self.pending_edit_snapshot = None;
                self.restore_projection_from_core();
                return false;
            }
        };
        super::sheets::flush_projection_to_v2(self, &mut staged, &HashMap::new());
        match self.core.commit_v2(&staged) {
            Ok(()) => {
                let continue_wire_chain =
                    self.wire_chain_segment_start.is_some() && self.wire_chain_last.is_some();
                self.last_core_error = None;
                self.pending_edit_snapshot = None;
                if !self.core.last_shadow.matches() {
                    tracing::debug!(
                        ?self.core.last_shadow,
                        "legacy/core shadow projection differs"
                    );
                }
                if reload_from_core {
                    self.restore_projection_from_core();
                } else {
                    self.sync_anchored_wire_endpoints();
                    self.apply_core_connectivity_projection();
                }
                self.restore_stable_selection(stable_selection);
                if continue_wire_chain {
                    self.wire_chain_segment_start = Some(self.wire_segments.len());
                }
                true
            }
            Err(error) => {
                tracing::error!(%error, "rejected invalid schematic projection");
                for seg in &self.wire_segments {
                    let dx = (seg.start.x - seg.end.x).abs();
                    let dy = (seg.start.y - seg.end.y).abs();
                    if dx >= 0.5 && dy >= 0.5 {
                        tracing::error!(
                            id = %seg.id,
                            net = %seg.net,
                            start = ?seg.start,
                            end = ?seg.end,
                            start_pin = ?seg.start_pin,
                            end_pin = ?seg.end_pin,
                            "diagonal wire segment in rejected projection"
                        );
                    }
                }
                self.last_core_error = Some(error.to_string());
                self.pending_edit_snapshot = None;
                self.restore_projection_from_core();
                false
            }
        }
    }

    /// Commit symbol transforms (move / rotate / mirror / multi-drag) as one
    /// undoable core transaction. Alias for [`Self::publish_symbol_transforms`]
    /// kept for the interactive drag-release call site.
    pub fn commit_symbol_transforms(&mut self) -> bool {
        self.publish_symbol_transforms()
    }

    /// Diff the gesture projection against the canonical document, package the
    /// changed symbols' transforms plus a per-affected-net reroute + junction
    /// inference + simplify as ONE core transaction (the P0 `commit_drag`
    /// order), then re-project. Connectivity comes only from stable anchors —
    /// no geometry-derived repair runs here (plan §2, §3).
    fn publish_symbol_transforms(&mut self) -> bool {
        let stable_selection = self.stable_selection();
        self.symbol_drag_moved_refs = None;
        self.pending_edit_snapshot = None;

        let sheet = tokito_schematic_core::SheetId::new(self.active_sheet_id.clone());
        let mut moves: Vec<(
            tokito_schematic_core::SymbolId,
            tokito_schematic_core::Point,
        )> = Vec::new();
        let mut transform: Vec<tokito_schematic_core::Command> = Vec::new();
        let mut changed: Vec<tokito_schematic_core::SymbolId> = Vec::new();
        let mut non_canonical = false;

        for symbol in &self.symbols {
            let id = tokito_schematic_core::SymbolId::new(symbol.uid);
            let Some(core_symbol) = self.core.document().symbol(id) else {
                non_canonical = true;
                continue;
            };
            let position = tokito_schematic_core::Point::new(
                symbol.pos.x.round() as i64,
                symbol.pos.y.round() as i64,
            );
            let rotation = tokito_schematic_core::Rotation::from_quarter_turns(
                (symbol.rotation_deg / 90.0).round() as i64,
            );
            let mirror = match symbol.mirror {
                tokito::models::MirrorMode::None => tokito_schematic_core::Mirror::None,
                tokito::models::MirrorMode::X => tokito_schematic_core::Mirror::X,
                tokito::models::MirrorMode::Y => tokito_schematic_core::Mirror::Y,
            };
            let mut touched = false;
            if core_symbol.position != position {
                moves.push((id, position));
                touched = true;
            }
            if core_symbol.rotation != rotation {
                transform.push(tokito_schematic_core::Command::RotateSymbol {
                    sheet: sheet.clone(),
                    symbol: id,
                    rotation,
                });
                touched = true;
            }
            if core_symbol.mirror != mirror {
                transform.push(tokito_schematic_core::Command::MirrorSymbol {
                    sheet: sheet.clone(),
                    symbol: id,
                    mirror,
                });
                touched = true;
            }
            if touched {
                changed.push(id);
            }
        }

        // A freshly staged (not-yet-canonical) symbol cannot be expressed as an
        // incremental transform; fall back to a full validated document publish.
        if non_canonical {
            let ok = self.commit_projection();
            self.restore_stable_selection(stable_selection);
            return ok;
        }

        if moves.is_empty() && transform.is_empty() {
            self.restore_projection_from_core();
            self.restore_stable_selection(stable_selection);
            return false;
        }

        if !moves.is_empty() {
            transform.insert(0, tokito_schematic_core::Command::MoveSymbols(moves));
        }

        let nets = self.affected_reroute_nets(&changed);
        match self
            .core
            .commit_symbol_gesture(&sheet, transform, &nets, &changed)
        {
            Ok(()) => {
                self.last_core_error = None;
                self.restore_projection_from_core();
                self.restore_stable_selection(stable_selection);
                true
            }
            Err(error) => {
                tracing::error!(%error, "rejected symbol transform transaction");
                self.last_core_error = Some(error.to_string());
                self.restore_projection_from_core();
                self.restore_stable_selection(stable_selection);
                false
            }
        }
    }

    /// The logical nets that a symbol transform must re-route: nets with two or
    /// more pins that touch a changed symbol, excluding nets whose every pin
    /// co-moved by the same delta (those pure-translate under `MoveSymbols` and
    /// must not be rebent — plan §4.3). Only ids present in `logical_nets` are
    /// returned so `reroute_net` preserves persistent net identity.
    fn affected_reroute_nets(
        &self,
        changed: &[tokito_schematic_core::SymbolId],
    ) -> Vec<tokito_schematic_core::NetId> {
        use std::collections::BTreeSet;
        let changed_set: HashSet<tokito_schematic_core::SymbolId> =
            changed.iter().copied().collect();
        let document = self.core.document();
        let connectivity = self.core.connectivity();
        let mut candidate_nets: BTreeSet<tokito_schematic_core::NetId> = BTreeSet::new();
        for (pin, net) in &connectivity.pin_nets {
            if changed_set.contains(&pin.symbol) {
                candidate_nets.insert(*net);
            }
        }

        let mut result: BTreeSet<tokito_schematic_core::NetId> = BTreeSet::new();
        for net in candidate_nets {
            let Some(resolved) = connectivity.nets.get(&net) else {
                continue;
            };
            // Single-pin nets (a pin to a bare label/terminal) have no hop to
            // route; `MoveSymbols` already carried their endpoint. Multi-pin nets
            // reroute cleanly, which for co-moved aligned pins is a straight run
            // (no rebend) and for a moved-vs-stationary pin re-orthogonalizes.
            if resolved.pins.len() < 2 {
                continue;
            }
            // Prefer the persistent logical net ids so identity round-trips.
            let logicals: Vec<tokito_schematic_core::NetId> = resolved
                .logical_members
                .iter()
                .copied()
                .filter(|id| document.logical_nets.contains_key(id))
                .collect();
            if logicals.is_empty() {
                if document.logical_nets.contains_key(&net) {
                    result.insert(net);
                }
            } else {
                result.extend(logicals);
            }
        }
        result.into_iter().collect()
    }

    pub fn last_core_error(&self) -> Option<&str> {
        self.last_core_error.as_deref()
    }

    fn stable_selection(&self) -> (HashSet<Uuid>, Option<Uuid>, HashSet<Uuid>, Option<Uuid>) {
        let symbol_ids = self
            .symbols
            .iter()
            .filter(|symbol| self.selected_syms.contains(&symbol.ref_des))
            .map(|symbol| symbol.uid)
            .collect();
        let primary_symbol = self.selected_sym.as_deref().and_then(|reference| {
            self.symbols
                .iter()
                .find(|symbol| symbol.ref_des == reference)
                .map(|symbol| symbol.uid)
        });
        (
            symbol_ids,
            primary_symbol,
            self.selected_segments.clone(),
            self.selected_segment,
        )
    }

    fn restore_stable_selection(
        &mut self,
        (symbol_ids, primary_symbol, segment_ids, primary_segment): (
            HashSet<Uuid>,
            Option<Uuid>,
            HashSet<Uuid>,
            Option<Uuid>,
        ),
    ) {
        self.selected_syms = self
            .symbols
            .iter()
            .filter(|symbol| symbol_ids.contains(&symbol.uid))
            .map(|symbol| symbol.ref_des.clone())
            .collect();
        self.selected_sym = primary_symbol.and_then(|id| {
            self.symbols
                .iter()
                .find(|symbol| symbol.uid == id)
                .map(|symbol| symbol.ref_des.clone())
        });
        self.selected_segments = self
            .wire_segments
            .iter()
            .filter(|segment| segment_ids.contains(&segment.id))
            .map(|segment| segment.id)
            .collect();
        self.selected_segment =
            primary_segment.filter(|id| self.wire_segments.iter().any(|segment| segment.id == *id));
    }

    pub fn restore_projection_from_core(&mut self) {
        if let Ok(document) = self.core.export_v2() {
            let active_sheet = self.active_sheet_id.clone();
            super::sheets::hydrate_projection_from_v2(self, &document, &active_sheet);
        }
        // Mark the projection as matching the canonical document so an immediate
        // follow-up `commit_projection` (e.g. a batch caller after a
        // self-committing gesture) is a no-op instead of a second transaction.
        self.core_synced_snapshot = Some(self.snapshot());
    }

    pub fn apply_core_connectivity_projection(&mut self) {
        self.connectivity_pin_net.clear();
        self.connectivity_net_names.clear();
        for (pin, net) in &self.core.connectivity().pin_nets {
            let Some(symbol) = self
                .symbols
                .iter()
                .find(|symbol| symbol.uid == pin.symbol.into_uuid())
            else {
                continue;
            };
            self.connectivity_pin_net
                .insert((symbol.ref_des.clone(), pin.key.0.clone()), net.into_uuid());
        }
        for (id, net) in &self.core.connectivity().nets {
            if let Some(name) = net.name.as_ref() {
                self.connectivity_net_names
                    .insert(id.into_uuid(), name.clone());
            }
        }
        super::live_erc::refresh_live_erc_markers(self);
    }

    pub fn clear_selection(&mut self) {
        self.selected_syms.clear();
        self.selected_segments.clear();
        self.selected_net_labels.clear();
        self.selected_junctions.clear();
        self.selected_no_connects.clear();
        self.selected_power_symbols.clear();
        self.selected_text_items.clear();
        self.selected_bus_paths.clear();
        self.selected_bus_entries.clear();
        self.selected_erc_markers.clear();
        self.selected_sym = None;
        self.selected_segment = None;
        self.selected_net_label = None;
        self.selected_junction = None;
        self.selected_no_connect = None;
        self.selected_power_symbol = None;
        self.selected_text_item = None;
        self.selected_bus_path = None;
        self.selected_bus_entry = None;
        self.selected_erc_marker = None;
        self.selected_sheet_symbols.clear();
        self.selected_hier_ports.clear();
        self.selected_sheet_symbol = None;
        self.selected_hier_port = None;
    }

    /// Marquee / Ctrl+A: select all schematic items on the active sheet.
    pub fn select_all(&mut self) {
        self.clear_selection();
        if self.selection_filter.allows_symbols() {
            for sym in &self.symbols {
                self.selected_syms.insert(sym.ref_des.clone());
            }
            self.selected_sym = self.symbols.first().map(|s| s.ref_des.clone());
        }
        if self.selection_filter.allows_wires() {
            for segment in &self.wire_segments {
                self.selected_segments.insert(segment.id);
            }
            self.selected_segment = self.selected_segments.iter().copied().next();
        }
        if self.selection_filter.allows_labels() {
            for i in 0..self.net_labels.len() {
                self.selected_net_labels.insert(i);
            }
            self.selected_net_label = self.selected_net_labels.iter().copied().next();

            for i in 0..self.power_symbols.len() {
                self.selected_power_symbols.insert(i);
            }
            self.selected_power_symbol = self.selected_power_symbols.iter().copied().next();
        }
        if self.selection_filter.allows_annotations() {
            for i in 0..self.junctions.len() {
                self.selected_junctions.insert(i);
            }
            self.selected_junction = self.selected_junctions.iter().copied().next();

            for i in 0..self.no_connects.len() {
                self.selected_no_connects.insert(i);
            }
            self.selected_no_connect = self.selected_no_connects.iter().copied().next();

            for i in 0..self.text_items.len() {
                self.selected_text_items.insert(i);
            }
            self.selected_text_item = self.selected_text_items.iter().copied().next();

            for i in 0..self.erc_markers.len() {
                self.selected_erc_markers.insert(i);
            }
            self.selected_erc_marker = self.selected_erc_markers.iter().copied().next();
        }
        if self.selection_filter.allows_wires() {
            for i in 0..self.bus_paths.len() {
                self.selected_bus_paths.insert(i);
            }
            self.selected_bus_path = self.selected_bus_paths.iter().copied().next();
            for i in 0..self.bus_entries.len() {
                self.selected_bus_entries.insert(i);
            }
            self.selected_bus_entry = self.selected_bus_entries.iter().copied().next();
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selection_count() > 0
    }

    /// Gather every selected object — symbols, wires, and all annotation kinds —
    /// into a typed clipboard payload (plan §7 P3). Shared by copy/cut and
    /// duplicate so both round-trip the full selection.
    fn selection_to_clipboard(&self) -> CanvasClipboard {
        let symbols: Vec<Sym> = self
            .symbols
            .iter()
            .filter(|s| self.selected_syms.contains(&s.ref_des))
            .cloned()
            .collect();
        let wire_segments: Vec<WireSegment> = self
            .wire_segments
            .iter()
            .filter(|segment| self.selected_segments.contains(&segment.id))
            .cloned()
            .collect();
        CanvasClipboard {
            symbols,
            wire_segments,
            net_labels: collect_selected(
                &self.net_labels,
                &self.selected_net_labels,
                self.selected_net_label,
            ),
            junctions: collect_selected(
                &self.junctions,
                &self.selected_junctions,
                self.selected_junction,
            ),
            no_connects: collect_selected(
                &self.no_connects,
                &self.selected_no_connects,
                self.selected_no_connect,
            ),
            power_symbols: collect_selected(
                &self.power_symbols,
                &self.selected_power_symbols,
                self.selected_power_symbol,
            ),
            text_items: collect_selected(
                &self.text_items,
                &self.selected_text_items,
                self.selected_text_item,
            ),
            bus_paths: collect_selected(
                &self.bus_paths,
                &self.selected_bus_paths,
                self.selected_bus_path,
            ),
            bus_entries: collect_selected(
                &self.bus_entries,
                &self.selected_bus_entries,
                self.selected_bus_entry,
            ),
        }
    }

    pub fn copy_selection(&mut self) -> bool {
        let clipboard = self.selection_to_clipboard();
        if clipboard.is_empty() {
            return false;
        }
        self.clipboard = Some(clipboard);
        true
    }

    pub fn paste_clipboard(&mut self) -> usize {
        let Some(cb) = self.clipboard.clone() else {
            return 0;
        };
        if cb.is_empty() {
            return 0;
        }
        self.before_edit();
        let nudge = paste_nudge();
        self.insert_clipboard_copy(&cb, nudge)
    }

    /// Insert a fresh, id-minted copy of every clipboard object shifted by
    /// `nudge`, re-anchoring pasted wires to the pasted symbols and selecting the
    /// new copies. Shared by paste (pointer nudge) and duplicate (+2 grid). The
    /// same relative offset is applied to every object so the pasted block keeps
    /// its internal geometry; fresh ids guarantee the copy is independent of the
    /// original (plan §7 P3).
    fn insert_clipboard_copy(&mut self, cb: &CanvasClipboard, nudge: Vec2) -> usize {
        // Old refdes → (new uid, new refdes): pasted wires re-anchor to the copies.
        let mut ref_map: HashMap<String, (Uuid, String)> = HashMap::new();
        let mut pasted = 0usize;

        for sym in &cb.symbols {
            let prefix: String = sym
                .ref_des
                .chars()
                .take_while(|c| c.is_ascii_alphabetic())
                .collect();
            let prefix = if prefix.is_empty() {
                "U".to_string()
            } else {
                prefix
            };
            let new_ref = crate::util::next_refdes(&self.symbols, &prefix);
            let new_uid = Uuid::new_v4();
            ref_map.insert(sym.ref_des.clone(), (new_uid, new_ref.clone()));
            let mut dup = sym.clone();
            dup.uid = new_uid;
            dup.ref_des = new_ref.clone();
            dup.pos = snap_world_pos(dup.pos + nudge);
            self.selected_syms.insert(new_ref.clone());
            self.symbols.push(dup);
            pasted += 1;
        }
        self.selected_sym = self
            .symbols
            .iter()
            .find(|s| self.selected_syms.contains(&s.ref_des))
            .map(|s| s.ref_des.clone());

        // P5 buses: paste bus paths + rippers BEFORE wires so a pasted wire's
        // BusEntry anchor can be remapped onto the new ripper id.
        let mut bus_map: HashMap<Uuid, Uuid> = HashMap::new();
        for bus in &cb.bus_paths {
            let mut dup = bus.clone();
            dup.id = Uuid::new_v4();
            bus_map.insert(bus.id, dup.id);
            for edge in &mut dup.edges {
                edge.id = Uuid::new_v4();
                edge.start = snap_world_pos(edge.start + nudge);
                edge.end = snap_world_pos(edge.end + nudge);
            }
            self.selected_bus_paths.insert(self.bus_paths.len());
            self.selected_bus_path = Some(self.bus_paths.len());
            self.bus_paths.push(dup);
            pasted += 1;
        }

        // Old ripper id → new ripper id, for wire-anchor remapping below.
        let mut entry_map: HashMap<Uuid, Uuid> = HashMap::new();
        for entry in &cb.bus_entries {
            // A ripper is only representable together with its bus: if the bus
            // was not copied too, drop the ripper rather than paste a dangling
            // reference (core `BusEntryMissingBus`). The skip is counted so the
            // app can toast it — reachable via marquee, which selects a ripper
            // by its wire point without requiring its (usually sheet-spanning)
            // bus to be fully enclosed.
            let Some(&new_bus) = bus_map.get(&entry.bus) else {
                self.paste_ripper_skips += 1;
                continue;
            };
            let mut dup = entry.clone();
            dup.id = Uuid::new_v4();
            dup.bus = new_bus;
            dup.bus_point = snap_world_pos(dup.bus_point + nudge);
            dup.wire_point = snap_world_pos(dup.wire_point + nudge);
            entry_map.insert(entry.id, dup.id);
            self.selected_bus_entries.insert(self.bus_entries.len());
            self.selected_bus_entry = Some(self.bus_entries.len());
            self.bus_entries.push(dup);
            pasted += 1;
        }

        for seg in &cb.wire_segments {
            let mut seg = seg.clone();
            seg.id = Uuid::new_v4();
            // Hierarchy anchors on a pasted wire are remapped when their target
            // came along, and otherwise CLEARED here — explicitly, at paste. A
            // stale anchor must never reach the core, where it would silently
            // degrade to a Free node at commit and quietly drop the connection.
            for anchor in [&mut seg.start_hier, &mut seg.end_hier] {
                match anchor.as_ref() {
                    Some(crate::canvas::HierAnchorRef::BusEntry(old)) => {
                        *anchor = entry_map
                            .get(old)
                            .map(|new| crate::canvas::HierAnchorRef::BusEntry(*new));
                    }
                    // Sheet symbols and hierarchical ports are never carried by
                    // the clipboard, so any such anchor is stale by construction.
                    Some(_) => *anchor = None,
                    None => {}
                }
            }
            if let Some(ep) = seg.start_pin.as_mut() {
                if let Some((uid, nr)) = ref_map.get(&ep.ref_des) {
                    ep.sym_uid = *uid;
                    ep.ref_des = nr.clone();
                } else {
                    seg.start_pin = None;
                }
            }
            if let Some(ep) = seg.end_pin.as_mut() {
                if let Some((uid, nr)) = ref_map.get(&ep.ref_des) {
                    ep.sym_uid = *uid;
                    ep.ref_des = nr.clone();
                } else {
                    seg.end_pin = None;
                }
            }
            if seg.start_pin.is_none() {
                seg.start += nudge;
            }
            if seg.end_pin.is_none() {
                seg.end += nudge;
            }
            let id = seg.id;
            self.wire_segments.push(seg);
            self.selected_segments.insert(id);
            pasted += 1;
        }

        for label in &cb.net_labels {
            let mut label = label.clone();
            label.id = Uuid::new_v4();
            label.pos = snap_world_pos(label.pos + nudge);
            self.selected_net_labels.insert(self.net_labels.len());
            self.selected_net_label = Some(self.net_labels.len());
            self.net_labels.push(label);
            pasted += 1;
        }

        for junction in &cb.junctions {
            let mut junction = junction.clone();
            junction.id = Uuid::new_v4();
            junction.pos = snap_world_pos(junction.pos + nudge);
            self.selected_junctions.insert(self.junctions.len());
            self.selected_junction = Some(self.junctions.len());
            self.junctions.push(junction);
            pasted += 1;
        }

        for no_connect in &cb.no_connects {
            let mut no_connect = no_connect.clone();
            no_connect.id = Uuid::new_v4();
            no_connect.pos = snap_world_pos(no_connect.pos + nudge);
            self.selected_no_connects.insert(self.no_connects.len());
            self.selected_no_connect = Some(self.no_connects.len());
            self.no_connects.push(no_connect);
            pasted += 1;
        }

        for power in &cb.power_symbols {
            let mut power = power.clone();
            power.id = Uuid::new_v4();
            power.pos = snap_world_pos(power.pos + nudge);
            self.selected_power_symbols.insert(self.power_symbols.len());
            self.selected_power_symbol = Some(self.power_symbols.len());
            self.power_symbols.push(power);
            pasted += 1;
        }

        for text in &cb.text_items {
            let mut text = text.clone();
            text.id = Uuid::new_v4();
            text.pos = snap_world_pos(text.pos + nudge);
            self.selected_text_items.insert(self.text_items.len());
            self.selected_text_item = Some(self.text_items.len());
            self.text_items.push(text);
            pasted += 1;
        }

        self.refresh_wire_connectivity();
        pasted
    }

    pub fn selection_count(&self) -> usize {
        self.selected_syms.len()
            + selected_index_count(&self.selected_segments, self.selected_segment)
            + selected_index_count(&self.selected_net_labels, self.selected_net_label)
            + selected_index_count(&self.selected_junctions, self.selected_junction)
            + selected_index_count(&self.selected_no_connects, self.selected_no_connect)
            + selected_index_count(&self.selected_power_symbols, self.selected_power_symbol)
            + selected_index_count(&self.selected_text_items, self.selected_text_item)
            + selected_index_count(&self.selected_bus_paths, self.selected_bus_path)
            + selected_index_count(&self.selected_bus_entries, self.selected_bus_entry)
            + selected_index_count(&self.selected_erc_markers, self.selected_erc_marker)
    }

    pub fn request_zoom_fit(&mut self) {
        self.pending_zoom_fit = true;
    }

    /// Frame a specific world-space rect (center + zoom to a legible scale) on
    /// the next render. Unlike [`Self::request_zoom_fit`] this focuses one item
    /// (an ERC violation's symbol/net/pin), leaving the rest of the sheet
    /// off-screen.
    pub fn request_zoom_frame(&mut self, world_rect: Rect) {
        self.pending_zoom_frame = Some(world_rect);
        // A frame supersedes any queued fit so the two never fight on one frame.
        self.pending_zoom_fit = false;
    }

    pub fn apply_zoom_fit_if_pending(&mut self, view_rect: Rect, origin: Pos2) {
        if let Some(world_rect) = self.pending_zoom_frame.take() {
            self.viewport.frame_rect(view_rect, origin, world_rect);
            self.pending_zoom_fit = false;
            return;
        }
        if !self.pending_zoom_fit {
            return;
        }
        self.pending_zoom_fit = false;
        let empty_bounds = self.active_sheet_bounds_world();
        self.viewport
            .fit_content(view_rect, origin, &self.snapshot(), empty_bounds);
    }

    pub fn active_sheet(&self) -> Option<&SheetInfo> {
        self.sheets
            .iter()
            .find(|s| s.id == self.active_sheet_id)
            .or_else(|| self.sheets.first())
    }

    pub fn active_sheet_mut(&mut self) -> Option<&mut SheetInfo> {
        let active = self.active_sheet_id.clone();
        if let Some(idx) = self.sheets.iter().position(|s| s.id == active) {
            self.sheets.get_mut(idx)
        } else {
            self.sheets.first_mut()
        }
    }

    pub fn active_page_size(&self) -> PageSize {
        self.active_sheet()
            .map(|s| s.page_size.clone())
            .unwrap_or_else(PageSize::a4_landscape)
    }

    pub fn active_sheet_bounds_world(&self) -> Rect {
        let page = self.active_page_size();
        Rect::from_center_size(
            Pos2::ZERO,
            egui::vec2(page.width as f32, page.height as f32),
        )
    }

    pub fn set_active_page_size(&mut self, page_size: PageSize) {
        if let Some(sheet) = self.active_sheet_mut() {
            sheet.page_size = page_size;
            self.pending_zoom_fit = true;
        }
    }

    pub fn set_active_sheet_name(&mut self, name: impl Into<String>) {
        let name = name.into();
        if let Some(sheet) = self.active_sheet_mut() {
            sheet.name = name;
        }
    }

    pub fn set_active_title_block_field(&mut self, key: &str, value: impl Into<String>) {
        let value = value.into();
        if let Some(sheet) = self.active_sheet_mut() {
            if value.trim().is_empty() {
                sheet.title_block.remove(key);
            } else {
                sheet.title_block.insert(key.to_string(), value);
            }
        }
    }

    pub fn unique_sheet_id(&self) -> String {
        let mut n = self.sheets.len() + 1;
        loop {
            let id = format!("sheet{n}");
            if self.sheets.iter().all(|sheet| sheet.id != id) {
                return id;
            }
            n += 1;
        }
    }

    /// Delete one sheet as a single canonical, undoable transaction.
    pub fn delete_sheet(&mut self, sheet_id: &str) -> Result<String, String> {
        let mut staged = self.core.export_v2().map_err(|error| error.to_string())?;
        let replacement = super::sheets::delete_sheet_from_document(&mut staged, sheet_id)
            .map_err(|error| error.to_string())?;
        self.core
            .commit_v2(&staged)
            .map_err(|error| error.to_string())?;
        self.active_sheet_id = replacement.clone();
        self.restore_projection_from_core();
        Ok(replacement)
    }

    pub fn wire_chain_active(&self) -> bool {
        self.wire_chain_segment_start.is_some() && self.wire_chain_last.is_some()
    }

    pub fn snap_world(&self, p: Pos2) -> Pos2 {
        if self.snap_enabled {
            snap_world_pos(p)
        } else {
            p
        }
    }

    pub fn screen_center_world(&self) -> Option<Pos2> {
        let rect = self.screen_rect?;
        let origin = rect.min;
        let p = self.viewport.screen_to_world(origin, rect.center());
        Some(self.snap_world(p))
    }

    pub fn hovered_net_at_pointer(&self, ctx: &egui::Context) -> Option<String> {
        use super::hit_test::pick_wire_segment;
        let rect = self.screen_rect?;
        let pointer = ctx.input(|i| i.pointer.hover_pos())?;
        if !rect.contains(pointer) {
            return None;
        }
        let origin = rect.min;
        let i = pick_wire_segment(pointer, origin, &self.viewport, &self.wire_segments, 14.0)?;
        let net = self.wire_segments.get(i)?.net.trim();
        if net.is_empty() {
            None
        } else {
            Some(net.to_string())
        }
    }

    pub fn endpoint_world(&self, endpoint: &PinEndpoint) -> Option<Pos2> {
        let sym = crate::canvas::find_endpoint_symbol(&self.symbols, endpoint)?;
        Some(crate::canvas::symbol_pin_world(sym, &endpoint.pin_name))
    }

    /// Core exit orientation for a native pin endpoint, derived from the live
    /// gesture-layer symbol geometry (cardinal from body centre through the pin).
    /// This is gesture-layer pin geometry feeding the core router (plan §3), not
    /// a routing decision — the route itself is computed by the core engine.
    fn pin_exit_orientation(
        &self,
        endpoint: &PinEndpoint,
    ) -> Option<tokito_schematic_core::Orientation> {
        let sym = crate::canvas::find_endpoint_symbol(&self.symbols, endpoint)?;
        let pin_world = crate::canvas::symbol_pin_world(sym, &endpoint.pin_name);
        Some(vec2_to_orientation(pin_world - sym.pos))
    }

    /// P4: place a sheet symbol on the active sheet referencing `child_id`, with
    /// one sheet pin per hierarchical port defined in the child sheet (read from
    /// the canonical core), stacked on the left/right edge by direction. Returns
    /// false if the child sheet does not exist. Auto-derived pins bind by name.
    pub fn place_sheet_symbol(&mut self, child_id: &str, at: Pos2) -> bool {
        use tokito::models::PortDirection;
        let child = tokito_schematic_core::SheetId::new(child_id.to_string());
        let Some(child_sheet) = self.core.document().sheets.get(&child) else {
            return false;
        };
        let child_name = child_sheet.name.clone();
        // Deterministic order by port name.
        let mut ports: Vec<(String, PortDirection)> = child_sheet
            .hierarchical_ports
            .values()
            .map(|p| (p.name.clone(), core_dir_to_v2(p.direction)))
            .collect();
        ports.sort_by(|a, b| a.0.cmp(&b.0));

        const W: f32 = 240.0;
        const PITCH: f32 = 80.0;
        const MARGIN: f32 = 40.0;
        // Outputs on the right edge; everything else on the left.
        let is_right = |d: PortDirection| matches!(d, PortDirection::Output);
        let left: Vec<&(String, PortDirection)> =
            ports.iter().filter(|(_, d)| !is_right(*d)).collect();
        let right: Vec<&(String, PortDirection)> =
            ports.iter().filter(|(_, d)| is_right(*d)).collect();
        let rows = left.len().max(right.len()).max(1) as f32;
        let height = MARGIN * 2.0 + PITCH * rows;

        let mut pins = Vec::new();
        for (i, (name, dir)) in left.iter().enumerate() {
            pins.push(crate::canvas::SheetPinProj {
                id: Uuid::new_v4(),
                name: name.clone(),
                direction: *dir,
                side: tokito::models::SheetPinSide::Left,
                offset: egui::vec2(0.0, MARGIN + PITCH * i as f32),
            });
        }
        for (i, (name, dir)) in right.iter().enumerate() {
            pins.push(crate::canvas::SheetPinProj {
                id: Uuid::new_v4(),
                name: name.clone(),
                direction: *dir,
                side: tokito::models::SheetPinSide::Right,
                offset: egui::vec2(W, MARGIN + PITCH * i as f32),
            });
        }

        let pos = self.snap_world(at);
        self.before_edit();
        self.sheet_symbols.push(crate::canvas::SheetSymbolProj {
            id: Uuid::new_v4(),
            child_sheet_id: child_id.to_string(),
            child_name,
            pos,
            body_min: egui::vec2(0.0, 0.0),
            body_max: egui::vec2(W, height),
            pins,
        });
        self.clear_selection();
        let idx = self.sheet_symbols.len() - 1;
        self.selected_sheet_symbols.insert(idx);
        self.selected_sheet_symbol = Some(idx);
        self.commit_projection()
    }

    /// P4: preview-move a sheet symbol during a drag (zero doc mutation; the
    /// commit happens at release via `commit_projection`). Anchored wire
    /// endpoints follow the moved pins.
    pub fn drag_sheet_symbol_by_delta(&mut self, i: usize, delta: Vec2) {
        if let Some(ss) = self.sheet_symbols.get_mut(i) {
            ss.pos += delta;
        }
        self.sync_anchored_wire_endpoints();
    }

    pub fn drag_hier_port_by_delta(&mut self, i: usize, delta: Vec2) {
        if let Some(port) = self.hier_ports.get_mut(i) {
            port.pos += delta;
        }
        self.sync_anchored_wire_endpoints();
    }

    /// P4: snap the dragged hierarchy object to the grid at release, keeping its
    /// anchored wires attached before the single commit transaction.
    pub fn finish_sheet_symbol_drag(&mut self, i: usize) {
        if let Some(ss) = self.sheet_symbols.get_mut(i) {
            ss.pos = snap_world_pos(ss.pos);
        }
        self.sync_anchored_wire_endpoints();
    }

    pub fn finish_hier_port_drag(&mut self, i: usize) {
        if let Some(port) = self.hier_ports.get_mut(i) {
            port.pos = snap_world_pos(port.pos);
        }
        self.sync_anchored_wire_endpoints();
    }

    pub fn place_sidebar_annotation(&mut self, tool: CanvasTool, requested_pos: Pos2) -> bool {
        let mut terminal_positions = Vec::new();
        self.before_edit();

        // P4: the hierarchical-port tool places a REAL child-side HierarchicalPort
        // (not a fake "{sheet}/{net}" label). Cross-sheet binding is by name via
        // the core snapshot; there is no name-prefix convention anymore.
        if tool == CanvasTool::SheetPort {
            let world = self.snap_annotation_terminal(requested_pos);
            let name = self.new_wire_net.trim();
            let name = if name.is_empty() {
                DEFAULT_NET_NAME.to_string()
            } else {
                name.to_string()
            };
            let orientation =
                super::label_placement::wire_aligned_orientation(world, &self.wire_segments);
            self.hier_ports.push(crate::canvas::HierPortProj {
                id: Uuid::new_v4(),
                name,
                direction: self.port_direction,
                pos: world,
                orientation,
            });
            self.clear_selection();
            let idx = self.hier_ports.len() - 1;
            self.selected_hier_ports.insert(idx);
            self.selected_hier_port = Some(idx);
            self.attach_placed_annotation_terminals(vec![world]);
            return true;
        }

        let target = match tool {
            CanvasTool::NetLabel => {
                let world = self.snap_annotation_terminal(requested_pos);
                let name = self.new_wire_net.trim();
                let rot = super::label_placement::wire_aligned_rotation(world, &self.wire_segments);
                self.net_labels.push(NetLabel {
                    id: Uuid::new_v4(),
                    name: if name.is_empty() {
                        DEFAULT_NET_NAME.to_string()
                    } else {
                        name.to_string()
                    },
                    pos: world,
                    rotation_deg: rot,
                    kind: self.label_kind,
                });
                terminal_positions.push(world);
                AnnotationDragTarget::NetLabel(self.net_labels.len() - 1)
            }
            CanvasTool::Junction => {
                let world = self.snap_annotation_terminal(requested_pos);
                self.junctions.push(Junction::at(world));
                terminal_positions.push(world);
                AnnotationDragTarget::Junction(self.junctions.len() - 1)
            }
            CanvasTool::Power => {
                let world = self.snap_annotation_terminal(requested_pos);
                let name = self.new_wire_net.trim();
                self.power_symbols.push(PowerSymbol {
                    id: Uuid::new_v4(),
                    name: if name.is_empty() {
                        "VCC".to_string()
                    } else {
                        name.to_string()
                    },
                    pos: world,
                });
                terminal_positions.push(world);
                AnnotationDragTarget::PowerSymbol(self.power_symbols.len() - 1)
            }
            CanvasTool::NoConnect => {
                let world = self.snap_annotation_terminal(requested_pos);
                self.no_connects.push(NoConnect {
                    id: Uuid::new_v4(),
                    pos: world,
                });
                AnnotationDragTarget::NoConnect(self.no_connects.len() - 1)
            }
            CanvasTool::Text => {
                let world = self.snap_world(requested_pos);
                self.text_items.push(TextItem {
                    id: Uuid::new_v4(),
                    text: "Note".to_string(),
                    pos: world,
                });
                AnnotationDragTarget::TextItem(self.text_items.len() - 1)
            }
            _ => {
                let snap = self.snapshot();
                self.discard_last_undo_snapshot_if(&snap);
                return false;
            }
        };

        self.clear_selection();
        self.select_annotation_target(target, false);
        if terminal_positions.is_empty() {
            self.refresh_wire_connectivity();
        } else {
            self.attach_placed_annotation_terminals(terminal_positions);
        }
        true
    }

    fn snap_annotation_terminal(&self, pos: Pos2) -> Pos2 {
        self.nearest_annotation_attachment(pos)
            .unwrap_or_else(|| self.snap_world(pos))
    }

    fn nearest_annotation_attachment(&self, pos: Pos2) -> Option<Pos2> {
        let mut best: Option<(Pos2, f32)> = None;
        let mut consider = |point: Pos2| {
            let distance = pos.distance(point);
            if distance <= PIN_ATTACH_RADIUS
                && best
                    .as_ref()
                    .map(|(_, best_distance)| distance < *best_distance)
                    .unwrap_or(true)
            {
                best = Some((point, distance));
            }
        };

        for sym in &self.symbols {
            for pin_name in display_pins_for_symbol(sym, &self.wire_segments) {
                consider(symbol_pin_world(sym, &pin_name));
            }
        }

        for junction in &self.junctions {
            consider(junction.pos);
        }

        for seg in &self.wire_segments {
            consider(seg.start);
            consider(seg.end);
            consider(nearest_point_on_wire_segment(seg, pos));
        }

        best.map(|(point, _)| point)
    }

    /// Rename a symbol's reference designator, keeping wire anchors intact.
    /// All refdes renames must go through here.
    pub fn rename_symbol(&mut self, old_ref: &str, new_ref: &str) -> bool {
        let new_ref = new_ref.trim();
        if new_ref.is_empty()
            || new_ref == old_ref
            || self.symbols.iter().any(|s| s.ref_des == new_ref)
            || !self.symbols.iter().any(|s| s.ref_des == old_ref)
        {
            return false;
        }
        self.before_edit();
        self.rename_symbol_in_place(old_ref, new_ref)
    }

    /// Rename a symbol without pushing an undo snapshot. Batch apply callers
    /// snapshot once before running several ops, then use this helper.
    pub fn rename_symbol_in_place(&mut self, old_ref: &str, new_ref: &str) -> bool {
        let new_ref = new_ref.trim();
        if new_ref.is_empty()
            || new_ref == old_ref
            || self.symbols.iter().any(|s| s.ref_des == new_ref)
        {
            return false;
        }
        let Some(uid) = self
            .symbols
            .iter()
            .find(|s| s.ref_des == old_ref)
            .map(|s| s.uid)
        else {
            return false;
        };
        if let Some(sym) = self.symbols.iter_mut().find(|s| s.uid == uid) {
            sym.ref_des = new_ref.to_string();
        }
        for seg in &mut self.wire_segments {
            for ep in [seg.start_pin.as_mut(), seg.end_pin.as_mut()]
                .into_iter()
                .flatten()
            {
                if ep.sym_uid == uid || (ep.sym_uid.is_nil() && ep.ref_des == old_ref) {
                    ep.sym_uid = uid;
                    ep.ref_des = new_ref.to_string();
                }
            }
        }
        if self.selected_syms.remove(old_ref) {
            self.selected_syms.insert(new_ref.to_string());
        }
        if self.selected_sym.as_deref() == Some(old_ref) {
            self.selected_sym = Some(new_ref.to_string());
        }
        self.refresh_wire_connectivity();
        true
    }

    /// Move a single symbol by a snapped world-space delta without pushing an
    /// undo snapshot. Anchored wires follow through the normal reroute path.
    pub fn move_symbol_by_delta(&mut self, ref_des: &str, delta: Vec2) -> bool {
        let Some(idx) = self.symbols.iter().position(|s| s.ref_des == ref_des) else {
            return false;
        };
        self.symbols[idx].pos = snap_world_pos(self.symbols[idx].pos + delta);
        self.publish_symbol_transforms()
    }

    /// Rotate one symbol by a KiCad-style 90-degree delta. Attached wires follow
    /// through the core reroute path published as one transaction.
    pub fn rotate_symbol_by_delta(&mut self, ref_des: &str, delta_deg: f32) -> bool {
        let Some(idx) = self.symbols.iter().position(|s| s.ref_des == ref_des) else {
            return false;
        };
        self.symbols[idx].rotation_deg =
            (self.symbols[idx].rotation_deg + delta_deg).rem_euclid(360.0);
        self.publish_symbol_transforms();
        true
    }

    /// Remove a symbol and any wire segments attached to its pins without
    /// pushing an undo snapshot.
    pub fn remove_symbol_by_refdes(&mut self, ref_des: &str) -> bool {
        let Some(sym) = self.symbols.iter().find(|s| s.ref_des == ref_des).cloned() else {
            return false;
        };
        let before_symbols = self.symbols.clone();
        let before_segments = self.wire_segments.clone();
        self.symbols.retain(|s| s.uid != sym.uid);
        self.wire_segments.retain(|seg| {
            let anchored_to_removed = [seg.start_pin.as_ref(), seg.end_pin.as_ref()]
                .into_iter()
                .flatten()
                .any(|ep| ep.sym_uid == sym.uid || ep.ref_des == ref_des);
            if anchored_to_removed {
                return false;
            }
            !(endpoint_near_symbol_pin_static(
                seg.start,
                ref_des,
                &before_symbols,
                &before_segments,
            ) || endpoint_near_symbol_pin_static(
                seg.end,
                ref_des,
                &before_symbols,
                &before_segments,
            ))
        });
        self.selected_syms.remove(ref_des);
        if self.selected_sym.as_deref() == Some(ref_des) {
            self.selected_sym = None;
        }
        self.refresh_wire_connectivity();
        true
    }

    /// Disconnect a pin from the schematic by removing wire segments attached
    /// to that pin endpoint.
    pub fn disconnect_pin(&mut self, ref_des: &str, pin_name: &str) -> bool {
        let Some(sym) = self.symbols.iter().find(|s| s.ref_des == ref_des).cloned() else {
            return false;
        };
        if !sym.pins.iter().any(|p| p == pin_name) {
            return false;
        }
        let pin_world = crate::canvas::symbol_pin_world(&sym, pin_name);
        let before = self.wire_segments.len();
        self.wire_segments.retain(|seg| {
            let anchored = [seg.start_pin.as_ref(), seg.end_pin.as_ref()]
                .into_iter()
                .flatten()
                .any(|ep| {
                    (ep.sym_uid == sym.uid || (ep.sym_uid.is_nil() && ep.ref_des == ref_des))
                        && ep.pin_name == pin_name
                });
            if anchored {
                return false;
            }
            seg.start.distance(pin_world) > 0.5 && seg.end.distance(pin_world) > 0.5
        });
        let changed = self.wire_segments.len() != before;
        if changed {
            self.refresh_wire_connectivity();
        }
        changed
    }

    /// Rename a net across wire hints, net labels, and power symbols without
    /// pushing an undo snapshot.
    pub fn rename_net_in_place(&mut self, from: &str, to: &str) -> bool {
        let from = from.trim();
        let to = to.trim();
        if from.is_empty() || to.is_empty() || from == to {
            return false;
        }
        let mut changed = false;
        for seg in &mut self.wire_segments {
            if seg.net.trim() == from {
                seg.net = to.to_string();
                changed = true;
            }
        }
        for label in &mut self.net_labels {
            if label.name.trim() == from {
                label.name = to.to_string();
                changed = true;
            }
        }
        for power in &mut self.power_symbols {
            if power.name.trim() == from {
                power.name = to.to_string();
                changed = true;
            }
        }
        if changed {
            self.refresh_wire_connectivity();
        }
        changed
    }

    /// Select every wire segment (and label) on the same electrical net as `segment_index`.
    pub fn select_net_for_segment(&mut self, segment_index: usize) {
        let Some(seg) = self.wire_segments.get(segment_index) else {
            return;
        };
        let selected_id = seg.id;
        let net_id = seg.net_id;
        let net_name = seg.net.clone();
        self.clear_selection();
        for i in
            crate::editor::connectivity::segment_indices_for_net_id(net_id, &self.wire_segments)
        {
            if let Some(segment) = self.wire_segments.get(i) {
                self.selected_segments.insert(segment.id);
            }
        }
        self.selected_segment = Some(selected_id);
        for (i, label) in self.net_labels.iter().enumerate() {
            if label.name.trim() == net_name.trim() {
                self.selected_net_label = Some(i);
            }
        }
    }

    pub fn highlighted_net(&self) -> Option<String> {
        self.selected_segment
            .and_then(|id| {
                self.wire_segments
                    .iter()
                    .find(|segment| segment.id == id)
                    .map(|segment| segment.net.clone())
            })
            .or_else(|| {
                self.selected_net_label
                    .and_then(|i| self.net_labels.get(i).map(|l| l.name.clone()))
            })
    }

    pub fn annotation_target_selected(&self, target: AnnotationDragTarget) -> bool {
        match target {
            AnnotationDragTarget::NetLabel(i) => {
                self.selected_net_label == Some(i) || self.selected_net_labels.contains(&i)
            }
            AnnotationDragTarget::Junction(i) => {
                self.selected_junction == Some(i) || self.selected_junctions.contains(&i)
            }
            AnnotationDragTarget::NoConnect(i) => {
                self.selected_no_connect == Some(i) || self.selected_no_connects.contains(&i)
            }
            AnnotationDragTarget::PowerSymbol(i) => {
                self.selected_power_symbol == Some(i) || self.selected_power_symbols.contains(&i)
            }
            AnnotationDragTarget::TextItem(i) => {
                self.selected_text_item == Some(i) || self.selected_text_items.contains(&i)
            }
        }
    }

    pub fn select_annotation_target(&mut self, target: AnnotationDragTarget, extend: bool) {
        if !extend {
            self.clear_selection();
        }
        match target {
            AnnotationDragTarget::NetLabel(i) => {
                self.selected_net_labels.insert(i);
                self.selected_net_label = Some(i);
            }
            AnnotationDragTarget::Junction(i) => {
                self.selected_junctions.insert(i);
                self.selected_junction = Some(i);
            }
            AnnotationDragTarget::NoConnect(i) => {
                self.selected_no_connects.insert(i);
                self.selected_no_connect = Some(i);
            }
            AnnotationDragTarget::PowerSymbol(i) => {
                self.selected_power_symbols.insert(i);
                self.selected_power_symbol = Some(i);
            }
            AnnotationDragTarget::TextItem(i) => {
                self.selected_text_items.insert(i);
                self.selected_text_item = Some(i);
            }
        }
        self.cancel_wire_tool();
    }

    fn annotation_drag_targets(&self, target: AnnotationDragTarget) -> Vec<AnnotationDragTarget> {
        match target {
            AnnotationDragTarget::NetLabel(i) => {
                let indices = if self.selected_net_labels.contains(&i) {
                    selected_indices(&self.selected_net_labels, self.selected_net_label)
                } else {
                    HashSet::from([i])
                };
                indices
                    .into_iter()
                    .map(AnnotationDragTarget::NetLabel)
                    .collect()
            }
            AnnotationDragTarget::Junction(i) => {
                let indices = if self.selected_junctions.contains(&i) {
                    selected_indices(&self.selected_junctions, self.selected_junction)
                } else {
                    HashSet::from([i])
                };
                indices
                    .into_iter()
                    .map(AnnotationDragTarget::Junction)
                    .collect()
            }
            AnnotationDragTarget::NoConnect(i) => {
                let indices = if self.selected_no_connects.contains(&i) {
                    selected_indices(&self.selected_no_connects, self.selected_no_connect)
                } else {
                    HashSet::from([i])
                };
                indices
                    .into_iter()
                    .map(AnnotationDragTarget::NoConnect)
                    .collect()
            }
            AnnotationDragTarget::PowerSymbol(i) => {
                let indices = if self.selected_power_symbols.contains(&i) {
                    selected_indices(&self.selected_power_symbols, self.selected_power_symbol)
                } else {
                    HashSet::from([i])
                };
                indices
                    .into_iter()
                    .map(AnnotationDragTarget::PowerSymbol)
                    .collect()
            }
            AnnotationDragTarget::TextItem(i) => {
                let indices = if self.selected_text_items.contains(&i) {
                    selected_indices(&self.selected_text_items, self.selected_text_item)
                } else {
                    HashSet::from([i])
                };
                indices
                    .into_iter()
                    .map(AnnotationDragTarget::TextItem)
                    .collect()
            }
        }
    }

    fn annotation_target_pos(&self, target: AnnotationDragTarget) -> Option<Pos2> {
        match target {
            AnnotationDragTarget::NetLabel(i) => self.net_labels.get(i).map(|label| label.pos),
            AnnotationDragTarget::Junction(i) => self.junctions.get(i).map(|junction| junction.pos),
            AnnotationDragTarget::PowerSymbol(i) => {
                self.power_symbols.get(i).map(|power| power.pos)
            }
            AnnotationDragTarget::NoConnect(i) => self.no_connects.get(i).map(|item| item.pos),
            AnnotationDragTarget::TextItem(i) => self.text_items.get(i).map(|item| item.pos),
        }
    }

    fn set_annotation_target_pos(&mut self, target: AnnotationDragTarget, pos: Pos2) {
        match target {
            AnnotationDragTarget::NetLabel(i) => {
                if let Some(label) = self.net_labels.get_mut(i) {
                    label.pos = pos;
                }
            }
            AnnotationDragTarget::Junction(i) => {
                if let Some(junction) = self.junctions.get_mut(i) {
                    junction.pos = pos;
                }
            }
            AnnotationDragTarget::PowerSymbol(i) => {
                if let Some(power) = self.power_symbols.get_mut(i) {
                    power.pos = pos;
                }
            }
            AnnotationDragTarget::NoConnect(i) => {
                if let Some(item) = self.no_connects.get_mut(i) {
                    item.pos = pos;
                }
            }
            AnnotationDragTarget::TextItem(i) => {
                if let Some(item) = self.text_items.get_mut(i) {
                    item.pos = pos;
                }
            }
        }
    }

    fn move_annotation_target_by_delta(&mut self, target: AnnotationDragTarget, delta: Vec2) {
        if let Some(pos) = self.annotation_target_pos(target) {
            self.set_annotation_target_pos(target, pos + delta);
        }
    }

    fn annotation_terminal_net(&self, target: AnnotationDragTarget) -> Option<String> {
        match target {
            AnnotationDragTarget::NetLabel(i) => {
                self.net_labels.get(i).map(|label| label.name.clone())
            }
            AnnotationDragTarget::PowerSymbol(i) => {
                self.power_symbols.get(i).map(|power| power.name.clone())
            }
            _ => None,
        }
    }

    /// Capture which wire-endpoint positions are attached to each moved
    /// annotation terminal, before the drag begins. Cheap — no document
    /// geometry snapshot and ZERO wire mutation (plan §2.2/§2.7): the incident
    /// wires are left untouched during the drag and rerouted once, at release,
    /// through the core engine (settle-at-commit, §3/§8 — same lifecycle as the
    /// P1 symbol drag).
    pub fn prepare_annotation_move(&mut self, target: AnnotationDragTarget) {
        let targets = self.annotation_drag_targets(target);
        let mut attachments = Vec::new();
        for target in targets {
            match target {
                AnnotationDragTarget::NetLabel(_)
                | AnnotationDragTarget::Junction(_)
                | AnnotationDragTarget::PowerSymbol(_) => {
                    let Some(pos) = self.annotation_target_pos(target) else {
                        continue;
                    };
                    let net = self.annotation_terminal_net(target);
                    let mut attach_points = if let Some(net) = net.as_deref() {
                        self.wire_endpoint_attach_points_near(pos, net)
                    } else {
                        vec![pos]
                    };
                    // Immovable symbol-pin anchors never settle to the moved
                    // terminal: only the terminal's own wire endpoints follow it
                    // (plan §2.3). A short pin→terminal stub would otherwise treat
                    // the pin end as an attach point and strip its anchor.
                    let pinned = self.pinned_wire_endpoints();
                    attach_points.retain(|point| {
                        !pinned
                            .iter()
                            .any(|pin| pin.distance(*point) <= VERTEX_JOIN_EPS)
                    });
                    if !attach_points
                        .iter()
                        .any(|point| point.distance(pos) <= VERTEX_JOIN_EPS)
                    {
                        attach_points.push(pos);
                    }
                    Self::dedup_wire_points(&mut attach_points);
                    attachments.push(AnnotationMoveAttachment {
                        target,
                        attach_points,
                    });
                }
                _ => {}
            }
        }
        self.annotation_move_snapshot = if attachments.is_empty() {
            None
        } else {
            Some(AnnotationMoveSnapshot { attachments })
        };
    }

    /// Settle-at-commit reroute (plan §3/§8): for each moved annotation
    /// terminal, rebuild its incident wire arms orthogonally through the core
    /// router (`core_route_segments` → `EditorCore::route_orthogonal` — the same
    /// path the symbol drag uses). Pin-anchor-scoped: only segments incident to
    /// the captured attach points move; no net-wide wipe, sanitize, or prune
    /// (plan §2.2/§2.3). A junction (or terminal sitting on a wire interior)
    /// splits the traversed wire into two arms meeting at the moved terminal.
    /// World positions of every wire endpoint that is anchored to a symbol pin.
    /// These are immovable during an annotation-terminal drag (plan §2.3).
    fn pinned_wire_endpoints(&self) -> Vec<Pos2> {
        let mut out = Vec::new();
        for seg in &self.wire_segments {
            if seg.start_pin.is_some() {
                out.push(seg.start);
            }
            if seg.end_pin.is_some() {
                out.push(seg.end);
            }
        }
        out
    }

    fn commit_annotation_terminal_reroute(&mut self, snapshot: &AnnotationMoveSnapshot) {
        for attachment in &snapshot.attachments {
            let Some(new_pos) = self.annotation_target_pos(attachment.target) else {
                continue;
            };
            for attach_point in &attachment.attach_points {
                self.reroute_incident_wire_arms(*attach_point, new_pos);
            }
        }
    }

    /// Reroute every wire arm incident to `attach_point` so it terminates at the
    /// moved terminal `new_pos`, via the core router. Endpoint-incident arms are
    /// re-routed from their far anchor; a wire passing through `attach_point` in
    /// its interior is split into two arms that both meet at `new_pos`.
    fn reroute_incident_wire_arms(&mut self, attach_point: Pos2, new_pos: Pos2) {
        let eps = VERTEX_JOIN_EPS;
        let originals = std::mem::take(&mut self.wire_segments);
        let mut kept = Vec::with_capacity(originals.len());
        let mut rerouted: Vec<WireSegment> = Vec::new();
        for seg in originals {
            let start_at = seg.start.distance(attach_point) <= eps;
            let end_at = seg.end.distance(attach_point) <= eps;
            if start_at && end_at {
                // Degenerate stub sitting on the terminal — drop it.
                continue;
            }
            if start_at {
                rerouted.extend(self.route_terminal_arm(
                    seg.end,
                    new_pos,
                    seg.end_pin.clone(),
                    &seg,
                ));
            } else if end_at {
                rerouted.extend(self.route_terminal_arm(
                    seg.start,
                    new_pos,
                    seg.start_pin.clone(),
                    &seg,
                ));
            } else if crate::util::dist_point_to_segment_px(attach_point, seg.start, seg.end) <= 4.0
            {
                rerouted.extend(self.route_terminal_arm(
                    seg.start,
                    new_pos,
                    seg.start_pin.clone(),
                    &seg,
                ));
                rerouted.extend(self.route_terminal_arm(
                    seg.end,
                    new_pos,
                    seg.end_pin.clone(),
                    &seg,
                ));
            } else {
                kept.push(seg);
            }
        }
        kept.extend(rerouted);
        self.wire_segments = kept;
    }

    /// One orthogonal arm from a fixed `far` anchor to the moved terminal `to`,
    /// routed by the core engine, preserving the far end's pin anchor + net.
    fn route_terminal_arm(
        &self,
        far: Pos2,
        to: Pos2,
        far_pin: Option<PinEndpoint>,
        template: &WireSegment,
    ) -> Vec<WireSegment> {
        if far.distance(to) <= VERTEX_JOIN_EPS {
            return Vec::new();
        }
        let far_exit = far_pin
            .as_ref()
            .and_then(|pin| self.pin_exit_orientation(pin));
        let mut segs =
            self.core_route_segments(far, to, &template.net, template.net_id, far_exit, None);
        if let Some(first) = segs.first_mut() {
            first.start_pin = far_pin;
        }
        segs
    }

    pub fn drag_annotation_by_delta(&mut self, target: AnnotationDragTarget, delta: Vec2) {
        if self.dragging_annotation != Some(target) {
            return;
        }
        let targets = self.annotation_drag_targets(target);
        match target {
            AnnotationDragTarget::NetLabel(_)
            | AnnotationDragTarget::Junction(_)
            | AnnotationDragTarget::PowerSymbol(_) => {
                if self.annotation_move_snapshot.is_none() {
                    self.prepare_annotation_move(target);
                }
                // Cheap preview: the annotation follows the pointer while its
                // incident wires stay put; the orthogonal route settles at
                // release via the core engine (plan §3/§8, like symbol drag).
                for target in targets {
                    self.move_annotation_target_by_delta(target, delta);
                }
            }
            AnnotationDragTarget::NoConnect(_) | AnnotationDragTarget::TextItem(_) => {
                for target in targets {
                    self.move_annotation_target_by_delta(target, delta);
                }
                self.refresh_wire_connectivity();
            }
        }
    }

    pub fn finish_annotation_drag(&mut self, target: AnnotationDragTarget) {
        if self.dragging_annotation.take() != Some(target) {
            return;
        }
        let targets = self.annotation_drag_targets(target);
        match target {
            AnnotationDragTarget::NetLabel(_)
            | AnnotationDragTarget::Junction(_)
            | AnnotationDragTarget::PowerSymbol(_) => {
                for target in targets.iter().copied() {
                    let Some(pos) = self.annotation_target_pos(target) else {
                        continue;
                    };
                    let snapped = self.snap_annotation_terminal(pos);
                    self.set_annotation_target_pos(target, snapped);
                }
                if let Some(snapshot) = self.annotation_move_snapshot.take() {
                    self.commit_annotation_terminal_reroute(&snapshot);
                }
                self.refresh_wire_connectivity();
            }
            AnnotationDragTarget::NoConnect(_) => {
                for target in targets {
                    let Some(pos) = self.annotation_target_pos(target) else {
                        continue;
                    };
                    let snapped = self.snap_annotation_terminal(pos);
                    self.set_annotation_target_pos(target, snapped);
                }
                self.refresh_wire_connectivity();
            }
            AnnotationDragTarget::TextItem(_) => {
                for target in targets {
                    let Some(pos) = self.annotation_target_pos(target) else {
                        continue;
                    };
                    self.set_annotation_target_pos(target, snap_world_pos(pos));
                }
                self.refresh_wire_connectivity();
            }
        }
    }

    fn wire_endpoint_attach_points_near(&self, terminal: Pos2, terminal_net: &str) -> Vec<Pos2> {
        let mut same_net = Vec::new();
        let mut nearest_fallback: Option<(Pos2, f32)> = None;
        for seg in &self.wire_segments {
            for point in [seg.start, seg.end] {
                let distance = point.distance(terminal);
                if distance > NAMED_TERMINAL_ATTACH_RADIUS {
                    continue;
                }
                if terminal_net_matches(&seg.net, terminal_net) {
                    same_net.push(point);
                } else if nearest_fallback
                    .as_ref()
                    .map(|(_, best)| distance < *best)
                    .unwrap_or(true)
                {
                    nearest_fallback = Some((point, distance));
                }
            }
        }
        if !same_net.is_empty() {
            Self::dedup_wire_points(&mut same_net);
            same_net
        } else {
            nearest_fallback
                .map(|(point, _)| vec![point])
                .unwrap_or_default()
        }
    }

    fn dedup_wire_points(points: &mut Vec<Pos2>) {
        let mut deduped = Vec::new();
        for point in points.drain(..) {
            if !deduped
                .iter()
                .any(|existing: &Pos2| existing.distance(point) <= VERTEX_JOIN_EPS)
            {
                deduped.push(point);
            }
        }
        *points = deduped;
    }

    /// Attach freshly placed sidebar terminals (labels, power, junctions) to the
    /// wires they land on, through the SAME core path annotation-MOVE uses
    /// (`reroute_incident_wire_arms` → `route_terminal_arm` →
    /// `EditorCore::route_orthogonal`, plan §3): a terminal on a wire interior
    /// splits it into two arms meeting at the terminal; endpoint-incident arms
    /// re-route orthogonally to the terminal. Pin-anchor-scoped — no net-wide
    /// wipe, sanitize, or prune (plan §2.2/§2.3). The split + junction round-trip
    /// to core `SplitEdge`/`AddJunction` at `commit_projection`. Replaces the
    /// deleted native `materialize_wire_vertex_at` / `normalize_wire_segments`.
    fn attach_placed_annotation_terminals(&mut self, terminals: Vec<Pos2>) {
        for pos in terminals {
            let pos = self.snap_world(pos);
            self.reroute_incident_wire_arms(pos, pos);
        }
        self.refresh_wire_connectivity();
    }

    pub fn inherited_wire_net(&self) -> String {
        if let Some(from) = &self.wire_drag_from {
            for seg in &self.wire_segments {
                if seg.start_pin.as_ref() == Some(from) || seg.end_pin.as_ref() == Some(from) {
                    return seg.net.clone();
                }
            }
        }
        if let Some(net) = self.wire_chain_net_hint.as_deref() {
            if !net.trim().is_empty() {
                return net.trim().to_string();
            }
        }
        if let Some(start) = self.wire_chain_segment_start {
            // Segment list can be rebuilt/cleared (symbol-move repair) while a
            // wire-chain index still points past the end — never panic here.
            if start < self.wire_segments.len() {
                for seg in &self.wire_segments[start..] {
                    if !seg.net.is_empty() {
                        return seg.net.clone();
                    }
                }
            }
        }
        let n = self.new_wire_net.trim();
        if n.is_empty() {
            DEFAULT_NET_NAME.to_string()
        } else {
            n.to_string()
        }
    }

    fn net_id_for_wire_route(&self, a: &PinEndpoint, b: &PinEndpoint) -> uuid::Uuid {
        self.wire_segments
            .iter()
            .find(|s| {
                s.start_pin.as_ref().is_some_and(|p| p == a)
                    || s.end_pin.as_ref().is_some_and(|p| p == a)
                    || s.start_pin.as_ref().is_some_and(|p| p == b)
                    || s.end_pin.as_ref().is_some_and(|p| p == b)
            })
            .map(|s| s.net_id)
            .unwrap_or_else(uuid::Uuid::new_v4)
    }

    pub fn push_wire_between(&mut self, a: PinEndpoint, b: PinEndpoint, net: String) {
        let net_id = self.net_id_for_wire_route(&a, &b);
        self.push_wire_between_with_net_id(a, b, net, net_id);
    }

    /// Pin-to-pin hop that keeps a caller-chosen net identity (snapshot rebuilds).
    fn push_wire_between_with_net_id(
        &mut self,
        a: PinEndpoint,
        b: PinEndpoint,
        net: String,
        net_id: Uuid,
    ) {
        let (Some(pa), Some(pb)) = (self.endpoint_world(&a), self.endpoint_world(&b)) else {
            return;
        };
        self.remove_segments_between_pins(&a, &b, net_id);
        self.push_segments_between_with_exits(pa, pb, net, Some(a), Some(b), Some(net_id));
    }

    pub fn push_generated_net(&mut self, endpoints: Vec<PinEndpoint>, net: String) -> usize {
        let mut pins = Vec::new();
        for endpoint in endpoints {
            if pins.contains(&endpoint) || self.endpoint_world(&endpoint).is_none() {
                continue;
            }
            pins.push(endpoint);
        }

        // Real-tool connectivity (#160 Phase 1): power rails and far-apart
        // signal nets connect BY NAME (power symbols / net labels) — no drawn
        // wires across the sheet, no median hub, no floating junctions. Only
        // local, low-span nets are drawn as wires.
        if self.should_connect_net_by_name(&pins, &net) {
            return self.connect_net_by_name(&pins, &net);
        }

        match pins.len() {
            0 | 1 => 0,
            2 => {
                let before = self.wire_segments.len();
                self.push_wire_between(pins[0].clone(), pins[1].clone(), net);
                usize::from(self.wire_segments.len() > before)
            }
            _ => {
                // Pairwise MST hops — never a median trunk through symbol bodies
                // (that created the SW→through-R→D pre-state in series through-body shorts).
                self.route_multi_pin_as_pairwise_hops(&pins, &net)
            }
        }
    }

    /// Connect 3+ pins as a distance MST of orthogonal pin-to-pin hops.
    fn route_multi_pin_as_pairwise_hops(&mut self, pins: &[PinEndpoint], net: &str) -> usize {
        if pins.len() < 2 {
            return 0;
        }
        let positions: Vec<(usize, Pos2)> = pins
            .iter()
            .enumerate()
            .filter_map(|(i, p)| self.endpoint_world(p).map(|pos| (i, pos)))
            .collect();
        if positions.len() < 2 {
            return 0;
        }
        // Kruskal MST on pin indices.
        let mut edges: Vec<(f32, usize, usize)> = Vec::new();
        for i in 0..positions.len() {
            for j in (i + 1)..positions.len() {
                let d = positions[i].1.distance(positions[j].1);
                edges.push((d, positions[i].0, positions[j].0));
            }
        }
        edges.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut parent: Vec<usize> = (0..pins.len()).collect();
        fn find(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        let mut routed = 0usize;
        for (_, a, b) in edges {
            let pa = find(&mut parent, a);
            let pb = find(&mut parent, b);
            if pa == pb {
                continue;
            }
            parent[pa] = pb;
            let before = self.wire_segments.len();
            self.push_wire_between(pins[a].clone(), pins[b].clone(), net.to_string());
            if self.wire_segments.len() > before {
                routed += 1;
            }
            if routed + 1 >= positions.len() {
                break;
            }
        }
        routed
    }

    /// Phase 1 classifier (#160): a net connects by NAME (net labels / power
    /// symbols) rather than drawn wires when it's a power rail, or a signal net
    /// whose pins are spread far apart (drawing it would cross the sheet and
    /// produce spaghetti). Local, low-span nets are still drawn as wires.
    fn should_connect_net_by_name(&self, pins: &[PinEndpoint], net: &str) -> bool {
        if pins.is_empty() {
            return false;
        }
        if looks_like_power_net(net) {
            return true;
        }
        if pins.len() < 2 {
            return false;
        }
        let pts: Vec<Pos2> = pins.iter().filter_map(|p| self.endpoint_world(p)).collect();
        if pts.len() < 2 {
            return false;
        }
        let (mut min, mut max) = (pts[0], pts[0]);
        for p in &pts {
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
        }
        let span = (max.x - min.x).max(max.y - min.y);
        span > FAR_NET_SPAN_GRIDS * crate::canvas::GRID_PX
    }

    /// Connect a net by name: each pin gets a short stub + a net label (signal)
    /// or power symbol (rail) at the stub end, like KiCad/Altium. No long wires,
    /// no hub junctions. Returns the number of pins connected.
    fn connect_net_by_name(&mut self, pins: &[PinEndpoint], net: &str) -> usize {
        let is_power = looks_like_power_net(net);
        let net_id = self.route_net_id(pins.first());
        let mut connected = 0;
        for pin in pins {
            let Some(pin_pos) = self.endpoint_world(pin) else {
                continue;
            };
            let exit = self
                .pin_exit_orientation(pin)
                .map(orientation_to_vec2)
                .unwrap_or(Vec2::new(1.0, 0.0));
            let snapped = self.snap_world(pin_pos + exit * crate::canvas::GRID_PX);
            // Orthogonality is a core invariant: snapping both axes makes the
            // stub diagonal when the pin sits off-grid, and one diagonal edge
            // gets the whole projection rejected. Only the along-exit axis
            // takes the snapped value; the perpendicular axis stays on the pin.
            let stub_end = if exit.x.abs() > exit.y.abs() {
                Pos2::new(snapped.x, pin_pos.y)
            } else {
                Pos2::new(pin_pos.x, snapped.y)
            };
            if (stub_end - pin_pos).length() < 1.0 {
                continue;
            }
            let mut seg = WireSegment::new(pin_pos, stub_end, net.to_string());
            seg.net_id = net_id;
            seg.start_pin = Some(pin.clone());
            self.wire_segments.push(seg);
            if is_power {
                self.power_symbols.push(PowerSymbol {
                    id: Uuid::new_v4(),
                    name: net.to_string(),
                    pos: stub_end,
                });
            } else {
                // Global so same-named labels connect across the sheet by name
                // (Local labels only cross-link via hierarchical ports — see
                // connectivity::rebuild). This is what makes the by-name net
                // actually electrically one net.
                self.net_labels.push(NetLabel {
                    id: Uuid::new_v4(),
                    name: net.to_string(),
                    pos: stub_end,
                    kind: tokito::models::NetLabelKind::Global,
                    rotation_deg: 0.0,
                });
            }
            connected += 1;
        }
        connected
    }

    /// Pin-to-pin wiring is always pairwise: after a pin lands, stop chaining so
    /// the next click starts a fresh route instead of extending A→B→C.
    fn reset_wire_chain_after_pin_commit(&mut self) {
        self.wire_drag_from = None;
        self.wire_chain_segment_start = None;
        self.wire_chain_last = None;
        self.wire_chain_net_hint = None;
        self.wire_chain_start_hier = None;
    }

    /// P4: start a wire chain on a sheet-symbol pin or hierarchical port. The
    /// anchor is stamped onto the first segment when the chain commits.
    pub fn start_wire_from_hier(
        &mut self,
        point: Pos2,
        net: String,
        anchor: crate::canvas::HierAnchorRef,
    ) {
        self.start_wire_from_named_terminal(point, net);
        self.wire_chain_start_hier = Some(anchor);
    }

    /// P4: finish a wire chain on a sheet-symbol pin or hierarchical port. Tags
    /// the terminal segment's endpoint (and any pending start terminal) with its
    /// hier anchor so the core binds the wire to that boundary crossing. Returns
    /// true when a chain was committed (false when it merely started one).
    pub fn finish_wire_at_hier(
        &mut self,
        point: Pos2,
        net: String,
        anchor: crate::canvas::HierAnchorRef,
    ) -> bool {
        let point = self.snap_world(point);
        let net = net.trim().to_string();
        if !self.wire_chain_active() {
            self.start_wire_from_hier(point, net, anchor);
            return false;
        }
        let chain_start = self.wire_chain_segment_start;
        let _ = self.append_wire_point(point, net.clone());
        if let Some(start) = chain_start.filter(|s| *s < self.wire_segments.len()) {
            if !net.is_empty() {
                for seg in &mut self.wire_segments[start..] {
                    seg.net = net.clone();
                }
            }
            if let Some(a) = self.wire_chain_start_hier.take() {
                self.wire_segments[start].start_hier = Some(a);
            }
            if let Some(last) = self.wire_segments.last_mut() {
                last.end = point;
                last.end_hier = Some(anchor);
            }
        }
        self.reset_wire_chain_after_pin_commit();
        true
    }

    /// Finish a wire chain at a pin. Keeps user-placed bends from in-progress clicks.
    pub fn commit_wire_to_pin(&mut self, from: PinEndpoint, to: PinEndpoint, net: String) {
        let chain_start = self.wire_chain_segment_start;
        let has_chain = chain_start
            .map(|s| s < self.wire_segments.len())
            .unwrap_or(false);

        if has_chain {
            let chain_start = chain_start.unwrap();
            let net_id = self.net_id_for_wire_route(&from, &to);
            let from_world = self.endpoint_world(&from);
            let to_world = self.endpoint_world(&to);
            if let Some(to_world) = to_world {
                let route_start = self
                    .wire_chain_last
                    .or_else(|| self.wire_segments.last().map(|s| s.end));
                if let Some(route_start) = route_start {
                    if route_start.distance(to_world) > 0.5 {
                        self.push_segments_between_with_exits(
                            route_start,
                            to_world,
                            net.clone(),
                            None,
                            Some(to.clone()),
                            Some(net_id),
                        );
                    } else if let Some(last) = self.wire_segments.last_mut() {
                        last.end = to_world;
                        last.end_pin = Some(to.clone());
                    }
                }
            }
            if let Some(first) = self.wire_segments.get_mut(chain_start) {
                first.start_pin = Some(from.clone());
                if let Some(from_world) = from_world {
                    first.start = from_world;
                }
                if let Some(a) = self.wire_chain_start_hier.take() {
                    first.start_hier = Some(a);
                }
            }
            for seg in &mut self.wire_segments[chain_start..] {
                seg.net_id = net_id;
                seg.net = net.clone();
            }
        } else {
            self.discard_wire_chain();
            self.push_wire_between(from, to.clone(), net);
        }

        self.reset_wire_chain_after_pin_commit();
    }

    pub fn start_wire_from_pin(&mut self, pin: PinEndpoint) {
        self.wire_drag_from = Some(pin.clone());
        self.wire_chain_last = self.endpoint_world(&pin);
        self.wire_chain_segment_start = Some(self.wire_segments.len());
        self.wire_chain_net_hint = None;
    }

    pub fn start_wire_from_point(&mut self, point: Pos2) {
        let point = self.snap_world(point);
        self.wire_drag_from = None;
        self.wire_chain_last = Some(point);
        self.wire_chain_segment_start = Some(self.wire_segments.len());
        self.wire_chain_net_hint = None;
    }

    pub fn start_wire_from_named_terminal(&mut self, point: Pos2, net: String) {
        let point = self.snap_world(point);
        self.wire_drag_from = None;
        self.wire_chain_last = Some(point);
        self.wire_chain_segment_start = Some(self.wire_segments.len());
        self.wire_chain_net_hint = Some(net.trim().to_string()).filter(|net| !net.is_empty());
    }

    pub fn retag_wire_chain_net(&mut self, net: &str) {
        let net = net.trim();
        if net.is_empty() {
            return;
        }
        if let Some(start) = self.wire_chain_segment_start {
            if start < self.wire_segments.len() {
                for seg in &mut self.wire_segments[start..] {
                    seg.net = net.to_string();
                }
            }
        }
        self.wire_chain_net_hint = Some(net.to_string());
    }

    pub fn finish_wire_at_named_terminal(&mut self, point: Pos2, net: String) {
        let point = self.snap_world(point);
        let net = net.trim().to_string();
        if net.is_empty() {
            return;
        }

        if !self.wire_chain_active() {
            self.start_wire_from_named_terminal(point, net);
            return;
        }

        let chain_start = self.wire_chain_segment_start;
        let _ = self.append_wire_point(point, net.clone());
        if let Some(start) = chain_start.filter(|start| *start <= self.wire_segments.len()) {
            for seg in &mut self.wire_segments[start..] {
                seg.net = net.clone();
            }
        }
        self.wire_drag_from = None;
        self.wire_chain_last = Some(point);
        self.wire_chain_segment_start = Some(self.wire_segments.len());
        self.wire_chain_net_hint = Some(net);
    }

    pub fn append_wire_point(&mut self, point: Pos2, net: String) -> bool {
        let point = self.snap_world(point);
        let Some(start) = self.wire_chain_last else {
            self.start_wire_from_point(point);
            return false;
        };
        if start.distance(point) <= 0.5 {
            return false;
        }
        let before = self.wire_segments.len();
        let starts_from_pin = self.wire_chain_segment_start == Some(self.wire_segments.len())
            && self.wire_drag_from.is_some();
        let start_pin = if starts_from_pin {
            self.wire_drag_from.clone()
        } else {
            None
        };
        let added = self.push_segments_between_with_exits(start, point, net, start_pin, None, None);
        if added {
            self.wire_chain_last = Some(self.wire_segments.last().map(|s| s.end).unwrap_or(point));
        }
        self.wire_segments.len() > before
    }

    pub fn finish_wire_at_pin(&mut self, pin: PinEndpoint, net: String) {
        if let Some(from) = self.wire_drag_from.clone() {
            if from != pin {
                self.commit_wire_to_pin(from, pin, net);
            }
            return;
        }

        let Some(to_world) = self.endpoint_world(&pin) else {
            return;
        };
        if self.wire_chain_active() {
            let Some(start) = self.wire_chain_last else {
                return;
            };
            let appended = self.push_segments_between_with_exits(
                start,
                to_world,
                net.clone(),
                None,
                Some(pin.clone()),
                None,
            );
            if appended {
                if let Some(last) = self.wire_segments.last_mut() {
                    last.net = net;
                }
            } else if self
                .wire_chain_last
                .is_some_and(|last| last.distance(to_world) <= 0.5)
            {
                if let Some(last) = self.wire_segments.last_mut() {
                    last.end = to_world;
                    last.end_pin = Some(pin.clone());
                    last.net = net;
                }
                self.reset_wire_chain_after_pin_commit();
                return;
            } else {
                return;
            }
            self.reset_wire_chain_after_pin_commit();
        } else {
            self.start_wire_from_pin(pin);
        }
    }

    pub fn ensure_wire_attachment_point(&mut self, seg_idx: usize, point: Pos2) -> Pos2 {
        let Some(seg) = self.wire_segments.get(seg_idx).cloned() else {
            return self.snap_world(point);
        };
        let point = self.snap_world(point);
        if point.distance(seg.start) <= crate::canvas::VERTEX_JOIN_EPS
            || point.distance(seg.end) <= crate::canvas::VERTEX_JOIN_EPS
        {
            return if point.distance(seg.start) <= point.distance(seg.end) {
                seg.start
            } else {
                seg.end
            };
        }
        // Split the existing wire at the colinear attach point into two arms
        // meeting at `point`, routed by the core engine and spliced in place so
        // the temp chain's tail ordering and `wire_chain_segment_start` index
        // stay valid mid-gesture. The split + junction round-trip to core
        // `SplitEdge`/`AddJunction` at commit via `commit_projection` (plan §3);
        // no direct SplitEdge command is authored here (the projection is the
        // gesture-time truth). Colinear points route straight, so this is a pure
        // cut with no route invention — it replaces `canvas::split_wire_segment`.
        let mut arms = self.core_route_segments(seg.start, point, &seg.net, seg.net_id, None, None);
        let tail = self.core_route_segments(point, seg.end, &seg.net, seg.net_id, None, None);
        if arms.is_empty() || tail.is_empty() {
            return point;
        }
        if let Some(head) = arms.first_mut() {
            head.id = seg.id;
            head.start_pin = seg.start_pin.clone();
        }
        arms.extend(tail);
        if let Some(last) = arms.last_mut() {
            last.end_pin = seg.end_pin.clone();
        }
        let added = arms.len().saturating_sub(1);
        self.wire_segments.splice(seg_idx..=seg_idx, arms);
        if let Some(start) = self.wire_chain_segment_start {
            if seg_idx < start {
                self.wire_chain_segment_start = Some(start + added);
            }
        }
        if !self.junctions.iter().any(|j| j.pos.distance(point) <= 4.0) {
            self.junctions.push(Junction::at(point));
        }
        point
    }

    pub fn discard_wire_chain(&mut self) {
        if let Some(snapshot) = self.pending_edit_snapshot.take() {
            self.restore_snapshot(snapshot);
        } else if let Some(start) = self.wire_chain_segment_start {
            self.wire_segments
                .truncate(start.min(self.wire_segments.len()));
        }
        self.wire_chain_segment_start = None;
        self.wire_chain_last = None;
        self.wire_chain_net_hint = None;
        self.wire_chain_start_hier = None;
    }

    pub fn cancel_wire_tool(&mut self) {
        if self.wire_chain_active() {
            self.discard_wire_chain();
        } else {
            self.wire_chain_segment_start = None;
            self.wire_chain_last = None;
            self.wire_chain_net_hint = None;
        }
        self.wire_drag_from = None;
    }

    // --- P5 bus tool: click-routed bus polyline (mirrors the wire chain UX) ---

    /// Whether a bus chain is being drawn.
    pub fn bus_chain_active(&self) -> bool {
        !self.bus_chain_points.is_empty()
    }

    /// Start a bus chain at `point` with a canonical `BusName` string (already
    /// parsed by the caller). No-op if a chain is already active.
    pub fn start_bus_chain(&mut self, point: Pos2, name: String) {
        if self.bus_chain_active() {
            return;
        }
        self.bus_chain_points = vec![self.snap_world(point)];
        self.bus_chain_name = Some(name);
    }

    /// Append a corner to the in-progress bus chain, inserting an orthogonal
    /// L-bend when the new point is diagonal from the last one (bus edges must be
    /// axis-aligned, like the wire router's manhattan segments).
    pub fn append_bus_point(&mut self, point: Pos2) {
        let point = self.snap_world(point);
        let Some(&last) = self.bus_chain_points.last() else {
            return;
        };
        if last.distance(point) <= 0.5 {
            return;
        }
        // Diagonal move: bend horizontally first, then vertically (KiCad-style).
        if (last.x - point.x).abs() > 0.5 && (last.y - point.y).abs() > 0.5 {
            self.bus_chain_points.push(Pos2::new(point.x, last.y));
        }
        self.bus_chain_points.push(point);
    }

    /// Finish the in-progress bus chain: build a `BusPathProj` from its corners
    /// (each consecutive pair is one orthogonal edge) and add it to the
    /// projection. Returns true when a bus with at least one edge was produced.
    pub fn finish_bus_chain(&mut self) -> bool {
        let points = std::mem::take(&mut self.bus_chain_points);
        let name = self.bus_chain_name.take();
        let (Some(name), true) = (name, points.len() >= 2) else {
            return false;
        };
        let mut edges = Vec::new();
        for pair in points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a.distance(b) <= 0.5 {
                continue;
            }
            edges.push(BusEdgeProj {
                id: Uuid::new_v4(),
                start: a,
                end: b,
            });
        }
        if edges.is_empty() {
            return false;
        }
        self.bus_paths.push(BusPathProj {
            id: Uuid::new_v4(),
            name,
            edges,
        });
        true
    }

    /// Discard the in-progress bus chain (Escape).
    pub fn cancel_bus_chain(&mut self) {
        self.bus_chain_points.clear();
        self.bus_chain_name = None;
    }

    /// Partition selected bus-path indices into (deletable, refused) — a bus is
    /// refused while any ripper still taps it (core `BusPathInUse`).
    fn deletable_bus_paths(&self, selected: HashSet<usize>) -> (HashSet<usize>, usize) {
        let mut deletable = HashSet::new();
        let mut refused = 0usize;
        for index in selected {
            let Some(bus) = self.bus_paths.get(index) else {
                continue;
            };
            if self.bus_entries.iter().any(|entry| entry.bus == bus.id) {
                refused += 1;
            } else {
                deletable.insert(index);
            }
        }
        (deletable, refused)
    }

    /// Partition selected ripper indices into (deletable, refused) — a ripper is
    /// refused while a wire still anchors to it (core `BusEntryInUse`).
    fn deletable_bus_entries(&self, selected: HashSet<usize>) -> (HashSet<usize>, usize) {
        let mut deletable = HashSet::new();
        let mut refused = 0usize;
        for index in selected {
            let Some(entry) = self.bus_entries.get(index) else {
                continue;
            };
            let anchor = crate::canvas::HierAnchorRef::BusEntry(entry.id);
            let wired = self.wire_segments.iter().any(|seg| {
                seg.start_hier.as_ref() == Some(&anchor) || seg.end_hier.as_ref() == Some(&anchor)
            });
            if wired {
                refused += 1;
            } else {
                deletable.insert(index);
            }
        }
        (deletable, refused)
    }

    fn set_bus_delete_refusal(&mut self, paths: usize, entries: usize) {
        self.bus_delete_refusal = match (paths, entries) {
            (0, 0) => None,
            (p, 0) => Some(format!(
                "{p} bus{} still tapped by a ripper — remove the rippers first.",
                if p == 1 { "" } else { "es" }
            )),
            (0, e) => Some(format!(
                "{e} ripper{} still wired — disconnect the wire first.",
                if e == 1 { "" } else { "s" }
            )),
            (p, e) => Some(format!(
                "{p} bus(es) still tapped and {e} ripper(s) still wired — \
                 remove the dependents first."
            )),
        };
    }

    /// Take the pending bus-delete refusal note (for the app to toast).
    pub fn take_bus_delete_refusal(&mut self) -> Option<String> {
        self.bus_delete_refusal.take()
    }

    /// Take the count of rippers skipped by the last paste/duplicate because
    /// their bus was not in the copied selection (for the app to toast).
    pub fn take_paste_ripper_skips(&mut self) -> usize {
        std::mem::take(&mut self.paste_ripper_skips)
    }

    // --- P5 ripper tool: tap a bus member with a ripper ---

    /// Open the ripper member-picker for the bus at projection index `bus_index`,
    /// anchored at `bus_point` (a point on one of its edges). No-op if the bus's
    /// name is not parseable (should not happen for a real projected bus).
    pub fn open_ripper_picker(&mut self, bus_index: usize, bus_point: Pos2) {
        let Some(bus) = self.bus_paths.get(bus_index) else {
            return;
        };
        let Ok(name) = tokito_schematic_core::BusName::parse(&bus.name) else {
            return;
        };
        let bus_point = self.snap_world(bus_point);
        // Offset perpendicular to the tapped edge by one grid (down for a
        // horizontal edge, right for a vertical one).
        let horizontal = bus
            .edges
            .iter()
            .find(|e| point_on_segment(bus_point, e.start, e.end))
            .map(|e| (e.start.y - e.end.y).abs() <= 0.5)
            .unwrap_or(true);
        let wire_offset = if horizontal {
            Vec2::new(0.0, GRID_PX)
        } else {
            Vec2::new(GRID_PX, 0.0)
        };
        self.pending_ripper = Some(PendingRipper {
            bus_id: bus.id,
            bus_name: bus.name.clone(),
            bus_point,
            wire_offset,
            members: name.member_nets(),
        });
    }

    /// Place a ripper tapping `member` on the pending bus, with `wire_point` one
    /// grid off the bus. Clears the picker. Returns true when a ripper was added.
    pub fn place_ripper(&mut self, member: &str) -> bool {
        let Some(pending) = self.pending_ripper.take() else {
            return false;
        };
        let wire_point = self.snap_world(pending.bus_point + pending.wire_offset);
        self.bus_entries.push(BusEntryProj {
            id: Uuid::new_v4(),
            bus: pending.bus_id,
            member: member.to_string(),
            bus_point: pending.bus_point,
            wire_point,
        });
        true
    }

    /// Dismiss the ripper picker without placing anything.
    pub fn cancel_ripper_picker(&mut self) {
        self.pending_ripper = None;
    }

    /// Abandon an in-progress ripper drag, reverting the uncommitted preview
    /// (the ripper's points and any wire endpoints dragged along with it) to the
    /// projection captured at drag start. Nothing was committed, so this is a
    /// pure projection restore — same contract as `discard_wire_chain`.
    /// Returns true when a drag was actually cancelled.
    pub fn cancel_ripper_drag(&mut self) -> bool {
        if self.dragging_ripper.take().is_none() {
            return false;
        }
        if let Some(snapshot) = self.pending_edit_snapshot.take() {
            self.restore_snapshot(snapshot);
        }
        true
    }

    /// P5: cheap live preview of a ripper drag — slide the projection ripper's
    /// bus point onto its bus under `cursor`, carry the wire point by the same
    /// offset, and drag anchored wire endpoints to follow (no commit).
    pub fn preview_ripper_drag(&mut self, entry_index: usize, cursor: Pos2) {
        let Some(entry) = self.bus_entries.get(entry_index).cloned() else {
            return;
        };
        let Some(bus) = self.bus_paths.iter().find(|b| b.id == entry.bus) else {
            return;
        };
        let mut best: Option<(Pos2, f32)> = None;
        for edge in &bus.edges {
            let p = project_point_onto_orthogonal(cursor, edge.start, edge.end);
            let d = p.distance(cursor);
            if best.as_ref().is_none_or(|(_, bd)| d < *bd) {
                best = Some((p, d));
            }
        }
        let Some((bus_point, _)) = best else {
            return;
        };
        let bus_point = self.snap_world(bus_point);
        let offset = entry.wire_point - entry.bus_point;
        let wire_point = self.snap_world(bus_point + offset);
        self.bus_entries[entry_index].bus_point = bus_point;
        self.bus_entries[entry_index].wire_point = wire_point;
        let anchor = crate::canvas::HierAnchorRef::BusEntry(entry.id);
        for seg in &mut self.wire_segments {
            if seg.start_hier.as_ref() == Some(&anchor) {
                seg.start = wire_point;
            }
            if seg.end_hier.as_ref() == Some(&anchor) {
                seg.end = wire_point;
            }
        }
    }

    /// P5: move a committed ripper by sliding its bus point onto the nearest
    /// point of its bus under `cursor` (keeping it on real copper) and carrying
    /// the wire point by the same offset, committed via the core `MoveBusEntry`
    /// (anchored wires follow the wire point). Reverts on rejection.
    pub fn move_ripper(&mut self, entry_index: usize, cursor: Pos2) -> bool {
        let Some(entry) = self.bus_entries.get(entry_index).cloned() else {
            return false;
        };
        let Some(bus) = self.bus_paths.iter().find(|b| b.id == entry.bus) else {
            return false;
        };
        let mut best: Option<(Pos2, f32)> = None;
        for edge in &bus.edges {
            let p = project_point_onto_orthogonal(cursor, edge.start, edge.end);
            let d = p.distance(cursor);
            if best.as_ref().is_none_or(|(_, bd)| d < *bd) {
                best = Some((p, d));
            }
        }
        let Some((bus_point, _)) = best else {
            return false;
        };
        let bus_point = self.snap_world(bus_point);
        let offset = entry.wire_point - entry.bus_point;
        let wire_point = self.snap_world(bus_point + offset);
        let sheet = tokito_schematic_core::SheetId::new(self.active_sheet_id.clone());
        let entry_id = tokito_schematic_core::BusEntryId::new(entry.id);
        let stable = self.stable_selection();
        self.pending_edit_snapshot = None;
        let ok = self
            .core
            .commit_bus_entry_move(
                &sheet,
                entry_id,
                world_point(bus_point),
                world_point(wire_point),
            )
            .map_err(|e| self.last_core_error = Some(e.to_string()))
            .is_ok();
        if ok {
            self.last_core_error = None;
        }
        self.restore_projection_from_core();
        self.restore_stable_selection(stable);
        // Keep the ripper selected across the reproject by id.
        if let Some(i) = self.bus_entries.iter().position(|e| e.id == entry.id) {
            self.selected_bus_entries.insert(i);
            self.selected_bus_entry = Some(i);
        }
        ok
    }

    /// P5: re-parse and rename the bus at projection index `bus_index` via the
    /// core `RenameBus`. Returns false (leaving the document untouched) on an
    /// invalid name; stale rippers surface `BusEntryMemberNotInBus` — never
    /// cascaded. Keeps the bus selected across the reproject.
    pub fn rename_bus(&mut self, bus_index: usize, new_name: &str) -> bool {
        let Some(bus) = self.bus_paths.get(bus_index) else {
            return false;
        };
        let bus_uuid = bus.id;
        let bus_id = tokito_schematic_core::BusPathId::new(bus_uuid);
        let sheet = tokito_schematic_core::SheetId::new(self.active_sheet_id.clone());
        let stable = self.stable_selection();
        match self
            .core
            .commit_bus_rename(&sheet, bus_id, new_name.trim().to_string())
        {
            Ok(()) => {
                self.last_core_error = None;
                self.restore_projection_from_core();
                self.restore_stable_selection(stable);
                if let Some(i) = self.bus_paths.iter().position(|b| b.id == bus_uuid) {
                    self.selected_bus_paths.insert(i);
                    self.selected_bus_path = Some(i);
                }
                true
            }
            Err(error) => {
                self.last_core_error = Some(error.to_string());
                false
            }
        }
    }

    pub fn push_segments_between(&mut self, start: Pos2, end: Pos2, net: String) {
        self.push_segments_between_with_exits(start, end, net, None, None, None);
    }

    fn route_net_id(&self, start_pin: Option<&PinEndpoint>) -> uuid::Uuid {
        if let Some(chain_start) = self.wire_chain_segment_start {
            if let Some(seg) = self.wire_segments.get(chain_start) {
                return seg.net_id;
            }
        }
        if let Some(pin) = start_pin {
            if let Some(seg) = self.wire_segments.iter().find(|s| {
                s.start_pin.as_ref().is_some_and(|p| p == pin)
                    || s.end_pin.as_ref().is_some_and(|p| p == pin)
            }) {
                return seg.net_id;
            }
        }
        uuid::Uuid::new_v4()
    }

    /// Orthogonal wire geometry between two world points, routed by the core
    /// engine (obstacle-aware, KiCad-style pin standoff resolved by position).
    /// This is the sole native wire-routing entry point — it replaces the
    /// deleted `canvas::manhattan_segments_with_exits`. Pin exits and body
    /// avoidance come from `EditorCore::route_orthogonal` (plan §3, §4).
    /// Orthogonal wire-tool preview polyline from the core router (plan §3, §8).
    /// Read-only; used by the rubber-band overlay. `start_pin` supplies the pin
    /// standoff when the chain starts at a pin.
    pub fn preview_route_points(
        &self,
        start: Pos2,
        end: Pos2,
        start_pin: Option<&PinEndpoint>,
    ) -> Vec<Pos2> {
        let sheet = tokito_schematic_core::SheetId::new(self.active_sheet_id.clone());
        let s = tokito_schematic_core::Point::new(start.x.round() as i64, start.y.round() as i64);
        let e = tokito_schematic_core::Point::new(end.x.round() as i64, end.y.round() as i64);
        if s == e {
            return Vec::new();
        }
        let start_exit = start_pin.and_then(|pin| self.pin_exit_orientation(pin));
        self.core
            .route_orthogonal(&sheet, s, e, start_exit, None)
            .into_iter()
            .map(|p| Pos2::new(p.x as f32, p.y as f32))
            .collect()
    }

    fn core_route_segments(
        &self,
        start: Pos2,
        end: Pos2,
        net: &str,
        net_id: Uuid,
        start_exit: Option<tokito_schematic_core::Orientation>,
        end_exit: Option<tokito_schematic_core::Orientation>,
    ) -> Vec<WireSegment> {
        let sheet = tokito_schematic_core::SheetId::new(self.active_sheet_id.clone());
        let s = tokito_schematic_core::Point::new(start.x.round() as i64, start.y.round() as i64);
        let e = tokito_schematic_core::Point::new(end.x.round() as i64, end.y.round() as i64);
        if s == e {
            return Vec::new();
        }
        let points = self
            .core
            .route_orthogonal(&sheet, s, e, start_exit, end_exit);
        let mut out = Vec::new();
        for pair in points.windows(2) {
            if pair[0] == pair[1] {
                continue;
            }
            let a = Pos2::new(pair[0].x as f32, pair[0].y as f32);
            let b = Pos2::new(pair[1].x as f32, pair[1].y as f32);
            let mut seg = WireSegment::new(a, b, net.to_string());
            seg.net_id = net_id;
            out.push(seg);
        }
        out
    }

    fn push_segments_between_with_exits(
        &mut self,
        start: Pos2,
        end: Pos2,
        net: String,
        start_pin: Option<PinEndpoint>,
        end_pin: Option<PinEndpoint>,
        net_id: Option<uuid::Uuid>,
    ) -> bool {
        let net_id = net_id.unwrap_or_else(|| self.route_net_id(start_pin.as_ref()));
        let start_exit = start_pin
            .as_ref()
            .and_then(|pin| self.pin_exit_orientation(pin));
        let end_exit = end_pin
            .as_ref()
            .and_then(|pin| self.pin_exit_orientation(pin));
        let mut segs = self.core_route_segments(start, end, &net, net_id, start_exit, end_exit);
        if segs.is_empty() {
            return false;
        }
        if let Some(first) = segs.first_mut() {
            first.start_pin = start_pin;
        }
        if let Some(last) = segs.last_mut() {
            last.end_pin = end_pin;
        }
        self.push_wire_segments(segs);
        true
    }

    fn push_wire_segments(&mut self, segs: Vec<WireSegment>) {
        for seg in segs {
            self.maybe_add_junction(seg.start);
            self.maybe_add_junction(seg.end);
            self.wire_segments.push(seg);
        }
    }

    fn remove_segments_between_pins(&mut self, a: &PinEndpoint, b: &PinEndpoint, net_id: Uuid) {
        self.wire_segments.retain(|seg| {
            if seg.net_id != net_id {
                return true;
            }
            let has_a = seg.start_pin.as_ref().is_some_and(|p| p == a)
                || seg.end_pin.as_ref().is_some_and(|p| p == a);
            let has_b = seg.start_pin.as_ref().is_some_and(|p| p == b)
                || seg.end_pin.as_ref().is_some_and(|p| p == b);
            !(has_a && has_b)
        });
    }

    /// Recompute world positions for wire endpoints attached to symbol pins.
    pub fn sync_anchored_wire_endpoints(&mut self) {
        crate::canvas::sync_anchored_wire_endpoints(&mut self.wire_segments, &self.symbols);
        crate::canvas::sync_anchored_hier_endpoints(
            &mut self.wire_segments,
            &self.sheet_symbols,
            &self.hier_ports,
        );
    }

    pub fn refresh_wire_connectivity(&mut self) {
        let connectivity = super::net_sync::refresh_connectivity(
            &self.symbols,
            &mut self.wire_segments,
            &mut self.junctions,
            &self.net_labels,
            &self.power_symbols,
            &self.no_connects,
        );
        self.connectivity_pin_net = connectivity.pin_net;
        self.connectivity_net_names = connectivity.net_names;
        super::live_erc::refresh_live_erc_markers(self);
    }

    /// Segment nudge on the core engine (plan §4.4): move the grabbed wire edge
    /// perpendicular via core `MoveWireEdge`, then reproject. Returns `false`
    /// (reverting to the canonical projection) when the move is rejected — a pin
    /// endpoint or a non-orthogonal edge (the never-auto-connect / immovable-pin
    /// guarantee) or a change that fails validation. `to` is the pointer world
    /// position; the core resolves the perpendicular offset. Selection is
    /// preserved across the reproject.
    pub fn nudge_wire_segment(&mut self, seg_id: Uuid, to: Pos2) -> bool {
        let sheet = tokito_schematic_core::SheetId::new(self.active_sheet_id.clone());
        let edge = tokito_schematic_core::WireEdgeId::new(seg_id);
        let Some((path_id, edge_id)) = self.core.wire_edge_location(&sheet, edge) else {
            return false;
        };
        let to = self.snap_world(to);
        let to_pt = tokito_schematic_core::Point::new(to.x.round() as i64, to.y.round() as i64);
        let stable = self.stable_selection();
        self.pending_edit_snapshot = None;
        match self
            .core
            .commit_wire_edge_move(&sheet, path_id, edge_id, to_pt)
        {
            Ok(()) => {
                self.last_core_error = None;
                self.restore_projection_from_core();
                self.restore_stable_selection(stable);
                true
            }
            Err(error) => {
                self.last_core_error = Some(error.to_string());
                self.restore_projection_from_core();
                self.restore_stable_selection(stable);
                false
            }
        }
    }

    /// KiCad-style rubber-band: pin anchors follow symbols and connected
    /// chains keep their existing topology.
    pub fn sync_wires_after_symbol_move(&mut self) {
        // Topology-free drag preview: keep pin-anchored wire endpoints attached
        // to the moved symbols' current geometry. No sanitize / prune / MST /
        // reroute / stub rewrite runs mid-gesture (plan §2.2) — the canonical
        // route is computed once at commit inside the core.
        self.sync_anchored_wire_endpoints();
    }

    /// Record which symbols a drag/transform gesture is about to move. The
    /// canonical route is rebuilt from stable anchors at commit, so no geometry
    /// snapshot or repair scaffolding is captured here (plan §2, §3).
    pub fn prepare_wires_for_symbol_move(&mut self, moved_refs: &HashSet<String>) {
        self.symbol_drag_moved_refs = Some(moved_refs.clone());
    }

    /// Refresh the orthogonal drag-preview overlay (plan §3, P2). Projects the
    /// affected wires through the core `preview_move` for the symbols currently
    /// being dragged and stores the rubber-banded routes + the ids of the
    /// underlying segments to suppress. Pure projection — it never mutates the
    /// canonical document (plan §2.2 / §2.7); the mid-drag native rubber-band it
    /// replaces is gone.
    pub fn update_drag_preview(&mut self) {
        let Some(refs) = self.symbol_drag_moved_refs.clone() else {
            self.clear_drag_preview();
            return;
        };
        let sheet = tokito_schematic_core::SheetId::new(self.active_sheet_id.clone());
        let mut moves: Vec<(
            tokito_schematic_core::SymbolId,
            tokito_schematic_core::Point,
        )> = Vec::new();
        for sym in &self.symbols {
            if refs.contains(&sym.ref_des) {
                moves.push((
                    tokito_schematic_core::SymbolId::new(sym.uid),
                    tokito_schematic_core::Point::new(
                        sym.pos.x.round() as i64,
                        sym.pos.y.round() as i64,
                    ),
                ));
            }
        }
        if moves.is_empty() {
            self.clear_drag_preview();
            return;
        }
        let (routes, suppressed) = self.core.preview_symbol_move(&sheet, &moves);
        self.drag_preview_routes = routes
            .into_iter()
            .map(|points| {
                points
                    .into_iter()
                    .map(|p| Pos2::new(p.x as f32, p.y as f32))
                    .collect()
            })
            .collect();
        self.drag_preview_suppressed = suppressed;
    }

    /// Tear down the drag-preview overlay at gesture release (or cancel).
    pub fn clear_drag_preview(&mut self) {
        self.drag_preview_routes.clear();
        self.drag_preview_suppressed.clear();
    }

    /// Publish a programmatic symbol transform (AI apply / keyboard nudge /
    /// part swap) as one core transaction. Shares the drag-release commit path.
    pub fn finish_symbol_move(&mut self) {
        self.publish_symbol_transforms();
    }

    pub fn maybe_add_junction(&mut self, pos: Pos2) {
        if junction_at_wire_crossing(pos, &self.wire_segments, &self.junctions) {
            self.junctions.push(Junction::at(pos));
        }
    }

    pub fn delete_selected(&mut self) -> bool {
        let refs: Vec<_> = self.selected_syms.iter().cloned().collect();
        let ref_set: HashSet<String> = refs.iter().cloned().collect();
        let segment_ids = selected_indices(&self.selected_segments, self.selected_segment);
        let net_label_indices =
            selected_indices(&self.selected_net_labels, self.selected_net_label);
        let junction_indices = selected_indices(&self.selected_junctions, self.selected_junction);
        let no_connect_indices =
            selected_indices(&self.selected_no_connects, self.selected_no_connect);
        let power_symbol_indices =
            selected_indices(&self.selected_power_symbols, self.selected_power_symbol);
        let text_item_indices =
            selected_indices(&self.selected_text_items, self.selected_text_item);
        // P5 buses: a ripper still taps a bus (BusPathInUse) or a wire still
        // anchors to a ripper (BusEntryInUse) — refuse those deletes with a
        // friendly note and leave them in place (standard revert).
        let (bus_path_indices, refused_bus_paths) = self.deletable_bus_paths(selected_indices(
            &self.selected_bus_paths,
            self.selected_bus_path,
        ));
        let (bus_entry_indices, refused_bus_entries) = self.deletable_bus_entries(
            selected_indices(&self.selected_bus_entries, self.selected_bus_entry),
        );
        self.set_bus_delete_refusal(refused_bus_paths, refused_bus_entries);
        let erc_marker_indices =
            selected_indices(&self.selected_erc_markers, self.selected_erc_marker);
        let sheet_symbol_indices =
            selected_indices(&self.selected_sheet_symbols, self.selected_sheet_symbol);
        let hier_port_indices =
            selected_indices(&self.selected_hier_ports, self.selected_hier_port);

        if ref_set.is_empty()
            && segment_ids.is_empty()
            && net_label_indices.is_empty()
            && junction_indices.is_empty()
            && no_connect_indices.is_empty()
            && power_symbol_indices.is_empty()
            && text_item_indices.is_empty()
            && bus_path_indices.is_empty()
            && bus_entry_indices.is_empty()
            && erc_marker_indices.is_empty()
            && sheet_symbol_indices.is_empty()
            && hier_port_indices.is_empty()
        {
            return false;
        }

        self.before_edit();

        if !ref_set.is_empty() {
            let before_symbols = self.symbols.clone();
            let before_segments = self.wire_segments.clone();
            let removed_uids: HashSet<Uuid> = before_symbols
                .iter()
                .filter(|s| ref_set.contains(&s.ref_des))
                .map(|s| s.uid)
                .collect();

            self.symbols.retain(|s| !ref_set.contains(&s.ref_des));
            self.wire_segments = self
                .wire_segments
                .iter()
                .filter(|seg| {
                    if segment_ids.contains(&seg.id) {
                        return false;
                    }
                    let anchored_to_removed = [seg.start_pin.as_ref(), seg.end_pin.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|ep| {
                            removed_uids.contains(&ep.sym_uid) || ref_set.contains(&ep.ref_des)
                        });
                    if anchored_to_removed {
                        return false;
                    }
                    !refs.iter().any(|r| {
                        endpoint_near_symbol_pin_static(
                            seg.start,
                            r,
                            &before_symbols,
                            &before_segments,
                        ) || endpoint_near_symbol_pin_static(
                            seg.end,
                            r,
                            &before_symbols,
                            &before_segments,
                        )
                    })
                })
                .cloned()
                .collect();
        } else {
            self.wire_segments
                .retain(|segment| !segment_ids.contains(&segment.id));
        }

        remove_indices(&mut self.net_labels, &net_label_indices);
        remove_indices(&mut self.junctions, &junction_indices);
        remove_indices(&mut self.no_connects, &no_connect_indices);
        remove_indices(&mut self.power_symbols, &power_symbol_indices);
        remove_indices(&mut self.text_items, &text_item_indices);
        remove_indices(&mut self.bus_paths, &bus_path_indices);
        remove_indices(&mut self.bus_entries, &bus_entry_indices);
        remove_indices(&mut self.erc_markers, &erc_marker_indices);

        // P4 (M2): deleting a sheet symbol / hierarchical port with anchored wires
        // must not orphan a hier-anchor. Drop the anchor (endpoint becomes loose
        // geometry / a Free node on the next commit) so the wire survives visually
        // and connectivity honestly drops the binding — no dangling reference.
        if !sheet_symbol_indices.is_empty() || !hier_port_indices.is_empty() {
            let removed_ss: HashSet<Uuid> = sheet_symbol_indices
                .iter()
                .filter_map(|&i| self.sheet_symbols.get(i).map(|s| s.id))
                .collect();
            let removed_ports: HashSet<Uuid> = hier_port_indices
                .iter()
                .filter_map(|&i| self.hier_ports.get(i).map(|p| p.id))
                .collect();
            for seg in &mut self.wire_segments {
                for anchor in [&mut seg.start_hier, &mut seg.end_hier] {
                    let drop = match anchor.as_ref() {
                        Some(crate::canvas::HierAnchorRef::SheetPin { sheet_symbol, .. }) => {
                            removed_ss.contains(sheet_symbol)
                        }
                        Some(crate::canvas::HierAnchorRef::Port(id)) => removed_ports.contains(id),
                        // Bus rippers are removed via the core RemoveBusEntry path,
                        // not this P4 sheet-symbol/port delete sweep.
                        Some(crate::canvas::HierAnchorRef::BusEntry(_)) => false,
                        None => false,
                    };
                    if drop {
                        *anchor = None;
                    }
                }
            }
            remove_indices(&mut self.sheet_symbols, &sheet_symbol_indices);
            remove_indices(&mut self.hier_ports, &hier_port_indices);
        }

        self.clear_selection();
        self.refresh_wire_connectivity();
        true
    }

    pub fn reset_view(&mut self) {
        self.viewport = Viewport {
            pan: egui::Vec2::new(40.0, 40.0),
            zoom: 1.0,
        };
        self.pending_zoom_fit = true;
    }

    pub fn clear_history(&mut self) {
        self.pending_edit_snapshot = None;
        self.core.clear_history();
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn rotate_selected_symbols(&mut self, delta_deg: f32) {
        if self.selected_syms.is_empty() {
            if let Some(rd) = self.selected_sym.clone() {
                self.selected_syms.insert(rd);
            } else {
                return;
            }
        }
        self.before_edit();
        for sym in &mut self.symbols {
            if self.selected_syms.contains(&sym.ref_des) {
                sym.rotation_deg = (sym.rotation_deg + delta_deg).rem_euclid(360.0);
            }
        }
        self.publish_symbol_transforms();
    }

    /// Mirror selection across the Y axis (horizontal flip — KiCad "Mirror Y").
    pub fn mirror_selected_symbols_x(&mut self) {
        self.mirror_selected_symbols(false);
    }

    /// Mirror selection across the X axis (vertical flip — KiCad "Mirror X").
    pub fn mirror_selected_symbols_y(&mut self) {
        self.mirror_selected_symbols(true);
    }

    fn mirror_selected_symbols(&mut self, vertical: bool) {
        if self.selected_syms.is_empty() {
            if let Some(rd) = self.selected_sym.clone() {
                self.selected_syms.insert(rd);
            } else {
                return;
            }
        }
        self.before_edit();
        for sym in &mut self.symbols {
            if self.selected_syms.contains(&sym.ref_des) {
                let (rot, mirror) =
                    crate::canvas::compose_world_flip(sym.rotation_deg, sym.mirror, vertical);
                sym.rotation_deg = rot;
                sym.mirror = mirror;
            }
        }
        self.publish_symbol_transforms();
    }

    /// Clone the full selection — symbols, wires, and every annotation kind —
    /// offset by `delta_world` (grid units), minting fresh ids and re-anchoring
    /// pasted wires to the duplicated symbols. Same completeness as paste (plan
    /// §7 P3); the resulting mutation is committed as one core transaction by the
    /// caller.
    pub fn duplicate_selected_symbols(&mut self, delta_world: egui::Vec2) -> usize {
        let clipboard = self.selection_to_clipboard();
        if clipboard.is_empty() {
            return 0;
        }
        self.clear_selection();
        self.insert_clipboard_copy(&clipboard, delta_world)
    }
}

fn endpoint_near_symbol_pin_static(
    pos: Pos2,
    ref_des: &str,
    symbols: &[Sym],
    segments: &[WireSegment],
) -> bool {
    let Some(sym) = symbols.iter().find(|s| s.ref_des == ref_des) else {
        return false;
    };
    for pin in crate::canvas::display_pins_for_symbol(sym, segments) {
        if crate::canvas::symbol_pin_world(sym, &pin).distance(pos) <= 18.0 {
            return true;
        }
    }
    false
}

pub type PartCache<'a> = &'a HashMap<Uuid, String>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{pin_pitch_world, segment_is_orthogonal, symbol_pin_world, GRID_PX};
    use tokito::models::MirrorMode;

    fn four_side_symbol(ref_des: &str, pos: Pos2) -> Sym {
        Sym {
            uid: Uuid::new_v4(),
            ref_des: ref_des.to_string(),
            part_id: None,
            pos,
            rotation_deg: 0.0,
            mirror: MirrorMode::None,
            pins: vec!["L".into(), "R".into(), "T".into(), "B".into()],
            footprint_ref: None,
            symbol_id: Some("Test:FourSide".into()),
            pin_layout: vec![
                ("L".into(), -pin_pitch_world(), 0.0),
                ("R".into(), pin_pitch_world(), 0.0),
                ("T".into(), 0.0, -pin_pitch_world()),
                ("B".into(), 0.0, pin_pitch_world()),
            ],
            pin_electrical: std::collections::HashMap::new(),
            value: "U".into(),
            fields: BTreeMap::new(),
        }
    }

    fn wire_endpoint_touches(editor: &SchematicEditor, point: Pos2) -> bool {
        editor
            .wire_segments
            .iter()
            .any(|seg| seg.start.distance(point) < 0.01 || seg.end.distance(point) < 0.01)
    }

    fn wire_segments_touch(a: &WireSegment, b: &WireSegment) -> bool {
        a.start.distance(b.start) <= VERTEX_JOIN_EPS
            || a.start.distance(b.end) <= VERTEX_JOIN_EPS
            || a.end.distance(b.start) <= VERTEX_JOIN_EPS
            || a.end.distance(b.end) <= VERTEX_JOIN_EPS
    }

    fn segment_touches_point(seg: &WireSegment, point: Pos2) -> bool {
        seg.start.distance(point) <= VERTEX_JOIN_EPS || seg.end.distance(point) <= VERTEX_JOIN_EPS
    }

    fn wire_segment_between(editor: &SchematicEditor, a: Pos2, b: Pos2) -> bool {
        editor.wire_segments.iter().any(|seg| {
            (seg.start.distance(a) < 0.01 && seg.end.distance(b) < 0.01)
                || (seg.start.distance(b) < 0.01 && seg.end.distance(a) < 0.01)
        })
    }

    fn wire_component_connects(editor: &SchematicEditor, a: Pos2, b: Pos2) -> bool {
        let mut stack: Vec<usize> = editor
            .wire_segments
            .iter()
            .enumerate()
            .filter_map(|(idx, seg)| segment_touches_point(seg, a).then_some(idx))
            .collect();
        let mut visited = vec![false; editor.wire_segments.len()];
        while let Some(idx) = stack.pop() {
            if visited[idx] {
                continue;
            }
            visited[idx] = true;
            let seg = &editor.wire_segments[idx];
            if segment_touches_point(seg, b) {
                return true;
            }
            for (other_idx, other) in editor.wire_segments.iter().enumerate() {
                if !visited[other_idx] && wire_segments_touch(seg, other) {
                    stack.push(other_idx);
                }
            }
        }
        false
    }

    /// AI-apply regression: by-name nets stub off every pin, and those raw
    /// stubs bypass the core router. With an off-grid pin, snapping both
    /// stub-end axes produced a diagonal edge and core rejected the whole
    /// projection (NonOrthogonalEdge), so "Apply selected" silently no-oped.
    #[test]
    fn by_name_net_stubs_stay_orthogonal_for_off_grid_pins() {
        let mut editor = SchematicEditor::default();
        // Deliberately off-grid symbol position → off-grid pin world coords.
        let sym = four_side_symbol("U1", Pos2::new(37.3, 41.9));
        let uid = sym.uid;
        editor.symbols.push(sym);
        let endpoints: Vec<PinEndpoint> = ["L", "R", "T", "B"]
            .into_iter()
            .map(|pin| PinEndpoint {
                sym_uid: uid,
                ref_des: "U1".into(),
                pin_name: pin.into(),
            })
            .collect();

        // "GND" classifies as a power net → connect_net_by_name stub path.
        let connected = editor.push_generated_net(endpoints, "GND".into());
        assert_eq!(connected, 4);
        assert!(!editor.wire_segments.is_empty());
        for seg in &editor.wire_segments {
            let dx = (seg.start.x - seg.end.x).abs();
            let dy = (seg.start.y - seg.end.y).abs();
            assert!(
                dx < f32::EPSILON || dy < f32::EPSILON,
                "diagonal stub {:?} -> {:?}",
                seg.start,
                seg.end
            );
        }
    }

    #[test]
    fn discard_pending_projection_only_removes_matching_snapshot() {
        let mut editor = SchematicEditor::default();
        let original = editor.snapshot();
        editor.before_edit();
        assert!(editor.pending_edit_snapshot.is_some());

        editor
            .symbols
            .push(four_side_symbol("U1", Pos2::new(40.0, 40.0)));
        let changed = editor.snapshot();
        editor.discard_last_undo_snapshot_if(&changed);
        assert!(editor.pending_edit_snapshot.is_some());

        editor.discard_last_undo_snapshot_if(&original);
        assert!(editor.pending_edit_snapshot.is_none());
    }

    #[test]
    fn select_all_delete_clears_every_canvas_item() {
        let mut editor = SchematicEditor::default();
        editor
            .symbols
            .push(four_side_symbol("U1", Pos2::new(40.0, 40.0)));
        editor.wire_segments.push(WireSegment::new(
            Pos2::new(0.0, 0.0),
            Pos2::new(80.0, 0.0),
            "N",
        ));
        editor.net_labels.push(NetLabel {
            id: Uuid::new_v4(),
            name: "N".into(),
            pos: Pos2::new(80.0, 0.0),
            kind: tokito::models::NetLabelKind::Local,
            rotation_deg: 0.0,
        });
        editor.junctions.push(Junction::at(Pos2::new(40.0, 0.0)));
        editor.no_connects.push(NoConnect {
            id: Uuid::new_v4(),
            pos: Pos2::new(120.0, 0.0),
        });
        editor.power_symbols.push(PowerSymbol {
            id: Uuid::new_v4(),
            name: "VCC".into(),
            pos: Pos2::new(160.0, 0.0),
        });
        editor.text_items.push(TextItem {
            id: Uuid::new_v4(),
            text: "note".into(),
            pos: Pos2::new(200.0, 0.0),
        });
        editor.bus_paths.push(BusPathProj {
            id: Uuid::new_v4(),
            name: "DATA[0..3]".into(),
            edges: vec![BusEdgeProj {
                id: Uuid::new_v4(),
                start: Pos2::new(0.0, 80.0),
                end: Pos2::new(80.0, 80.0),
            }],
        });
        editor.erc_markers.push(ErcMarkerOnCanvas {
            code: "ERC_TEST".into(),
            message: "marker".into(),
            severity: "warning".into(),
            position: Pos2::new(240.0, 0.0),
            instance_ref: None,
            net_name: None,
        });

        editor.select_all();

        assert_eq!(editor.selection_count(), 9);
        assert!(editor.selected_net_labels.contains(&0));
        assert!(editor.selected_junctions.contains(&0));
        assert!(editor.selected_no_connects.contains(&0));
        assert!(editor.selected_power_symbols.contains(&0));
        assert!(editor.selected_text_items.contains(&0));
        assert!(editor.selected_bus_paths.contains(&0));
        assert!(editor.selected_erc_markers.contains(&0));

        assert!(editor.delete_selected());

        assert!(editor.symbols.is_empty());
        assert!(editor.wire_segments.is_empty());
        assert!(editor.net_labels.is_empty());
        assert!(editor.junctions.is_empty());
        assert!(editor.no_connects.is_empty());
        assert!(editor.power_symbols.is_empty());
        assert!(editor.text_items.is_empty());
        assert!(editor.bus_paths.is_empty());
        assert!(editor.erc_markers.is_empty());
        assert_eq!(editor.selection_count(), 0);
    }

    #[test]
    fn click_routed_chain_leaves_and_enters_pin_sides() {
        let a = four_side_symbol("U1", Pos2::ZERO);
        let b = four_side_symbol("U2", Pos2::new(400.0, 0.0));
        let from = PinEndpoint::of(&a, "R");
        let to = PinEndpoint::of(&b, "L");
        let start = symbol_pin_world(&a, "R");
        let end = symbol_pin_world(&b, "L");

        let mut editor = SchematicEditor {
            symbols: vec![a, b],
            ..Default::default()
        };

        editor.start_wire_from_pin(from.clone());
        assert!(editor.append_wire_point(Pos2::new(200.0, 80.0), "N".into()));
        editor.finish_wire_at_pin(to.clone(), "N".into());

        // Core-routed geometry: the route is orthogonal, keeps both pin anchors,
        // and leaves/enters each pin on its own side (KiCad-style standoff). The
        // standoff is a point on the path, not necessarily a distinct segment —
        // the core router's `normalize` collapses colinear stubs (settle §8), so
        // these assertions are order- and segmentation-independent.
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(!editor.wire_chain_active());
        assert!(editor.wire_drag_from.is_none());

        // The segment anchored at R leaves horizontally to the right (its free
        // end sits at greater x than the pin) — the wire exits the pin's side.
        let r_seg = editor
            .wire_segments
            .iter()
            .find(|s| s.start_pin.as_ref() == Some(&from) || s.end_pin.as_ref() == Some(&from))
            .expect("a segment must be anchored to R");
        let (r_at, r_far) = if r_seg.start_pin.as_ref() == Some(&from) {
            (r_seg.start, r_seg.end)
        } else {
            (r_seg.end, r_seg.start)
        };
        assert_eq!(r_at, start);
        assert!((r_at.y - r_far.y).abs() < 0.5, "R must exit horizontally");
        assert!(r_far.x > r_at.x, "R must exit to the right (its pin side)");

        // The segment anchored at L is approached horizontally from the left.
        let l_seg = editor
            .wire_segments
            .iter()
            .find(|s| s.start_pin.as_ref() == Some(&to) || s.end_pin.as_ref() == Some(&to))
            .expect("a segment must be anchored to L");
        let (l_at, l_far) = if l_seg.start_pin.as_ref() == Some(&to) {
            (l_seg.start, l_seg.end)
        } else {
            (l_seg.end, l_seg.start)
        };
        assert_eq!(l_at, end);
        assert!(
            (l_at.y - l_far.y).abs() < 0.5,
            "L must be entered horizontally"
        );
        assert!(
            l_far.x < l_at.x,
            "L must be entered from the left (its pin side)"
        );
    }

    #[test]
    fn moving_vertical_pin_pair_does_not_route_through_target_pin_as_bend() {
        let a = four_side_symbol("R1", Pos2::ZERO);
        let b = four_side_symbol("R2", Pos2::new(400.0, 0.0));
        let from = PinEndpoint::of(&a, "B");
        let to = PinEndpoint::of(&b, "T");

        let mut editor = SchematicEditor {
            symbols: vec![a, b],
            ..Default::default()
        };
        editor.push_wire_between(from, to.clone(), "N".into());

        editor.symbols[1].pos = Pos2::new(400.0, 280.0);
        editor.sync_wires_after_symbol_move();

        let target = symbol_pin_world(&editor.symbols[1], "T");
        let target_endpoint_hits = editor
            .wire_segments
            .iter()
            .flat_map(|s| [(s.start, s.start_pin.as_ref()), (s.end, s.end_pin.as_ref())])
            .filter(|(p, _)| p.distance(target) < 0.01)
            .count();

        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert_eq!(
            target_endpoint_hits, 1,
            "target pin should only appear at the final anchored endpoint"
        );
        assert_eq!(
            editor.wire_segments.last().and_then(|s| s.end_pin.as_ref()),
            Some(&to)
        );
    }

    #[test]
    fn generated_far_multi_pin_net_connects_by_name() {
        // Pins span well beyond FAR_NET_SPAN_GRIDS, so this connects BY NAME
        // (#160 Phase 1): each pin gets a short stub + a Global net label — no
        // cross-sheet wire, no hub junction floating in empty space. The span
        // is expressed in terms of the threshold so raising it (to match the
        // auto-layout's column spacing) cannot silently turn this case into a
        // drawn net and hollow the test out.
        let far = FAR_NET_SPAN_GRIDS * GRID_PX * 2.0;
        let a = four_side_symbol("U1", Pos2::ZERO);
        let b = four_side_symbol("U2", Pos2::new(far, 0.0));
        let c = four_side_symbol("U3", Pos2::new(far / 2.0, far / 2.0));
        let mut editor = SchematicEditor {
            symbols: vec![a, b, c],
            ..Default::default()
        };
        let endpoints = vec![
            PinEndpoint::of(&editor.symbols[0], "R"),
            PinEndpoint::of(&editor.symbols[1], "L"),
            PinEndpoint::of(&editor.symbols[2], "T"),
            PinEndpoint::of(&editor.symbols[0], "L"),
        ];

        let routed = editor.push_generated_net(endpoints.clone(), "N".into());

        assert_eq!(routed, endpoints.len());
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert_eq!(
            editor.net_labels.len(),
            endpoints.len(),
            "by-name net: one Global label per pin"
        );
        assert!(
            editor.junctions.is_empty(),
            "by-name net should create no hub junctions"
        );
        for endpoint in endpoints {
            assert!(
                editor.wire_segments.iter().any(|seg| {
                    seg.start_pin.as_ref() == Some(&endpoint)
                        || seg.end_pin.as_ref() == Some(&endpoint)
                }),
                "each pin keeps a stub anchored to it: {endpoint:?}"
            );
        }
    }

    #[test]
    fn moving_generated_multi_pin_net_keeps_branches_orthogonal() {
        let a = four_side_symbol("U1", Pos2::ZERO);
        let b = four_side_symbol("U2", Pos2::new(480.0, 0.0));
        let c = four_side_symbol("U3", Pos2::new(240.0, 240.0));
        let mut editor = SchematicEditor {
            symbols: vec![a, b, c],
            ..Default::default()
        };
        let moved_endpoint = PinEndpoint::of(&editor.symbols[2], "T");
        let endpoints = vec![
            PinEndpoint::of(&editor.symbols[0], "R"),
            PinEndpoint::of(&editor.symbols[1], "L"),
            moved_endpoint.clone(),
        ];
        editor.push_generated_net(endpoints, "N".into());

        editor.symbols[2].pos = Pos2::new(240.0, 400.0);
        editor.sync_wires_after_symbol_move();

        let moved_pin = symbol_pin_world(&editor.symbols[2], "T");
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(
            editor.wire_segments.iter().any(|seg| {
                (seg.start_pin.as_ref() == Some(&moved_endpoint)
                    && seg.start.distance(moved_pin) < 0.01)
                    || (seg.end_pin.as_ref() == Some(&moved_endpoint)
                        && seg.end.distance(moved_pin) < 0.01)
            }),
            "moved endpoint should remain attached to its pin"
        );
    }

    #[test]
    fn moving_symbol_over_open_wire_endpoint_does_not_latch_route() {
        let mut sym = four_side_symbol("D1", Pos2::ZERO);
        sym.pin_layout = vec![("A".into(), pin_pitch_world(), 0.0)];
        sym.pins = vec!["A".into()];
        let mut editor = SchematicEditor {
            symbols: vec![sym],
            ..Default::default()
        };
        let original_pin = symbol_pin_world(&editor.symbols[0], "A");
        let open_endpoint = Pos2::new(original_pin.x + GRID_PX * 4.0, original_pin.y);
        editor.wire_segments.push(WireSegment::new(
            open_endpoint + Vec2::new(0.0, GRID_PX * 2.0),
            open_endpoint,
            "N",
        ));

        let moved_refs = HashSet::from(["D1".to_string()]);
        editor.prepare_wires_for_symbol_move(&moved_refs);
        editor.symbols[0].pos =
            snap_world_pos(editor.symbols[0].pos + (open_endpoint - original_pin));
        editor.sync_wires_after_symbol_move();
        editor.refresh_wire_connectivity();
        let endpoint = PinEndpoint::of(&editor.symbols[0], "A");
        assert!(symbol_pin_world(&editor.symbols[0], "A").distance(open_endpoint) < 0.01);
        assert!(wire_endpoint_touches(&editor, open_endpoint));
        assert!(
            editor.wire_segments.iter().all(|seg| {
                seg.start_pin.as_ref() != Some(&endpoint) && seg.end_pin.as_ref() != Some(&endpoint)
            }),
            "hovering a moved symbol over a free route endpoint must not create a pin anchor"
        );

        editor.symbols[0].pos =
            snap_world_pos(editor.symbols[0].pos + Vec2::new(GRID_PX * 2.0, 0.0));
        editor.sync_wires_after_symbol_move();
        editor.finish_symbol_move();
        assert!(wire_endpoint_touches(&editor, open_endpoint));
        assert!(
            editor.wire_segments.iter().all(|seg| {
                seg.start_pin.as_ref() != Some(&endpoint) && seg.end_pin.as_ref() != Some(&endpoint)
            }),
            "the free route endpoint must stay put after the symbol moves away"
        );
    }

    #[test]
    fn wire_chain_from_named_terminal_uses_terminal_net() {
        let mut editor = SchematicEditor::default();

        editor.start_wire_from_named_terminal(Pos2::ZERO, "GND".into());
        assert_eq!(editor.inherited_wire_net(), "GND");

        let net = editor.inherited_wire_net();
        assert!(editor.append_wire_point(Pos2::new(GRID_PX * 2.0, 0.0), net));

        assert!(editor.wire_segments.iter().all(|seg| seg.net == "GND"));
    }

    #[test]
    fn ending_wire_chain_on_named_terminal_retags_previous_bends() {
        let mut editor = SchematicEditor::default();

        editor.start_wire_from_point(Pos2::ZERO);
        assert!(editor.append_wire_point(Pos2::new(GRID_PX * 2.0, 0.0), "NET".into()));
        assert!(editor.append_wire_point(Pos2::new(GRID_PX * 3.0, GRID_PX), "GND".into()));
        editor.retag_wire_chain_net("GND");

        assert!(editor.wire_segments.iter().all(|seg| seg.net == "GND"));
    }

    #[test]
    fn finishing_symbol_to_named_terminal_survives_wire_cancel() {
        let mut sym = four_side_symbol("D1", Pos2::ZERO);
        sym.pin_layout = vec![("A".into(), pin_pitch_world(), 0.0)];
        sym.pins = vec!["A".into()];
        let mut editor = SchematicEditor {
            symbols: vec![sym],
            ..Default::default()
        };
        let endpoint = PinEndpoint::of(&editor.symbols[0], "A");
        let pin = symbol_pin_world(&editor.symbols[0], "A");
        let ground = Pos2::new(pin.x + GRID_PX * 3.0, pin.y + GRID_PX * 3.0);

        editor.start_wire_from_pin(endpoint.clone());
        editor.finish_wire_at_named_terminal(ground, "GND".into());
        let committed_len = editor.wire_segments.len();

        editor.cancel_wire_tool();

        assert_eq!(
            editor.wire_segments.len(),
            committed_len,
            "Esc should not discard a chain once it finishes at a named terminal"
        );
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(editor.wire_segments.iter().all(|seg| seg.net == "GND"));
        assert!(
            wire_component_connects(&editor, pin, ground),
            "symbol pin should remain wired to the named terminal"
        );
        assert!(
            editor
                .wire_segments
                .iter()
                .any(|seg| seg.start_pin.as_ref() == Some(&endpoint)
                    || seg.end_pin.as_ref() == Some(&endpoint)),
            "committed route should keep the symbol pin anchor"
        );
    }

    #[test]
    fn dragging_power_symbol_keeps_interactive_symbol_route_attached() {
        let mut sym = four_side_symbol("D1", Pos2::ZERO);
        sym.pin_layout = vec![("A".into(), pin_pitch_world(), 0.0)];
        sym.pins = vec!["A".into()];
        let mut editor = SchematicEditor {
            symbols: vec![sym],
            ..Default::default()
        };
        let endpoint = PinEndpoint::of(&editor.symbols[0], "A");
        let pin = symbol_pin_world(&editor.symbols[0], "A");
        let ground = Pos2::new(pin.x + GRID_PX * 3.0, pin.y + GRID_PX * 3.0);
        editor.power_symbols.push(PowerSymbol {
            id: Uuid::new_v4(),
            name: "GND".into(),
            pos: ground,
        });

        editor.start_wire_from_pin(endpoint.clone());
        editor.finish_wire_at_named_terminal(ground, "GND".into());
        editor.refresh_wire_connectivity();
        assert!(wire_endpoint_touches(&editor, ground));

        let target = AnnotationDragTarget::PowerSymbol(0);
        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(target, Vec2::new(0.0, GRID_PX * 2.0));

        let expected = ground + Vec2::new(0.0, GRID_PX * 2.0);
        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        // Settle-at-commit (plan §3/§8): the terminal follows the pointer during
        // the drag while its wire stays put; the orthogonal route is rebuilt via
        // the core engine at release, so only post-commit geometry is asserted.

        editor.finish_annotation_drag(target);

        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(wire_endpoint_touches(&editor, expected));
        assert!(
            wire_component_connects(&editor, pin, expected),
            "symbol pin should remain routed to the moved power terminal"
        );
        assert!(editor.wire_segments.iter().all(|seg| seg.net == "GND"));
    }

    #[test]
    fn dragging_power_symbol_up_keeps_interactive_symbol_route_attached() {
        let mut sym = four_side_symbol("D1", Pos2::ZERO);
        sym.pin_layout = vec![("A".into(), pin_pitch_world(), 0.0)];
        sym.pins = vec!["A".into()];
        let mut editor = SchematicEditor {
            symbols: vec![sym],
            ..Default::default()
        };
        let endpoint = PinEndpoint::of(&editor.symbols[0], "A");
        let pin = symbol_pin_world(&editor.symbols[0], "A");
        let ground = Pos2::new(pin.x + GRID_PX * 3.0, pin.y + GRID_PX * 3.0);
        editor.power_symbols.push(PowerSymbol {
            id: Uuid::new_v4(),
            name: "GND".into(),
            pos: ground,
        });

        editor.start_wire_from_pin(endpoint);
        editor.finish_wire_at_named_terminal(ground, "GND".into());
        editor.refresh_wire_connectivity();
        assert!(wire_endpoint_touches(&editor, ground));

        let target = AnnotationDragTarget::PowerSymbol(0);
        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(target, Vec2::new(0.0, -GRID_PX * 4.0));

        let expected = ground + Vec2::new(0.0, -GRID_PX * 4.0);
        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        // Settle-at-commit (plan §3/§8): mid-drag route not asserted.

        editor.finish_annotation_drag(target);

        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(wire_endpoint_touches(&editor, expected));
        assert!(
            wire_component_connects(&editor, pin, expected),
            "symbol pin should remain routed to the upward-moved power terminal"
        );
        assert!(editor.wire_segments.iter().all(|seg| seg.net == "GND"));
    }

    #[test]
    fn dragging_power_symbol_materializes_wire_interior_anchor() {
        let mut editor = SchematicEditor::default();
        let old_power = Pos2::new(GRID_PX * 2.0, GRID_PX * 2.0);
        editor.wire_segments.push(WireSegment::new(
            Pos2::new(0.0, old_power.y),
            Pos2::new(GRID_PX * 4.0, old_power.y),
            "GND",
        ));
        editor.power_symbols.push(PowerSymbol {
            id: Uuid::new_v4(),
            name: "GND".into(),
            pos: old_power,
        });
        let target = AnnotationDragTarget::PowerSymbol(0);

        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(target, Vec2::new(GRID_PX, GRID_PX));

        let expected = old_power + Vec2::new(GRID_PX, GRID_PX);
        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        // Settle-at-commit (plan §3/§8): mid-drag route not asserted.

        editor.finish_annotation_drag(target);

        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(wire_endpoint_touches(&editor, expected));
    }

    #[test]
    fn dragging_power_symbol_repairs_nearby_stale_endpoint() {
        let mut editor = SchematicEditor::default();
        let old_power = Pos2::new(GRID_PX * 2.0, GRID_PX * 2.0);
        let stale_endpoint = old_power + Vec2::new(0.0, 10.0);
        editor.wire_segments.push(WireSegment::new(
            Pos2::new(0.0, stale_endpoint.y),
            stale_endpoint,
            "GND",
        ));
        editor.power_symbols.push(PowerSymbol {
            id: Uuid::new_v4(),
            name: "GND".into(),
            pos: old_power,
        });
        let target = AnnotationDragTarget::PowerSymbol(0);

        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(target, Vec2::new(GRID_PX, 0.0));

        let expected = old_power + Vec2::new(GRID_PX, 0.0);
        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        // Settle-at-commit (plan §3/§8): mid-drag route not asserted.

        editor.finish_annotation_drag(target);

        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(wire_endpoint_touches(&editor, expected));
    }

    #[test]
    fn dragging_power_symbol_up_repairs_stale_body_endpoint() {
        let mut editor = SchematicEditor::default();
        let old_power = Pos2::new(GRID_PX * 3.0, GRID_PX * 3.0);
        let stale_endpoint = old_power + Vec2::new(0.0, GRID_PX * 0.75);
        editor.wire_segments.push(WireSegment::new(
            Pos2::new(GRID_PX, stale_endpoint.y),
            stale_endpoint,
            "GND",
        ));
        editor.power_symbols.push(PowerSymbol {
            id: Uuid::new_v4(),
            name: "GND".into(),
            pos: old_power,
        });
        let target = AnnotationDragTarget::PowerSymbol(0);

        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(target, Vec2::new(0.0, -GRID_PX));

        let expected = old_power + Vec2::new(0.0, -GRID_PX);
        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        // Settle-at-commit (plan §3/§8): mid-drag route not asserted.

        editor.finish_annotation_drag(target);

        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(wire_endpoint_touches(&editor, expected));
    }

    #[test]
    fn dragging_power_route_over_unrelated_crossing_does_not_latch() {
        let mut sym = four_side_symbol("D1", Pos2::ZERO);
        sym.pin_layout = vec![("A".into(), pin_pitch_world(), 0.0)];
        sym.pins = vec!["A".into()];
        let mut editor = SchematicEditor {
            symbols: vec![sym],
            ..Default::default()
        };
        let endpoint = PinEndpoint::of(&editor.symbols[0], "A");
        let pin = symbol_pin_world(&editor.symbols[0], "A");
        let crossing = Pos2::new(pin.x + GRID_PX * 2.0, pin.y);
        let unrelated_start = crossing + Vec2::new(0.0, -GRID_PX);
        let unrelated_end = crossing + Vec2::new(0.0, GRID_PX);
        editor
            .wire_segments
            .push(WireSegment::new(unrelated_start, unrelated_end, "OTHER"));
        let ground = Pos2::new(pin.x + GRID_PX * 4.0, pin.y + GRID_PX * 2.0);
        editor.power_symbols.push(PowerSymbol {
            id: Uuid::new_v4(),
            name: "GND".into(),
            pos: ground,
        });

        editor.start_wire_from_pin(endpoint);
        editor.finish_wire_at_named_terminal(ground, "GND".into());
        editor.refresh_wire_connectivity();

        assert!(
            !editor
                .junctions
                .iter()
                .any(|junction| junction.pos.distance(crossing) < 0.01),
            "pure wire crossings must not auto-grow junction dots"
        );
        assert!(
            editor.wire_segments.iter().any(|seg| seg.net == "OTHER"),
            "unrelated crossing route should keep its own net"
        );

        let target = AnnotationDragTarget::PowerSymbol(0);
        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.prepare_annotation_move(target);
        editor.drag_annotation_by_delta(target, Vec2::new(0.0, GRID_PX));
        editor.finish_annotation_drag(target);

        assert!(
            !editor
                .junctions
                .iter()
                .any(|junction| junction.pos.distance(crossing) < 0.01),
            "moving GND across an unrelated route should not latch onto the crossing"
        );
        assert!(
            editor.wire_segments.iter().any(|seg| seg.net == "OTHER"),
            "unrelated route should remain separate after moving the power symbol"
        );
    }

    #[test]
    fn dragging_power_symbol_reroutes_attached_stub_endpoint() {
        let mut sym = four_side_symbol("R1", Pos2::ZERO);
        sym.pin_layout = vec![("1".into(), pin_pitch_world(), 0.0)];
        sym.pins = vec!["1".into()];
        let mut editor = SchematicEditor {
            symbols: vec![sym],
            ..Default::default()
        };
        let endpoint = PinEndpoint::of(&editor.symbols[0], "1");
        editor.push_generated_net(vec![endpoint.clone()], "GND".into());
        let old_power = editor.power_symbols[0].pos;
        let target = AnnotationDragTarget::PowerSymbol(0);

        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(target, Vec2::new(GRID_PX, GRID_PX));

        let expected = old_power + Vec2::new(GRID_PX, GRID_PX);
        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        // Settle-at-commit (plan §3/§8): mid-drag route not asserted.

        editor.finish_annotation_drag(target);

        assert!(editor.power_symbols[0].pos.distance(expected) < 0.01);
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(wire_endpoint_touches(&editor, expected));
        assert!(
            editor
                .wire_segments
                .iter()
                .any(|seg| seg.start_pin.as_ref() == Some(&endpoint)
                    || seg.end_pin.as_ref() == Some(&endpoint)),
            "generated GND stub should stay pinned"
        );
    }

    #[test]
    fn dragging_net_label_reroutes_free_wire_endpoint() {
        let mut editor = SchematicEditor::default();
        let old_label = Pos2::new(80.0, 0.0);
        editor
            .wire_segments
            .push(WireSegment::new(Pos2::ZERO, old_label, "N"));
        editor.net_labels.push(NetLabel {
            id: Uuid::new_v4(),
            name: "N".into(),
            pos: old_label,
            kind: tokito::models::NetLabelKind::Local,
            rotation_deg: 0.0,
        });
        let target = AnnotationDragTarget::NetLabel(0);

        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(target, Vec2::new(GRID_PX, GRID_PX));

        let expected = old_label + Vec2::new(GRID_PX, GRID_PX);
        assert!(editor.net_labels[0].pos.distance(expected) < 0.01);
        // Settle-at-commit (plan §3/§8): mid-drag route not asserted.

        editor.finish_annotation_drag(target);

        assert!(editor.net_labels[0].pos.distance(expected) < 0.01);
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(wire_endpoint_touches(&editor, expected));
    }

    #[test]
    fn dragging_junction_materializes_and_reroutes_wire_intersections() {
        let mut editor = SchematicEditor::default();
        let old_junction = Pos2::new(80.0, 80.0);
        editor.wire_segments.push(WireSegment::new(
            Pos2::new(0.0, 80.0),
            Pos2::new(160.0, 80.0),
            "N",
        ));
        editor.wire_segments.push(WireSegment::new(
            Pos2::new(80.0, 0.0),
            Pos2::new(80.0, 160.0),
            "N",
        ));
        editor.junctions.push(Junction::at(old_junction));
        let target = AnnotationDragTarget::Junction(0);

        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(target, Vec2::new(GRID_PX, GRID_PX));

        let expected = old_junction + Vec2::new(GRID_PX, GRID_PX);
        assert!(editor.junctions[0].pos.distance(expected) < 0.01);
        // Settle-at-commit (plan §3/§8): mid-drag route not asserted.

        editor.finish_annotation_drag(target);

        assert!(editor.junctions[0].pos.distance(expected) < 0.01);
        assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
        assert!(wire_endpoint_touches(&editor, expected));
    }

    #[test]
    fn placing_power_from_sidebar_snaps_to_nearby_wire_endpoint() {
        let mut editor = SchematicEditor::default();
        let endpoint = Pos2::new(160.0, 0.0);
        editor
            .wire_segments
            .push(WireSegment::new(Pos2::ZERO, endpoint, "N"));
        editor.new_wire_net = "GND".into();

        assert!(
            editor.place_sidebar_annotation(CanvasTool::Power, endpoint + Vec2::new(12.0, 10.0))
        );

        assert_eq!(editor.power_symbols.len(), 1);
        assert!(editor.power_symbols[0].pos.distance(endpoint) < 0.01);
        assert_eq!(editor.selected_power_symbol, Some(0));
        assert!(wire_endpoint_touches(&editor, endpoint));
        assert!(
            editor.wire_segments.iter().all(|seg| seg.net == "GND"),
            "power terminal should name the connected wire"
        );
    }

    #[test]
    fn placing_power_from_sidebar_on_pin_names_live_pin_net() {
        let sym = four_side_symbol("U1", Pos2::ZERO);
        let pin = symbol_pin_world(&sym, "R");
        let mut editor = SchematicEditor {
            symbols: vec![sym],
            ..Default::default()
        };
        editor.new_wire_net = "VCC".into();

        assert!(editor.place_sidebar_annotation(CanvasTool::Power, pin + Vec2::new(6.0, 4.0)));

        let net_id = editor
            .connectivity_pin_net
            .get(&("U1".to_string(), "R".to_string()))
            .expect("power terminal should connect directly to the symbol pin");
        assert_eq!(
            editor
                .connectivity_net_names
                .get(net_id)
                .map(String::as_str),
            Some("VCC")
        );
    }

    #[test]
    fn placing_junction_from_sidebar_snaps_to_wire_interior() {
        let mut editor = SchematicEditor::default();
        let junction = Pos2::new(80.0, 0.0);
        editor.wire_segments.push(WireSegment::new(
            Pos2::new(0.0, 0.0),
            Pos2::new(160.0, 0.0),
            "N",
        ));

        assert!(
            editor.place_sidebar_annotation(CanvasTool::Junction, junction + Vec2::new(2.0, 12.0))
        );

        assert_eq!(editor.junctions.len(), 1);
        assert!(editor.junctions[0].pos.distance(junction) < 0.01);
        assert_eq!(editor.selected_junction, Some(0));
        assert!(
            wire_endpoint_touches(&editor, junction),
            "placing a junction on a wire should materialize a route vertex"
        );
    }

    #[test]
    fn placing_no_connect_from_sidebar_snaps_to_symbol_pin() {
        let sym = four_side_symbol("U1", Pos2::ZERO);
        let pin = symbol_pin_world(&sym, "R");
        let mut editor = SchematicEditor {
            symbols: vec![sym],
            ..Default::default()
        };

        assert!(editor.place_sidebar_annotation(CanvasTool::NoConnect, pin + Vec2::new(9.0, -8.0)));

        assert_eq!(editor.no_connects.len(), 1);
        assert!(editor.no_connects[0].pos.distance(pin) < 0.01);
        assert_eq!(editor.selected_no_connect, Some(0));
        assert!(
            !editor
                .connectivity_pin_net
                .contains_key(&("U1".to_string(), "R".to_string())),
            "no-connect marker should attach to the pin coordinate, not float beside it"
        );
    }

    #[test]
    fn releasing_power_drag_near_wire_endpoint_snaps_and_connects() {
        let mut editor = SchematicEditor::default();
        let endpoint = Pos2::new(160.0, 0.0);
        editor
            .wire_segments
            .push(WireSegment::new(Pos2::ZERO, endpoint, "N"));
        editor.power_symbols.push(PowerSymbol {
            id: Uuid::new_v4(),
            name: "GND".into(),
            pos: Pos2::new(0.0, GRID_PX * 2.0),
        });
        let target = AnnotationDragTarget::PowerSymbol(0);

        editor.select_annotation_target(target, false);
        editor.dragging_annotation = Some(target);
        editor.drag_annotation_by_delta(
            target,
            endpoint + Vec2::new(12.0, 10.0) - editor.power_symbols[0].pos,
        );
        editor.finish_annotation_drag(target);

        assert!(editor.power_symbols[0].pos.distance(endpoint) < 0.01);
        assert!(wire_endpoint_touches(&editor, endpoint));
        assert!(
            editor.wire_segments.iter().all(|seg| seg.net == "GND"),
            "released power terminal should connect and rename the touched route"
        );
    }
}
