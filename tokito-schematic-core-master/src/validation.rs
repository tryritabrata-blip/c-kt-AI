use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::model::{
    Anchor, BusEdgeId, BusEntryId, BusPathId, CoreDocument, HierarchicalPortId, NetId, NodeKind,
    PinKey, Sheet, SheetId, SheetPinId, SheetSymbolId, SymbolId, WireEdgeId, WirePathId,
};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ValidationError {
    #[error("sheet map key '{key}' does not match embedded id '{actual}'")]
    SheetKeyMismatch { key: SheetId, actual: SheetId },
    #[error("sheet id must not be empty")]
    EmptySheetId,
    #[error("sheet order contains duplicate id '{sheet}'")]
    DuplicateSheetOrder { sheet: SheetId },
    #[error("sheet order omits or invents sheet ids")]
    SheetOrderMismatch,
    #[error("sheet '{sheet}' has invalid page size {width}x{height}")]
    InvalidPageSize {
        sheet: SheetId,
        width: f64,
        height: f64,
    },
    #[error("{kind} map key {key} does not match embedded id {actual}")]
    ItemKeyMismatch {
        kind: &'static str,
        key: Uuid,
        actual: Uuid,
    },
    #[error("UUID {id} is reused by {first} and {second}")]
    DuplicateItemId {
        id: Uuid,
        first: &'static str,
        second: &'static str,
    },
    #[error("symbol {symbol_id} pin map key '{key}' does not match embedded key '{actual}'")]
    PinKeyMismatch {
        symbol_id: SymbolId,
        key: PinKey,
        actual: PinKey,
    },
    #[error("symbol {symbol_id} pin order contains duplicate key '{key}'")]
    DuplicatePinOrder { symbol_id: SymbolId, key: PinKey },
    #[error("symbol {symbol_id} pin order omits or invents keys")]
    PinOrderMismatch { symbol_id: SymbolId },
    #[error("wire path {path_id} has no edges")]
    EmptyWirePath { path_id: WirePathId },
    #[error("wire path {path_id} edge order contains duplicate edge {edge_id}")]
    DuplicateEdgeOrder {
        path_id: WirePathId,
        edge_id: WireEdgeId,
    },
    #[error("wire path {path_id} edge order omits or invents edges")]
    EdgeOrderMismatch { path_id: WirePathId },
    #[error("wire path {path_id} has a zero-length edge {edge_id}")]
    ZeroLengthEdge {
        path_id: WirePathId,
        edge_id: WireEdgeId,
    },
    #[error("wire path {path_id} has a non-orthogonal edge {edge_id}")]
    NonOrthogonalEdge {
        path_id: WirePathId,
        edge_id: WireEdgeId,
    },
    #[error("wire path {path_id} is discontinuous before edge {edge_id}")]
    DiscontinuousPath {
        path_id: WirePathId,
        edge_id: WireEdgeId,
    },
    #[error("wire path {path_id} references missing logical net {net_id}")]
    MissingLogicalNet { path_id: WirePathId, net_id: NetId },
    #[error("{owner} references missing symbol {symbol_id}")]
    MissingAnchorSymbol { owner: String, symbol_id: SymbolId },
    #[error("{owner} references missing pin '{pin}' on symbol {symbol_id}")]
    MissingAnchorPin {
        owner: String,
        symbol_id: SymbolId,
        pin: PinKey,
    },
    #[error("{owner} references missing topology node {node_id}")]
    MissingAnchorNode { owner: String, node_id: Uuid },
    #[error("{owner} uses a {anchor_kind} anchor for a {node_kind} node")]
    AnchorNodeKindMismatch {
        owner: String,
        anchor_kind: &'static str,
        node_kind: &'static str,
    },
    #[error("{owner} anchor resolves to a different point")]
    AnchorPositionMismatch { owner: String },
    #[error("symbol {symbol_id} body rect has min greater than max")]
    InvalidSymbolBody { symbol_id: SymbolId },
    #[error("sheet symbol {sheet_symbol} references missing child sheet '{child}'")]
    SheetSymbolMissingChild {
        sheet_symbol: SheetSymbolId,
        child: SheetId,
    },
    #[error("sheet symbol {sheet_symbol} on sheet '{sheet}' instantiates its own host sheet")]
    SheetSymbolSelfChild {
        sheet_symbol: SheetSymbolId,
        sheet: SheetId,
    },
    #[error("sheet-symbol instantiation forms a cycle through sheet '{sheet}'")]
    SheetInstantiationCycle { sheet: SheetId },
    #[error("sheet symbol {sheet_symbol} body rect has min greater than max")]
    InvalidSheetSymbolBody { sheet_symbol: SheetSymbolId },
    #[error("sheet symbol {sheet_symbol} pin map key {key} does not match embedded id {actual}")]
    SheetPinKeyMismatch {
        sheet_symbol: SheetSymbolId,
        key: SheetPinId,
        actual: SheetPinId,
    },
    #[error("sheet symbol {sheet_symbol} pin order contains duplicate pin {pin}")]
    DuplicateSheetPinOrder {
        sheet_symbol: SheetSymbolId,
        pin: SheetPinId,
    },
    #[error("sheet symbol {sheet_symbol} pin order omits or invents pins")]
    SheetPinOrderMismatch { sheet_symbol: SheetSymbolId },
    #[error("sheet symbol {sheet_symbol} has duplicate sheet-pin name '{name}'")]
    DuplicateSheetPinName {
        sheet_symbol: SheetSymbolId,
        name: String,
    },
    #[error("sheet '{sheet}' has duplicate hierarchical-port name '{name}'")]
    DuplicatePortName { sheet: SheetId, name: String },
    #[error("{owner} references missing sheet symbol {sheet_symbol}")]
    MissingAnchorSheetSymbol {
        owner: String,
        sheet_symbol: SheetSymbolId,
    },
    #[error("{owner} references missing sheet pin {pin} on sheet symbol {sheet_symbol}")]
    MissingAnchorSheetPin {
        owner: String,
        sheet_symbol: SheetSymbolId,
        pin: SheetPinId,
    },
    #[error("{owner} references missing hierarchical port {port}")]
    MissingAnchorPort {
        owner: String,
        port: HierarchicalPortId,
    },
    #[error("{owner} references missing bus entry {entry}")]
    MissingAnchorBusEntry { owner: String, entry: BusEntryId },
    #[error("bus path {path} has no edges")]
    EmptyBusPath { path: BusPathId },
    #[error("bus path {path} edge order contains duplicate edge {edge}")]
    DuplicateBusEdgeOrder { path: BusPathId, edge: BusEdgeId },
    #[error("bus path {path} edge order omits or invents edges")]
    BusEdgeOrderMismatch { path: BusPathId },
    #[error("bus path {path} has a zero-length edge {edge}")]
    ZeroLengthBusEdge { path: BusPathId, edge: BusEdgeId },
    #[error("bus path {path} has a non-orthogonal edge {edge}")]
    NonOrthogonalBusEdge { path: BusPathId, edge: BusEdgeId },
    #[error("bus path {path} is discontinuous before edge {edge}")]
    DiscontinuousBusPath { path: BusPathId, edge: BusEdgeId },
    #[error("bus entry {entry} references missing bus path {bus}")]
    BusEntryMissingBus { entry: BusEntryId, bus: BusPathId },
    #[error("bus entry {entry} has an empty member")]
    BusEntryEmptyMember { entry: BusEntryId },
    #[error("bus entry {entry} is not anchored on any edge of bus {bus}")]
    BusEntryNotOnBus { entry: BusEntryId, bus: BusPathId },
}

