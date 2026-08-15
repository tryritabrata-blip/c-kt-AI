use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::bus::BusName;
use crate::geometry::{Grid, Mirror, Orientation, Point, Rotation, Vector};
use crate::routing::Rect;

macro_rules! uuid_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub const fn new(value: Uuid) -> Self {
                Self(value)
            }

            pub const fn into_uuid(self) -> Uuid {
                self.0
            }
        }

        impl From<Uuid> for $name {
            fn from(value: Uuid) -> Self {
                Self(value)
            }
        }

        impl From<$name> for Uuid {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                self.0.fmt(formatter)
            }
        }
    };
}

uuid_id!(SymbolId);
uuid_id!(NodeId);
uuid_id!(WirePathId);
uuid_id!(WireEdgeId);
uuid_id!(NetId);
uuid_id!(LabelId);
uuid_id!(PowerPortId);
uuid_id!(NoConnectId);
uuid_id!(TextId);
uuid_id!(BusId);
uuid_id!(MarkerId);
uuid_id!(SheetSymbolId);
uuid_id!(SheetPinId);
uuid_id!(HierarchicalPortId);
uuid_id!(BusPathId);
uuid_id!(BusEdgeId);
uuid_id!(BusEntryId);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct SheetId(pub String);

impl SheetId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SheetId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(transparent)]
pub struct PinKey(pub String);

impl PinKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for PinKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoreDocument {
    pub sheets: BTreeMap<SheetId, Sheet>,
    /// Presentation order is explicit; sheet identity never depends on this index.
    pub sheet_order: Vec<SheetId>,
    /// Electrical identity and naming are persistent and independent of geometry.
    pub logical_nets: BTreeMap<NetId, LogicalNet>,
    /// Embedded symbol definitions are opaque to the core.
    pub embedded_symbols: BTreeMap<String, String>,
}

impl CoreDocument {
    pub fn empty() -> Self {
        Self {
            sheets: BTreeMap::new(),
            sheet_order: Vec::new(),
            logical_nets: BTreeMap::new(),
            embedded_symbols: BTreeMap::new(),
        }
    }

    pub fn symbol(&self, id: SymbolId) -> Option<&SymbolInstance> {
        self.sheets
            .values()
            .find_map(|sheet| sheet.symbols.get(&id))
    }

    pub fn node(&self, id: NodeId) -> Option<&TopologyNode> {
        self.sheets.values().find_map(|sheet| sheet.nodes.get(&id))
    }

    /// The id of the sheet that owns a symbol, if any.
    pub fn sheet_id_of_symbol(&self, id: SymbolId) -> Option<&SheetId> {
        self.sheets
            .iter()
            .find_map(|(sheet_id, sheet)| sheet.symbols.contains_key(&id).then_some(sheet_id))
    }

    /// The sheet-symbol instance with this id, searching every sheet.
    pub fn sheet_symbol(&self, id: SheetSymbolId) -> Option<&SheetSymbol> {
        self.sheets
            .values()
            .find_map(|sheet| sheet.sheet_symbols.get(&id))
    }

    /// The id of the sheet that owns a sheet-symbol instance, if any.
    pub fn sheet_id_of_sheet_symbol(&self, id: SheetSymbolId) -> Option<&SheetId> {
        self.sheets
            .iter()
            .find_map(|(sheet_id, sheet)| sheet.sheet_symbols.contains_key(&id).then_some(sheet_id))
    }

    /// The hierarchical port with this id, searching every sheet.
    pub fn hierarchical_port(&self, id: HierarchicalPortId) -> Option<&HierarchicalPort> {
        self.sheets
            .values()
            .find_map(|sheet| sheet.hierarchical_ports.get(&id))
    }

    /// The bus ripper with this id, searching every sheet (P5).
    pub fn bus_entry(&self, id: BusEntryId) -> Option<&BusEntry> {
        self.sheets
            .values()
            .find_map(|sheet| sheet.bus_entries.get(&id))
    }

    pub fn anchor_position(&self, anchor: &Anchor) -> Option<Point> {
        match anchor {
            Anchor::Pin(pin) => self
                .symbol(pin.symbol_id)
                .and_then(|symbol| symbol.absolute_pin_position(&pin.pin)),
            Anchor::Junction(id) | Anchor::Free(id) => self.node(*id).map(|node| node.position),
            Anchor::SheetPin(sheet_pin) => self
                .sheet_symbol(sheet_pin.sheet_symbol)
                .and_then(|instance| instance.absolute_pin_position(sheet_pin.pin)),
            Anchor::Port(id) => self.hierarchical_port(*id).map(|port| port.position),
            Anchor::BusEntry(id) => self.bus_entry(*id).map(|entry| entry.wire_point),
        }
    }
}