impl CoreDocument {
    pub fn validate(&self) -> Vec<ValidationError> {
        let mut errors = Vec::new();
        let mut item_ids = BTreeMap::<Uuid, &'static str>::new();
        let mut ordered_sheets = BTreeSet::new();
        for sheet_id in &self.sheet_order {
            if !ordered_sheets.insert(sheet_id) {
                errors.push(ValidationError::DuplicateSheetOrder {
                    sheet: sheet_id.clone(),
                });
            }
        }
        if ordered_sheets.len() != self.sheets.len()
            || ordered_sheets
                .iter()
                .any(|sheet_id| !self.sheets.contains_key(*sheet_id))
        {
            errors.push(ValidationError::SheetOrderMismatch);
        }

        for (id, net) in &self.logical_nets {
            if id != &net.id {
                errors.push(ValidationError::ItemKeyMismatch {
                    kind: "logical net",
                    key: id.0,
                    actual: net.id.0,
                });
            }
            track_id(&mut item_ids, id.0, "logical net", &mut errors);
        }

        for (sheet_id, sheet) in &self.sheets {
            if sheet_id != &sheet.id {
                errors.push(ValidationError::SheetKeyMismatch {
                    key: sheet_id.clone(),
                    actual: sheet.id.clone(),
                });
            }
            if sheet.id.0.trim().is_empty() {
                errors.push(ValidationError::EmptySheetId);
            }
            validate_sheet(self, sheet, &mut item_ids, &mut errors);
        }

        validate_no_instantiation_cycles(self, &mut errors);

        errors
    }
}

/// Sheet-symbol instantiation must be acyclic (a DAG). Self-instantiation
/// (child == host) is reported per sheet symbol in `validate_sheet`; this catches
/// cycles of length >= 2 (A instantiates B, B instantiates A, ...). Deterministic
/// (BTree ordering) and iterative (explicit stack, no recursion hazard).
fn validate_no_instantiation_cycles(document: &CoreDocument, errors: &mut Vec<ValidationError>) {
    let mut adjacency: BTreeMap<&SheetId, BTreeSet<&SheetId>> = BTreeMap::new();
    for (sheet_id, sheet) in &document.sheets {
        let children = adjacency.entry(sheet_id).or_default();
        for sheet_symbol in sheet.sheet_symbols.values() {
            // Skip self-edges (covered by SheetSymbolSelfChild) and dangling
            // children (covered by SheetSymbolMissingChild).
            if &sheet_symbol.child != sheet_id && document.sheets.contains_key(&sheet_symbol.child)
            {
                children.insert(&sheet_symbol.child);
            }
        }
    }
    for start in document.sheets.keys() {
        // Can `start` reach itself through one or more instantiation edges?
        let mut stack: Vec<&SheetId> = adjacency
            .get(start)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        let mut seen: BTreeSet<&SheetId> = BTreeSet::new();
        let mut on_cycle = false;
        while let Some(node) = stack.pop() {
            if node == start {
                on_cycle = true;
                break;
            }
            if !seen.insert(node) {
                continue;
            }
            if let Some(next) = adjacency.get(node) {
                stack.extend(next.iter().copied());
            }
        }
        if on_cycle {
            errors.push(ValidationError::SheetInstantiationCycle {
                sheet: start.clone(),
            });
        }
    }
}