impl Default for CoreDocument {
    fn default() -> Self {
        Self::empty()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sheet {
    pub id: SheetId,
    pub name: String,
    pub path: String,
    pub page_size: Size,
    pub grid: Grid,
    pub title_block: BTreeMap<String, String>,
    pub symbols: BTreeMap<SymbolId, SymbolInstance>,
    pub nodes: BTreeMap<NodeId, TopologyNode>,
    pub wire_paths: BTreeMap<WirePathId, WirePath>,
    pub labels: BTreeMap<LabelId, NetLabel>,
    pub power_ports: BTreeMap<PowerPortId, PowerPort>,
    pub no_connects: BTreeMap<NoConnectId, NoConnect>,
    pub text_items: BTreeMap<TextId, TextItem>,
    pub buses: BTreeMap<BusId, Bus>,
    pub markers: BTreeMap<MarkerId, CompatibilityMarker>,
    /// Sheet-symbol instances placed ON this sheet, each pointing at a child
    /// sheet and exposing parent-side [`SheetPin`]s (P4 hierarchy).
    /// `#[serde(default)]` so pre-P4 documents still deserialize.
    #[serde(default)]
    pub sheet_symbols: BTreeMap<SheetSymbolId, SheetSymbol>,
    /// Hierarchical ports defined IN this sheet — the child-side boundary
    /// crossings a parent binds to by name (P4 hierarchy).
    #[serde(default)]
    pub hierarchical_ports: BTreeMap<HierarchicalPortId, HierarchicalPort>,
    /// Real routed buses carrying member semantics (P5). Distinct from the
    /// legacy fixed-length [`Bus`] stubs in `buses`, which the migration
    /// upgrades into `bus_paths`. `#[serde(default)]` so pre-P5 documents load.
    #[serde(default)]
    pub bus_paths: BTreeMap<BusPathId, BusPath>,
    /// Bus rippers (P5): each taps one member of a `bus_paths` entry and exposes
    /// a wire-attachable point. `#[serde(default)]` so pre-P5 documents load.
    #[serde(default)]
    pub bus_entries: BTreeMap<BusEntryId, BusEntry>,
}

impl Sheet {
    pub fn empty(id: SheetId, name: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            path: path.into(),
            page_size: Size::default(),
            grid: Grid::default(),
            title_block: BTreeMap::new(),
            symbols: BTreeMap::new(),
            nodes: BTreeMap::new(),
            wire_paths: BTreeMap::new(),
            labels: BTreeMap::new(),
            power_ports: BTreeMap::new(),
            no_connects: BTreeMap::new(),
            text_items: BTreeMap::new(),
            buses: BTreeMap::new(),
            markers: BTreeMap::new(),
            sheet_symbols: BTreeMap::new(),
            hierarchical_ports: BTreeMap::new(),
            bus_paths: BTreeMap::new(),
            bus_entries: BTreeMap::new(),
        }
    }
}

/// Non-electrical page metadata. Electrical geometry always uses [`Point`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

impl Default for Size {
    fn default() -> Self {
        Self {
            width: 9_354.0,
            height: 6_614.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolInstance {
    pub id: SymbolId,
    pub part_id: Option<Uuid>,
    pub library_id: Option<String>,
    pub reference: String,
    pub value: Option<String>,
    pub position: Point,
    pub rotation: Rotation,
    pub mirror: Mirror,
    pub fields: BTreeMap<String, String>,
    pub footprint_ref: Option<String>,
    pub pins: BTreeMap<PinKey, Pin>,
    /// Preserves library pin order without making connectivity index-based.
    pub pin_order: Vec<PinKey>,
    /// Body outline in the symbol's own (un-transformed) coordinates. When
    /// present the core derives its own routing obstacle from it (plan §4.1),
    /// so the router avoids symbol bodies without native supplying obstacles.
    /// `None` means "no body footprint" (e.g. a bare junction-like glyph).
    #[serde(default)]
    pub body: Option<Rect>,
}

impl SymbolInstance {
    pub fn absolute_pin_position(&self, key: &PinKey) -> Option<Point> {
        let pin = self.pins.get(key)?;
        let transformed = self
            .rotation
            .apply(self.mirror.apply(Vector::new(pin.offset.x, pin.offset.y)));
        self.position.checked_add(transformed)
    }

    /// The body outline transformed into sheet coordinates (mirror, then
    /// rotation, then translation — matching pin placement), returned as an
    /// axis-aligned rectangle suitable for the routing obstacle index.
    pub fn absolute_body_rect(&self) -> Option<Rect> {
        let body = self.body?;
        let place = |corner: Point| -> Option<Point> {
            let transformed = self
                .rotation
                .apply(self.mirror.apply(Vector::new(corner.x, corner.y)));
            self.position.checked_add(transformed)
        };
        let first = place(body.min)?;
        let second = place(body.max)?;
        Some(Rect::new(first, second))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub key: PinKey,
    pub number: Option<String>,
    pub name: String,
    pub electrical_type: ElectricalPinType,
    pub offset: Point,
    pub orientation: Orientation,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElectricalPinType {
    Input,
    Output,
    Bidirectional,
    TriState,
    Passive,
    PowerIn,
    PowerOut,
    OpenCollector,
    OpenEmitter,
    NoConnect,
    #[default]
    Unspecified,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinAnchor {
    pub symbol_id: SymbolId,
    pub pin: PinKey,
    /// Old documents addressed pins by refdes and a name-like key.
    pub legacy: Option<LegacyPinRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyPinRef {
    pub reference: String,
    pub pin_key: String,
}

/// Parent-side connection identity: a [`SheetPin`] on a placed [`SheetSymbol`].
///
/// Design note (anchor shape): we add *dedicated* [`Anchor`] variants for the
/// two hierarchy connection points rather than overloading [`PinAnchor`]. Sheet
/// pins live in a distinct id space (`SheetSymbolId` + `SheetPinId`) and
/// hierarchical ports are standalone single-id objects, so reusing the
/// `SymbolId` + `PinKey` pin shape would force one id type to mean two things
/// and muddy connectivity/validation. Explicit variants keep every consumer's
/// match arms honest and keep [`ConnectivitySnapshot`] and `validate_anchor`
/// straightforwardly branchable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetPinAnchor {
    pub sheet_symbol: SheetSymbolId,
    pub pin: SheetPinId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Anchor {
    Pin(PinAnchor),
    Junction(NodeId),
    Free(NodeId),
    /// Parent-side: a wire on the parent sheet terminating on a sheet-symbol pin.
    SheetPin(SheetPinAnchor),
    /// Child-side: a wire in the child sheet terminating on a hierarchical port.
    Port(HierarchicalPortId),
    /// A wire terminating on a bus ripper (P5). The wire joins the net of the
    /// entry's tapped member. A dedicated variant (rather than overloading a
    /// node anchor) keeps connectivity/validation match arms honest and makes
    /// "positional coincidence never binds" enforceable: only this anchor ties
    /// a wire to a bus member.
    BusEntry(BusEntryId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Junction,
    Free,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyNode {
    pub id: NodeId,
    pub kind: NodeKind,
    pub position: Point,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePath {
    pub id: WirePathId,
    pub logical_net: Option<NetId>,
    pub edges: BTreeMap<WireEdgeId, WireEdge>,
    pub edge_order: Vec<WireEdgeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireEdge {
    pub id: WireEdgeId,
    pub start: WireEndpoint,
    pub end: WireEndpoint,
}

impl WireEdge {
    pub fn is_orthogonal(&self) -> bool {
        self.start.position.x == self.end.position.x || self.start.position.y == self.end.position.y
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireEndpoint {
    pub position: Point,
    pub anchor: Anchor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicalNet {
    pub id: NetId,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetLabelKind {
    #[default]
    Local,
    Global,
    Hierarchical,
    NetClassDirective,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetLabel {
    pub id: LabelId,
    pub name: String,
    pub kind: NetLabelKind,
    pub position: Point,
    pub orientation: Orientation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerPort {
    pub id: PowerPortId,
    pub name: String,
    pub position: Point,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoConnect {
    pub id: NoConnectId,
    pub position: Point,
    pub anchor: Option<Anchor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextItem {
    pub id: TextId,
    pub text: String,
    pub position: Point,
    pub rotation: Rotation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bus {
    pub id: BusId,
    pub start: Point,
    pub end: Point,
    pub name: Option<String>,
}

/// A real routed bus (P5): orthogonal edges carrying a [`BusName`] with member
/// semantics.
///
/// Model-shape note: this deliberately mirrors the *shape* of [`WirePath`]
/// (id + edges map + explicit `edge_order`) but does NOT reuse [`WireEndpoint`]
/// / [`Anchor`]. Bus connectivity is NAME-based and member-wise (§7 P5), not
/// topology-based, so buses never participate in the Free-node lifecycle that
/// wires do (vivify / garbage-collect / orthogonalize-on-move). Bus edges are
/// therefore pure geometry: two [`Point`]s. This keeps the node machinery
/// untouched and buses self-contained, while still reusing the edge/edge_order
/// pattern for routing, rendering, and ripper anchoring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusPath {
    pub id: BusPathId,
    pub name: BusName,
    pub edges: BTreeMap<BusEdgeId, BusEdge>,
    pub edge_order: Vec<BusEdgeId>,
}

impl BusPath {
    /// Whether `point` lies on any of this bus's edges (used to check that a
    /// ripper is anchored on real copper).
    pub fn edge_contains(&self, point: Point) -> bool {
        self.edges
            .values()
            .any(|edge| point.is_on_orthogonal_segment(edge.start, edge.end))
    }
}

/// One orthogonal segment of a [`BusPath`]. Pure geometry — no anchors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusEdge {
    pub id: BusEdgeId,
    pub start: Point,
    pub end: Point,
}

impl BusEdge {
    pub fn is_orthogonal(&self) -> bool {
        self.start.x == self.end.x || self.start.y == self.end.y
    }
}

/// A bus ripper (P5): a short connector tapping one member of a [`BusPath`].
///
/// `bus_point` anchors on a bus edge; `wire_point` is the wire-attachable free
/// end a wire endpoint binds to via [`Anchor::BusEntry`]. `member` is the tapped
/// member's canonical net name — it must be in the bus's member set, else
/// connectivity emits `BusEntryMemberNotInBus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusEntry {
    pub id: BusEntryId,
    pub bus: BusPathId,
    pub member: String,
    pub bus_point: Point,
    pub wire_point: Point,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityMarker {
    pub id: MarkerId,
    pub severity: String,
    pub code: String,
    pub message: String,
    pub position: Point,
    pub instance_ref: Option<String>,
    pub net_name: Option<String>,
}

/// The typed direction of a hierarchy connection point (KiCad-style).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortDirection {
    Input,
    Output,
    Bidirectional,
    #[default]
    Passive,
}

/// Which body edge a [`SheetPin`] sits on. Presentational only — the electrical
/// connection point is always `SheetSymbol.position + pin.offset`, so topology
/// never depends on this hint (invariant §2.4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetPinSide {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
}

/// A sheet-symbol instance placed on a parent sheet: a rectangular block that
/// stands in for a `child` sheet and exposes parent-side [`SheetPin`]s.
///
/// Sheet symbols are axis-aligned and are deliberately NOT rotatable/mirrorable
/// (KiCad sheet blocks are placed rectangles); this keeps pin-position derivation
/// a pure `position + offset` add and validation trivial. `body` is expressed in
/// the instance's own coordinates relative to `position`, mirroring
/// [`SymbolInstance::body`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetSymbol {
    pub id: SheetSymbolId,
    /// The child sheet this instance represents. Must resolve to an existing
    /// [`Sheet`]; a dangling reference is a validation error.
    pub child: SheetId,
    pub position: Point,
    /// Body outline in the instance's own coordinates, relative to `position`.
    pub body: Rect,
    pub pins: BTreeMap<SheetPinId, SheetPin>,
    /// Preserves pin display order without making binding index-based.
    pub pin_order: Vec<SheetPinId>,
}

impl SheetSymbol {
    /// Absolute (sheet-space) connection point of one of this instance's pins.
    pub fn absolute_pin_position(&self, pin: SheetPinId) -> Option<Point> {
        let pin = self.pins.get(&pin)?;
        self.position
            .checked_add(Vector::new(pin.offset.x, pin.offset.y))
    }

    /// The body outline translated into sheet coordinates (no rotation/mirror).
    pub fn absolute_body_rect(&self) -> Option<Rect> {
        let min = self
            .position
            .checked_add(Vector::new(self.body.min.x, self.body.min.y))?;
        let max = self
            .position
            .checked_add(Vector::new(self.body.max.x, self.body.max.y))?;
        Some(Rect::new(min, max))
    }
}

/// A parent-side connection point on a [`SheetSymbol`]. Binds BY NAME to the
/// [`HierarchicalPort`] of the same name in the referenced child sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetPin {
    pub id: SheetPinId,
    /// The binding key: matched against child [`HierarchicalPort`] names.
    pub name: String,
    pub direction: PortDirection,
    pub side: SheetPinSide,
    /// Connection point offset from the owning instance's `position`.
    pub offset: Point,
}

/// A hierarchical port defined IN a child sheet — the boundary crossing a parent
/// [`SheetPin`] binds to by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HierarchicalPort {
    pub id: HierarchicalPortId,
    pub name: String,
    pub direction: PortDirection,
    pub position: Point,
    pub orientation: Orientation,
}