fn validate_sheet(
    document: &CoreDocument,
    sheet: &Sheet,
    item_ids: &mut BTreeMap<Uuid, &'static str>,
    errors: &mut Vec<ValidationError>,
) {
    if !sheet.page_size.width.is_finite()
        || !sheet.page_size.height.is_finite()
        || sheet.page_size.width <= 0.0
        || sheet.page_size.height <= 0.0
    {
        errors.push(ValidationError::InvalidPageSize {
            sheet: sheet.id.clone(),
            width: sheet.page_size.width,
            height: sheet.page_size.height,
        });
    }

    for (id, symbol) in &sheet.symbols {
        check_id(item_ids, id.0, symbol.id.0, "symbol", errors);
        let mut ordered = BTreeSet::new();
        for key in &symbol.pin_order {
            if !ordered.insert(key) {
                errors.push(ValidationError::DuplicatePinOrder {
                    symbol_id: *id,
                    key: key.clone(),
                });
            }
        }
        if ordered.len() != symbol.pins.len()
            || ordered.iter().any(|key| !symbol.pins.contains_key(key))
        {
            errors.push(ValidationError::PinOrderMismatch { symbol_id: *id });
        }
        for (key, pin) in &symbol.pins {
            if key != &pin.key {
                errors.push(ValidationError::PinKeyMismatch {
                    symbol_id: *id,
                    key: key.clone(),
                    actual: pin.key.clone(),
                });
            }
        }
        if let Some(body) = &symbol.body {
            if body.min.x > body.max.x || body.min.y > body.max.y {
                errors.push(ValidationError::InvalidSymbolBody { symbol_id: *id });
            }
        }
    }

    for (id, sheet_symbol) in &sheet.sheet_symbols {
        check_id(item_ids, id.0, sheet_symbol.id.0, "sheet symbol", errors);
        if !document.sheets.contains_key(&sheet_symbol.child) {
            errors.push(ValidationError::SheetSymbolMissingChild {
                sheet_symbol: *id,
                child: sheet_symbol.child.clone(),
            });
        }
        // A sheet cannot instantiate its own host sheet (degenerate 1-cycle).
        if sheet_symbol.child == sheet.id {
            errors.push(ValidationError::SheetSymbolSelfChild {
                sheet_symbol: *id,
                sheet: sheet.id.clone(),
            });
        }
        if sheet_symbol.body.min.x > sheet_symbol.body.max.x
            || sheet_symbol.body.min.y > sheet_symbol.body.max.y
        {
            errors.push(ValidationError::InvalidSheetSymbolBody { sheet_symbol: *id });
        }
        let mut ordered = BTreeSet::new();
        for pin_id in &sheet_symbol.pin_order {
            if !ordered.insert(*pin_id) {
                errors.push(ValidationError::DuplicateSheetPinOrder {
                    sheet_symbol: *id,
                    pin: *pin_id,
                });
            }
        }
        if ordered.len() != sheet_symbol.pins.len()
            || ordered
                .iter()
                .any(|pin| !sheet_symbol.pins.contains_key(pin))
        {
            errors.push(ValidationError::SheetPinOrderMismatch { sheet_symbol: *id });
        }
        let mut pin_names = BTreeMap::<&str, usize>::new();
        for (pin_id, pin) in &sheet_symbol.pins {
            check_id(item_ids, pin_id.0, pin.id.0, "sheet pin", errors);
            if pin_id != &pin.id {
                errors.push(ValidationError::SheetPinKeyMismatch {
                    sheet_symbol: *id,
                    key: *pin_id,
                    actual: pin.id,
                });
            }
            // Binding is by name, so duplicate names on one instance are ambiguous.
            let count = pin_names.entry(pin.name.as_str()).or_insert(0);
            *count += 1;
            if *count == 2 {
                errors.push(ValidationError::DuplicateSheetPinName {
                    sheet_symbol: *id,
                    name: pin.name.clone(),
                });
            }
        }
    }

    let mut port_names = BTreeMap::<&str, usize>::new();
    for (id, port) in &sheet.hierarchical_ports {
        check_id(item_ids, id.0, port.id.0, "hierarchical port", errors);
        let count = port_names.entry(port.name.as_str()).or_insert(0);
        *count += 1;
        if *count == 2 {
            errors.push(ValidationError::DuplicatePortName {
                sheet: sheet.id.clone(),
                name: port.name.clone(),
            });
        }
    }

    for (id, node) in &sheet.nodes {
        check_id(item_ids, id.0, node.id.0, "topology node", errors);
    }
    for (id, label) in &sheet.labels {
        check_id(item_ids, id.0, label.id.0, "net label", errors);
    }
    for (id, port) in &sheet.power_ports {
        check_id(item_ids, id.0, port.id.0, "power port", errors);
    }
    for (id, no_connect) in &sheet.no_connects {
        check_id(item_ids, id.0, no_connect.id.0, "no-connect", errors);
        if let Some(anchor) = &no_connect.anchor {
            validate_anchor(
                document,
                sheet,
                anchor,
                no_connect.position,
                format!("no-connect {}", id.0),
                errors,
            );
        }
    }
    for (id, text) in &sheet.text_items {
        check_id(item_ids, id.0, text.id.0, "text item", errors);
    }
    for (id, bus) in &sheet.buses {
        check_id(item_ids, id.0, bus.id.0, "bus", errors);
    }
    for (id, marker) in &sheet.markers {
        check_id(item_ids, id.0, marker.id.0, "compatibility marker", errors);
    }

    validate_bus_paths(sheet, item_ids, errors);
    validate_bus_entries(sheet, item_ids, errors);

    for (path_id, path) in &sheet.wire_paths {
        check_id(item_ids, path_id.0, path.id.0, "wire path", errors);
        if path.edges.is_empty() {
            errors.push(ValidationError::EmptyWirePath { path_id: *path_id });
        }
        if let Some(net_id) = path.logical_net {
            if !document.logical_nets.contains_key(&net_id) {
                errors.push(ValidationError::MissingLogicalNet {
                    path_id: *path_id,
                    net_id,
                });
            }
        }

        let mut ordered = BTreeSet::new();
        for edge_id in &path.edge_order {
            if !ordered.insert(*edge_id) {
                errors.push(ValidationError::DuplicateEdgeOrder {
                    path_id: *path_id,
                    edge_id: *edge_id,
                });
            }
        }
        if ordered.len() != path.edges.len()
            || ordered.iter().any(|id| !path.edges.contains_key(id))
        {
            errors.push(ValidationError::EdgeOrderMismatch { path_id: *path_id });
        }

        let mut previous_end = None;
        for edge_id in &path.edge_order {
            let Some(edge) = path.edges.get(edge_id) else {
                continue;
            };
            check_id(item_ids, edge_id.0, edge.id.0, "wire edge", errors);
            if edge.start.position == edge.end.position {
                errors.push(ValidationError::ZeroLengthEdge {
                    path_id: *path_id,
                    edge_id: *edge_id,
                });
            }
            if !edge.is_orthogonal() {
                errors.push(ValidationError::NonOrthogonalEdge {
                    path_id: *path_id,
                    edge_id: *edge_id,
                });
            }
            if previous_end.is_some_and(|point| point != edge.start.position) {
                errors.push(ValidationError::DiscontinuousPath {
                    path_id: *path_id,
                    edge_id: *edge_id,
                });
            }
            previous_end = Some(edge.end.position);
            validate_anchor(
                document,
                sheet,
                &edge.start.anchor,
                edge.start.position,
                format!("wire edge {} start", edge_id.0),
                errors,
            );
            validate_anchor(
                document,
                sheet,
                &edge.end.anchor,
                edge.end.position,
                format!("wire edge {} end", edge_id.0),
                errors,
            );
        }
    }
}

/// Validates every [`crate::BusPath`] on a sheet with the same geometric rules
/// as wires: non-empty, an `edge_order` that is a permutation of the edge keys,
/// and every edge non-zero, orthogonal, and continuous with its predecessor.
fn validate_bus_paths(
    sheet: &Sheet,
    item_ids: &mut BTreeMap<Uuid, &'static str>,
    errors: &mut Vec<ValidationError>,
) {
    for (path_id, path) in &sheet.bus_paths {
        check_id(item_ids, path_id.0, path.id.0, "bus path", errors);
        if path.edges.is_empty() {
            errors.push(ValidationError::EmptyBusPath { path: *path_id });
        }
        let mut ordered = BTreeSet::new();
        for edge_id in &path.edge_order {
            if !ordered.insert(*edge_id) {
                errors.push(ValidationError::DuplicateBusEdgeOrder {
                    path: *path_id,
                    edge: *edge_id,
                });
            }
        }
        if ordered.len() != path.edges.len()
            || ordered.iter().any(|id| !path.edges.contains_key(id))
        {
            errors.push(ValidationError::BusEdgeOrderMismatch { path: *path_id });
        }
        let mut previous_end = None;
        for edge_id in &path.edge_order {
            let Some(edge) = path.edges.get(edge_id) else {
                continue;
            };
            check_id(item_ids, edge_id.0, edge.id.0, "bus edge", errors);
            if edge.start == edge.end {
                errors.push(ValidationError::ZeroLengthBusEdge {
                    path: *path_id,
                    edge: *edge_id,
                });
            }
            if !edge.is_orthogonal() {
                errors.push(ValidationError::NonOrthogonalBusEdge {
                    path: *path_id,
                    edge: *edge_id,
                });
            }
            if previous_end.is_some_and(|point| point != edge.start) {
                errors.push(ValidationError::DiscontinuousBusPath {
                    path: *path_id,
                    edge: *edge_id,
                });
            }
            previous_end = Some(edge.end);
        }
    }
}

/// Validates bus rippers: each must reference a real bus, tap a syntactically
/// non-empty member, and anchor its `bus_point` on one of that bus's edges.
/// Whether the member is actually in the bus's member set is a *connectivity*
/// diagnostic, not a hard error (a rename can transiently orphan a tap).
fn validate_bus_entries(
    sheet: &Sheet,
    item_ids: &mut BTreeMap<Uuid, &'static str>,
    errors: &mut Vec<ValidationError>,
) {
    for (id, entry) in &sheet.bus_entries {
        check_id(item_ids, id.0, entry.id.0, "bus entry", errors);
        if entry.member.trim().is_empty() {
            errors.push(ValidationError::BusEntryEmptyMember { entry: *id });
        }
        match sheet.bus_paths.get(&entry.bus) {
            None => errors.push(ValidationError::BusEntryMissingBus {
                entry: *id,
                bus: entry.bus,
            }),
            Some(bus) => {
                if !bus.edge_contains(entry.bus_point) {
                    errors.push(ValidationError::BusEntryNotOnBus {
                        entry: *id,
                        bus: entry.bus,
                    });
                }
            }
        }
    }
}

fn validate_anchor(
    document: &CoreDocument,
    sheet: &Sheet,
    anchor: &Anchor,
    position: crate::geometry::Point,
    owner: String,
    errors: &mut Vec<ValidationError>,
) {
    match anchor {
        Anchor::Pin(pin) => {
            let Some(symbol) = sheet.symbols.get(&pin.symbol_id) else {
                errors.push(ValidationError::MissingAnchorSymbol {
                    owner,
                    symbol_id: pin.symbol_id,
                });
                return;
            };
            let Some(anchor_position) = symbol.absolute_pin_position(&pin.pin) else {
                errors.push(ValidationError::MissingAnchorPin {
                    owner,
                    symbol_id: pin.symbol_id,
                    pin: pin.pin.clone(),
                });
                return;
            };
            if anchor_position != position {
                errors.push(ValidationError::AnchorPositionMismatch { owner });
            }
        }
        Anchor::Junction(node_id) | Anchor::Free(node_id) => {
            let Some(node) = sheet.nodes.get(node_id) else {
                errors.push(ValidationError::MissingAnchorNode {
                    owner,
                    node_id: node_id.0,
                });
                return;
            };
            let expected = if matches!(anchor, Anchor::Junction(_)) {
                NodeKind::Junction
            } else {
                NodeKind::Free
            };
            if node.kind != expected {
                errors.push(ValidationError::AnchorNodeKindMismatch {
                    owner: owner.clone(),
                    anchor_kind: node_kind_name(expected),
                    node_kind: node_kind_name(node.kind),
                });
            }
            if node.position != position {
                errors.push(ValidationError::AnchorPositionMismatch { owner });
            }
        }
        Anchor::SheetPin(sheet_pin) => {
            let Some(instance) = sheet.sheet_symbols.get(&sheet_pin.sheet_symbol) else {
                errors.push(ValidationError::MissingAnchorSheetSymbol {
                    owner,
                    sheet_symbol: sheet_pin.sheet_symbol,
                });
                return;
            };
            let Some(anchor_position) = instance.absolute_pin_position(sheet_pin.pin) else {
                errors.push(ValidationError::MissingAnchorSheetPin {
                    owner,
                    sheet_symbol: sheet_pin.sheet_symbol,
                    pin: sheet_pin.pin,
                });
                return;
            };
            if anchor_position != position {
                errors.push(ValidationError::AnchorPositionMismatch { owner });
            }
        }
        Anchor::Port(port_id) => {
            let Some(port) = sheet.hierarchical_ports.get(port_id) else {
                errors.push(ValidationError::MissingAnchorPort {
                    owner,
                    port: *port_id,
                });
                return;
            };
            if port.position != position {
                errors.push(ValidationError::AnchorPositionMismatch { owner });
            }
        }
        Anchor::BusEntry(entry_id) => {
            let Some(entry) = sheet.bus_entries.get(entry_id) else {
                errors.push(ValidationError::MissingAnchorBusEntry {
                    owner,
                    entry: *entry_id,
                });
                return;
            };
            if entry.wire_point != position {
                errors.push(ValidationError::AnchorPositionMismatch { owner });
            }
        }
    }

    // Keep this lookup intentional: validation must never rely on a derived
    // connectivity cache to resolve persistent anchors.
    let _ = document;
}

fn node_kind_name(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Junction => "junction",
        NodeKind::Free => "free",
    }
}

fn check_id(
    item_ids: &mut BTreeMap<Uuid, &'static str>,
    key: Uuid,
    actual: Uuid,
    kind: &'static str,
    errors: &mut Vec<ValidationError>,
) {
    if key != actual {
        errors.push(ValidationError::ItemKeyMismatch { kind, key, actual });
    }
    track_id(item_ids, key, kind, errors);
}

fn track_id(
    ids: &mut BTreeMap<Uuid, &'static str>,
    id: Uuid,
    kind: &'static str,
    errors: &mut Vec<ValidationError>,
) {
    if let Some(first) = ids.insert(id, kind) {
        errors.push(ValidationError::DuplicateItemId {
            id,
            first,
            second: kind,
        });
    }
}
