use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::{
    Anchor, BusEntry, BusEntryId, BusName, BusNameError, BusPath, BusPathId, CoreDocument,
    HierarchicalPort, HierarchicalPortId, LogicalNet, Mirror, NetId, NodeId, NodeKind, PinKey,
    Point, ResourceLimitError, ResourceLimits, Rotation, Sheet, SheetId, SheetPinId, SheetSymbol,
    SheetSymbolId, SymbolId, SymbolInstance, TopologyNode, ValidationError, Vector, WireEdge,
    WireEdgeId, WireEndpoint, WirePath, WirePathId,
};

/// A semantic edit accepted by the canonical core.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Atomically publishes a fully adapted document. This is the migration
    /// boundary for callers that already stage a semantic edit batch in their
    /// own format; it still validates and records one reversible transaction.
    ReplaceDocument {
        document: Box<CoreDocument>,
    },
    PlaceSymbol {
        sheet: SheetId,
        symbol: SymbolInstance,
    },
    RemoveSymbol {
        sheet: SheetId,
        symbol: SymbolId,
    },
    MoveSymbol {
        sheet: SheetId,
        symbol: SymbolId,
        to: Point,
    },
    /// Batched multi-move (plan §4.3). Transforms every co-selected symbol in
    /// one shot: wires whose *both* endpoints co-move by the same delta are
    /// pure-translated (no re-bending), avoiding the bend accumulation that
    /// sequential single moves cause. The sheet is resolved per symbol.
    MoveSymbols(Vec<(SymbolId, Point)>),
    /// Segment nudge (plan §4.4). Moves one wire edge along its perpendicular,
    /// pin-anchor-scoped: it touches only that edge's bend nodes and the edges
    /// sharing them, never the rest of the net.
    MoveWireEdge {
        sheet: SheetId,
        path: WirePathId,
        edge: WireEdgeId,
        to: Point,
    },
    RotateSymbol {
        sheet: SheetId,
        symbol: SymbolId,
        rotation: Rotation,
    },
    MirrorSymbol {
        sheet: SheetId,
        symbol: SymbolId,
        mirror: Mirror,
    },
    PutWirePath {
        sheet: SheetId,
        path: WirePath,
    },
    RemoveWirePath {
        sheet: SheetId,
        path: WirePathId,
    },
    SplitEdge {
        sheet: SheetId,
        path: WirePathId,
        edge: WireEdgeId,
        at: Point,
        junction: NodeId,
        first_edge: WireEdgeId,
        second_edge: WireEdgeId,
    },
    AddJunction {
        sheet: SheetId,
        junction: TopologyNode,
    },
    RemoveJunction {
        sheet: SheetId,
        junction: NodeId,
    },
    PutLogicalNet(LogicalNet),
    RenameNet {
        net: NetId,
        name: Option<String>,
    },
    // --- P4 hierarchy (§7 P4) ---
    /// Place a sheet-symbol instance (parent-side) on a sheet. Validation
    /// rejects a dangling child reference, duplicate sheet-pin names, etc.
    AddSheetSymbol {
        sheet: SheetId,
        sheet_symbol: Box<SheetSymbol>,
    },
    /// Remove a sheet symbol. Refused (not cascaded) while a wire anchors to any
    /// of its pins — mirrors `RemoveSymbol`'s `SymbolInUse` safety.
    RemoveSheetSymbol {
        sheet: SheetId,
        sheet_symbol: SheetSymbolId,
    },
    /// Move a sheet symbol; anchored wire endpoints follow its pins and moved
    /// legs re-orthogonalize with an inserted bend, like `MoveSymbol`.
    MoveSheetSymbol {
        sheet: SheetId,
        sheet_symbol: SheetSymbolId,
        to: Point,
    },
    /// Rename one sheet pin. Binding is by name, so this may bind/unbind the pin
    /// from its child port; the change is local and never cascades (see
    /// `RenameHierarchicalPort`).
    RenameSheetPin {
        sheet: SheetId,
        sheet_symbol: SheetSymbolId,
        pin: SheetPinId,
        name: String,
    },
    /// Add a hierarchical port (child-side) to a sheet.
    AddHierarchicalPort {
        sheet: SheetId,
        port: Box<HierarchicalPort>,
    },
    /// Remove a hierarchical port. Refused while a wire anchors to it.
    RemoveHierarchicalPort {
        sheet: SheetId,
        port: HierarchicalPortId,
    },
    /// Move a hierarchical port; anchored wire endpoints follow it.
    MoveHierarchicalPort {
        sheet: SheetId,
        port: HierarchicalPortId,
        to: Point,
    },
    /// Rename a hierarchical port. Renaming does NOT auto-rename bound sheet
    /// pins: binding is by name, so a rename simply re-binds/un-binds and the
    /// next `ConnectivitySnapshot` surfaces any `UnboundSheetPin` /
    /// `UnboundHierarchicalPort` diagnostic. Keeping the edit local makes it
    /// atomic and cleanly reversible (KiCad behaves the same way).
    RenameHierarchicalPort {
        sheet: SheetId,
        port: HierarchicalPortId,
        name: String,
    },
    // --- P5 buses (§7 P5) ---
    /// Place (or replace) a routed bus with member semantics. Buses have no
    /// topology nodes of their own, so unlike `PutWirePath` there is no node
    /// vivify/GC — the insert is self-contained.
    PutBusPath {
        sheet: SheetId,
        bus_path: Box<BusPath>,
    },
    /// Remove a bus. Refused (not cascaded) while a ripper still taps it,
    /// mirroring `RemoveSymbol`'s in-use safety.
    RemoveBusPath {
        sheet: SheetId,
        bus_path: BusPathId,
    },
    /// Add a bus ripper tapping one member of a bus.
    AddBusEntry {
        sheet: SheetId,
        entry: Box<BusEntry>,
    },
    /// Remove a ripper. Refused while a wire anchors to it.
    RemoveBusEntry {
        sheet: SheetId,
        entry: BusEntryId,
    },
    /// Move a ripper's bus-side and wire-side points; anchored wire endpoints
    /// follow the wire point and moved legs re-orthogonalize with a bend.
    MoveBusEntry {
        sheet: SheetId,
        entry: BusEntryId,
        bus_point: Point,
        wire_point: Point,
    },
    /// Re-parse a bus's name and rebind its members. Rippers keep their `member`
    /// strings; any that a now-missing member orphans surface
    /// `BusEntryMemberNotInBus` on the next snapshot. The rename never cascades
    /// into rippers — consistent with `RenameHierarchicalPort`.
    RenameBus {
        sheet: SheetId,
        bus_path: BusPathId,
        name: String,
    },
    Batch(Vec<Command>),
}

/// A successfully validated transaction. The snapshots are private so callers
/// cannot bypass the command engine; they make rollback exact and deterministic.
#[derive(Debug, Clone)]
pub struct CommittedTransaction {
    command: Command,
    before: CoreDocument,
    after: CoreDocument,
    estimated_bytes: usize,
}

impl CommittedTransaction {
    pub fn command(&self) -> &Command {
        &self.command
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CommandError {
    #[error("sheet '{0}' does not exist")]
    MissingSheet(SheetId),
    #[error("symbol {0} does not exist")]
    MissingSymbol(SymbolId),
    #[error("symbol {0} already exists")]
    DuplicateSymbol(SymbolId),
    #[error("symbol {0} is still referenced by a wire")]
    SymbolInUse(SymbolId),
    #[error("wire path {0} does not exist")]
    MissingWirePath(WirePathId),
    #[error("wire edge {0} does not exist")]
    MissingWireEdge(WireEdgeId),
    #[error("logical net {0} does not exist")]
    MissingLogicalNet(NetId),
    #[error("junction {0} does not exist")]
    MissingJunction(NodeId),
    #[error("junction {0} is still referenced")]
    JunctionInUse(NodeId),
    #[error("topology node {0} already exists")]
    DuplicateNode(NodeId),
    #[error("split point must be in the strict interior of the edge")]
    InvalidSplitPoint,
    #[error("split edge identifiers must be distinct and unused")]
    DuplicateEdgeId,
    #[error("wire edge {0} is not orthogonal and cannot be nudged")]
    NonOrthogonalEdgeMove(WireEdgeId),
    #[error("wire edge endpoint anchored to symbol {0} cannot be moved by a segment nudge")]
    ImmovablePinEndpoint(SymbolId),
    #[error(
        "wire edge endpoint anchored to a hierarchy terminal cannot be moved by a segment nudge"
    )]
    ImmovableTerminalEndpoint,
    #[error("transaction failed validation")]
    Validation(Vec<ValidationError>),
    #[error(transparent)]
    ResourceLimit(#[from] ResourceLimitError),
    #[error("transaction needs about {estimated_bytes} bytes, exceeding undo limit {limit_bytes}")]
    HistoryLimit {
        estimated_bytes: usize,
        limit_bytes: usize,
    },
    #[error("undo stack is empty")]
    NothingToUndo,
    #[error("redo stack is empty")]
    NothingToRedo,
    #[error("sheet symbol {0} does not exist")]
    MissingSheetSymbol(SheetSymbolId),
    #[error("sheet symbol {0} already exists")]
    DuplicateSheetSymbol(SheetSymbolId),
    #[error("sheet symbol {0} is still referenced by a wire")]
    SheetSymbolInUse(SheetSymbolId),
    #[error("sheet pin {0} does not exist")]
    MissingSheetPin(SheetPinId),
    #[error("hierarchical port {0} does not exist")]
    MissingHierarchicalPort(HierarchicalPortId),
    #[error("hierarchical port {0} already exists")]
    DuplicateHierarchicalPort(HierarchicalPortId),
    #[error("hierarchical port {0} is still referenced by a wire")]
    PortInUse(HierarchicalPortId),
    #[error("bus path {0} does not exist")]
    MissingBusPath(BusPathId),
    #[error("bus path {0} is still referenced by a ripper")]
    BusPathInUse(BusPathId),
    #[error("bus entry {0} does not exist")]
    MissingBusEntry(BusEntryId),
    #[error("bus entry {0} already exists")]
    DuplicateBusEntry(BusEntryId),
    #[error("bus entry {0} is still referenced by a wire")]
    BusEntryInUse(BusEntryId),
    #[error("bus name is not well-formed: {0}")]
    InvalidBusName(#[from] BusNameError),
}

/// Applies commands to a staged document and publishes only validated results.
pub fn execute(
    document: &mut CoreDocument,
    command: Command,
) -> Result<CommittedTransaction, CommandError> {
    document.check_resource_limits(ResourceLimits::PRODUCTION)?;
    let before = document.clone();
    let mut after = before.clone();
    apply_unvalidated(&mut after, &command)?;
    after.check_resource_limits(ResourceLimits::PRODUCTION)?;
    let errors = after.validate();
    if !errors.is_empty() {
        return Err(CommandError::Validation(errors));
    }
    let estimated_bytes = before
        .estimated_size_bytes()
        .saturating_add(after.estimated_size_bytes());
    *document = after.clone();
    Ok(CommittedTransaction {
        command,
        before,
        after,
        estimated_bytes,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HistoryLimits {
    pub max_entries: usize,
    pub max_bytes: usize,
}

impl HistoryLimits {
    pub const PRODUCTION: Self = Self {
        max_entries: 256,
        max_bytes: 256 * 1024 * 1024,
    };
}

impl Default for HistoryLimits {
    fn default() -> Self {
        Self::PRODUCTION
    }
}

/// Reversible history over committed, validated transactions.
#[derive(Debug, Clone)]
pub struct CommandStack {
    undo: Vec<CommittedTransaction>,
    redo: Vec<CommittedTransaction>,
    history_bytes: usize,
    limits: HistoryLimits,
}

impl Default for CommandStack {
    fn default() -> Self {
        Self::with_limits(HistoryLimits::PRODUCTION)
    }
}

impl CommandStack {
    pub fn with_limits(limits: HistoryLimits) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            history_bytes: 0,
            limits,
        }
    }

    pub fn execute(
        &mut self,
        document: &mut CoreDocument,
        command: Command,
    ) -> Result<(), CommandError> {
        let transaction = execute(document, command)?;
        if transaction.estimated_bytes > self.limits.max_bytes {
            *document = transaction.before;
            return Err(CommandError::HistoryLimit {
                estimated_bytes: transaction.estimated_bytes,
                limit_bytes: self.limits.max_bytes,
            });
        }
        self.history_bytes = self.history_bytes.saturating_sub(history_bytes(&self.redo));
        self.redo.clear();
        self.history_bytes = self
            .history_bytes
            .saturating_add(transaction.estimated_bytes);
        self.undo.push(transaction);
        while self.undo.len() > self.limits.max_entries
            || self.history_bytes > self.limits.max_bytes
        {
            let evicted = self.undo.remove(0);
            self.history_bytes = self.history_bytes.saturating_sub(evicted.estimated_bytes);
        }
        Ok(())
    }

    pub fn undo(&mut self, document: &mut CoreDocument) -> Result<(), CommandError> {
        let transaction = self.undo.pop().ok_or(CommandError::NothingToUndo)?;
        *document = transaction.before.clone();
        self.redo.push(transaction);
        Ok(())
    }

    pub fn redo(&mut self, document: &mut CoreDocument) -> Result<(), CommandError> {
        let transaction = self.redo.pop().ok_or(CommandError::NothingToRedo)?;
        *document = transaction.after.clone();
        self.undo.push(transaction);
        Ok(())
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn estimated_history_bytes(&self) -> usize {
        self.history_bytes
    }
}

fn history_bytes(transactions: &[CommittedTransaction]) -> usize {
    transactions
        .iter()
        .map(|transaction| transaction.estimated_bytes)
        .fold(0_usize, usize::saturating_add)
}

/// Gesture-only state. It deliberately contains projections, not a document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewState {
    pub symbol_positions: BTreeMap<SymbolId, Point>,
    pub routes: BTreeMap<WirePathId, Vec<Point>>,
}

impl PreviewState {
    pub fn clear(&mut self) {
        self.symbol_positions.clear();
        self.routes.clear();
    }
}

fn apply_unvalidated(document: &mut CoreDocument, command: &Command) -> Result<(), CommandError> {
    match command {
        Command::ReplaceDocument { document: next } => {
            *document = (**next).clone();
        }
        Command::PlaceSymbol { sheet, symbol } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.symbols.contains_key(&symbol.id) {
                return Err(CommandError::DuplicateSymbol(symbol.id));
            }
            sheet.symbols.insert(symbol.id, symbol.clone());
        }
        Command::RemoveSymbol { sheet, symbol } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.wire_paths.values().any(|path| {
                path.edges.values().any(|edge| {
                    endpoint_uses_symbol(&edge.start, *symbol)
                        || endpoint_uses_symbol(&edge.end, *symbol)
                })
            }) {
                return Err(CommandError::SymbolInUse(*symbol));
            }
            sheet
                .symbols
                .remove(symbol)
                .ok_or(CommandError::MissingSymbol(*symbol))?;
        }
        Command::MoveSymbol { sheet, symbol, to } => {
            transform_symbol(document, sheet, *symbol, |instance| instance.position = *to)?;
        }
        Command::MoveSymbols(moves) => {
            move_symbols(document, moves)?;
        }
        Command::MoveWireEdge {
            sheet,
            path,
            edge,
            to,
        } => {
            move_wire_edge(document, sheet, *path, *edge, *to)?;
        }
        Command::RotateSymbol {
            sheet,
            symbol,
            rotation,
        } => {
            transform_symbol(document, sheet, *symbol, |instance| {
                instance.rotation = *rotation;
            })?;
        }
        Command::MirrorSymbol {
            sheet,
            symbol,
            mirror,
        } => {
            transform_symbol(document, sheet, *symbol, |instance| {
                instance.mirror = *mirror;
            })?;
        }
        Command::PutWirePath { sheet, path } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            sheet.wire_paths.insert(path.id, path.clone());
            // A wire path is self-describing geometry: vivify the Free bend
            // nodes it introduces (Junction nodes stay explicit), then collect
            // any Free node no path references anymore. This keeps freshly
            // routed multi-bend wires valid and reroute byte-deterministic.
            vivify_free_nodes(sheet);
            garbage_collect_free_nodes(sheet);
        }
        Command::RemoveWirePath { sheet, path } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            sheet
                .wire_paths
                .remove(path)
                .ok_or(CommandError::MissingWirePath(*path))?;
            garbage_collect_free_nodes(sheet);
        }
        Command::SplitEdge {
            sheet,
            path,
            edge,
            at,
            junction,
            first_edge,
            second_edge,
        } => split_edge(
            document,
            sheet,
            *path,
            *edge,
            *at,
            *junction,
            *first_edge,
            *second_edge,
        )?,
        Command::AddJunction { sheet, junction } => {
            if junction.kind != NodeKind::Junction {
                return Err(CommandError::MissingJunction(junction.id));
            }
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.nodes.insert(junction.id, junction.clone()).is_some() {
                return Err(CommandError::DuplicateNode(junction.id));
            }
        }
        Command::RemoveJunction { sheet, junction } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.wire_paths.values().any(|path| {
                path.edges.values().any(|edge| {
                    endpoint_uses_node(&edge.start, *junction)
                        || endpoint_uses_node(&edge.end, *junction)
                })
            }) {
                return Err(CommandError::JunctionInUse(*junction));
            }
            sheet
                .nodes
                .remove(junction)
                .ok_or(CommandError::MissingJunction(*junction))?;
        }
        Command::PutLogicalNet(net) => {
            document.logical_nets.insert(net.id, net.clone());
        }
        Command::RenameNet { net, name } => {
            document
                .logical_nets
                .get_mut(net)
                .ok_or(CommandError::MissingLogicalNet(*net))?
                .name = name.clone();
        }
        Command::AddSheetSymbol {
            sheet,
            sheet_symbol,
        } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.sheet_symbols.contains_key(&sheet_symbol.id) {
                return Err(CommandError::DuplicateSheetSymbol(sheet_symbol.id));
            }
            sheet
                .sheet_symbols
                .insert(sheet_symbol.id, (**sheet_symbol).clone());
        }
        Command::RemoveSheetSymbol {
            sheet,
            sheet_symbol,
        } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.wire_paths.values().any(|path| {
                path.edges.values().any(|edge| {
                    endpoint_uses_sheet_symbol(&edge.start, *sheet_symbol)
                        || endpoint_uses_sheet_symbol(&edge.end, *sheet_symbol)
                })
            }) {
                return Err(CommandError::SheetSymbolInUse(*sheet_symbol));
            }
            sheet
                .sheet_symbols
                .remove(sheet_symbol)
                .ok_or(CommandError::MissingSheetSymbol(*sheet_symbol))?;
        }
        Command::MoveSheetSymbol {
            sheet,
            sheet_symbol,
            to,
        } => {
            move_sheet_symbol(document, sheet, *sheet_symbol, *to)?;
        }
        Command::RenameSheetPin {
            sheet,
            sheet_symbol,
            pin,
            name,
        } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            let instance = sheet
                .sheet_symbols
                .get_mut(sheet_symbol)
                .ok_or(CommandError::MissingSheetSymbol(*sheet_symbol))?;
            instance
                .pins
                .get_mut(pin)
                .ok_or(CommandError::MissingSheetPin(*pin))?
                .name = name.clone();
        }
        Command::AddHierarchicalPort { sheet, port } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.hierarchical_ports.contains_key(&port.id) {
                return Err(CommandError::DuplicateHierarchicalPort(port.id));
            }
            sheet.hierarchical_ports.insert(port.id, (**port).clone());
        }
        Command::RemoveHierarchicalPort { sheet, port } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.wire_paths.values().any(|path| {
                path.edges.values().any(|edge| {
                    endpoint_uses_port(&edge.start, *port) || endpoint_uses_port(&edge.end, *port)
                })
            }) {
                return Err(CommandError::PortInUse(*port));
            }
            sheet
                .hierarchical_ports
                .remove(port)
                .ok_or(CommandError::MissingHierarchicalPort(*port))?;
        }
        Command::MoveHierarchicalPort { sheet, port, to } => {
            move_hierarchical_port(document, sheet, *port, *to)?;
        }
        Command::RenameHierarchicalPort { sheet, port, name } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            sheet
                .hierarchical_ports
                .get_mut(port)
                .ok_or(CommandError::MissingHierarchicalPort(*port))?
                .name = name.clone();
        }
        Command::PutBusPath { sheet, bus_path } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            sheet.bus_paths.insert(bus_path.id, (**bus_path).clone());
        }
        Command::RemoveBusPath { sheet, bus_path } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet
                .bus_entries
                .values()
                .any(|entry| entry.bus == *bus_path)
            {
                return Err(CommandError::BusPathInUse(*bus_path));
            }
            sheet
                .bus_paths
                .remove(bus_path)
                .ok_or(CommandError::MissingBusPath(*bus_path))?;
        }
        Command::AddBusEntry { sheet, entry } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.bus_entries.contains_key(&entry.id) {
                return Err(CommandError::DuplicateBusEntry(entry.id));
            }
            sheet.bus_entries.insert(entry.id, (**entry).clone());
        }
        Command::RemoveBusEntry { sheet, entry } => {
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            if sheet.wire_paths.values().any(|path| {
                path.edges.values().any(|edge| {
                    endpoint_uses_bus_entry(&edge.start, *entry)
                        || endpoint_uses_bus_entry(&edge.end, *entry)
                })
            }) {
                return Err(CommandError::BusEntryInUse(*entry));
            }
            sheet
                .bus_entries
                .remove(entry)
                .ok_or(CommandError::MissingBusEntry(*entry))?;
        }
        Command::MoveBusEntry {
            sheet,
            entry,
            bus_point,
            wire_point,
        } => {
            move_bus_entry(document, sheet, *entry, *bus_point, *wire_point)?;
        }
        Command::RenameBus {
            sheet,
            bus_path,
            name,
        } => {
            let parsed = BusName::parse(name)?;
            let sheet = document
                .sheets
                .get_mut(sheet)
                .ok_or_else(|| CommandError::MissingSheet(sheet.clone()))?;
            sheet
                .bus_paths
                .get_mut(bus_path)
                .ok_or(CommandError::MissingBusPath(*bus_path))?
                .name = parsed;
        }
        Command::Batch(commands) => {
            for command in commands {
                apply_unvalidated(document, command)?;
            }
        }
    }
    Ok(())
}

/// Move a sheet symbol (P4). Anchored wire endpoints follow the moved pins and
/// any leg made non-orthogonal by the move gains an inserted bend — the same
/// contract as [`transform_symbol`] for ordinary symbols.
fn move_sheet_symbol(
    document: &mut CoreDocument,
    sheet_id: &SheetId,
    sheet_symbol: SheetSymbolId,
    to: Point,
) -> Result<(), CommandError> {
    let sheet = document
        .sheets
        .get_mut(sheet_id)
        .ok_or_else(|| CommandError::MissingSheet(sheet_id.clone()))?;
    let pin_positions: BTreeMap<SheetPinId, Point> = {
        let instance = sheet
            .sheet_symbols
            .get_mut(&sheet_symbol)
            .ok_or(CommandError::MissingSheetSymbol(sheet_symbol))?;
        instance.position = to;
        instance
            .pins
            .keys()
            .filter_map(|pin| {
                instance
                    .absolute_pin_position(*pin)
                    .map(|position| (*pin, position))
            })
            .collect()
    };
    let mut new_nodes = Vec::new();
    for path in sheet.wire_paths.values_mut() {
        for edge in path.edges.values_mut() {
            sync_sheet_pin_endpoint(&mut edge.start, sheet_symbol, &pin_positions);
            sync_sheet_pin_endpoint(&mut edge.end, sheet_symbol, &pin_positions);
        }
        new_nodes.extend(orthogonalize_touching_edges(path, |endpoint| {
            endpoint_uses_sheet_symbol(endpoint, sheet_symbol)
        }));
    }
    for node in new_nodes {
        sheet.nodes.insert(node.id, node);
    }
    Ok(())
}

/// Move a hierarchical port (P4). Anchored wire endpoints follow it; moved legs
/// re-orthogonalize with an inserted bend.
fn move_hierarchical_port(
    document: &mut CoreDocument,
    sheet_id: &SheetId,
    port: HierarchicalPortId,
    to: Point,
) -> Result<(), CommandError> {
    let sheet = document
        .sheets
        .get_mut(sheet_id)
        .ok_or_else(|| CommandError::MissingSheet(sheet_id.clone()))?;
    sheet
        .hierarchical_ports
        .get_mut(&port)
        .ok_or(CommandError::MissingHierarchicalPort(port))?
        .position = to;
    let mut new_nodes = Vec::new();
    for path in sheet.wire_paths.values_mut() {
        for edge in path.edges.values_mut() {
            sync_port_endpoint(&mut edge.start, port, to);
            sync_port_endpoint(&mut edge.end, port, to);
        }
        new_nodes.extend(orthogonalize_touching_edges(path, |endpoint| {
            endpoint_uses_port(endpoint, port)
        }));
    }
    for node in new_nodes {
        sheet.nodes.insert(node.id, node);
    }
    Ok(())
}

/// Move a bus ripper (P5). Both the bus-side and wire-side points move; any wire
/// endpoint anchored to this ripper follows the new `wire_point`, and a leg the
/// move left non-orthogonal gains an inserted bend — the same contract as
/// [`move_hierarchical_port`].
fn move_bus_entry(
    document: &mut CoreDocument,
    sheet_id: &SheetId,
    entry: BusEntryId,
    bus_point: Point,
    wire_point: Point,
) -> Result<(), CommandError> {
    let sheet = document
        .sheets
        .get_mut(sheet_id)
        .ok_or_else(|| CommandError::MissingSheet(sheet_id.clone()))?;
    {
        let ripper = sheet
            .bus_entries
            .get_mut(&entry)
            .ok_or(CommandError::MissingBusEntry(entry))?;
        ripper.bus_point = bus_point;
        ripper.wire_point = wire_point;
    }
    let mut new_nodes = Vec::new();
    for path in sheet.wire_paths.values_mut() {
        for edge in path.edges.values_mut() {
            sync_bus_entry_endpoint(&mut edge.start, entry, wire_point);
            sync_bus_entry_endpoint(&mut edge.end, entry, wire_point);
        }
        new_nodes.extend(orthogonalize_touching_edges(path, |endpoint| {
            endpoint_uses_bus_entry(endpoint, entry)
        }));
    }
    for node in new_nodes {
        sheet.nodes.insert(node.id, node);
    }
    Ok(())
}

fn sync_bus_entry_endpoint(endpoint: &mut WireEndpoint, entry: BusEntryId, wire_point: Point) {
    if endpoint_uses_bus_entry(endpoint, entry) {
        endpoint.position = wire_point;
    }
}

fn endpoint_uses_bus_entry(endpoint: &WireEndpoint, entry: BusEntryId) -> bool {
    matches!(&endpoint.anchor, Anchor::BusEntry(id) if *id == entry)
}

fn sync_sheet_pin_endpoint(
    endpoint: &mut WireEndpoint,
    sheet_symbol: SheetSymbolId,
    positions: &BTreeMap<SheetPinId, Point>,
) {
    if let Anchor::SheetPin(sheet_pin) = &endpoint.anchor {
        if sheet_pin.sheet_symbol == sheet_symbol {
            if let Some(position) = positions.get(&sheet_pin.pin) {
                endpoint.position = *position;
            }
        }
    }
}

fn sync_port_endpoint(endpoint: &mut WireEndpoint, port: HierarchicalPortId, to: Point) {
    if endpoint_uses_port(endpoint, port) {
        endpoint.position = to;
    }
}

fn endpoint_uses_sheet_symbol(endpoint: &WireEndpoint, sheet_symbol: SheetSymbolId) -> bool {
    matches!(&endpoint.anchor, Anchor::SheetPin(sheet_pin) if sheet_pin.sheet_symbol == sheet_symbol)
}

fn endpoint_uses_port(endpoint: &WireEndpoint, port: HierarchicalPortId) -> bool {
    matches!(&endpoint.anchor, Anchor::Port(id) if *id == port)
}

/// Generic orthogonalization: for every edge one of whose endpoints satisfies
/// `touches` (a moved terminal) and that the move left non-orthogonal, insert a
/// single Free bend so the leg is orthogonal again. Deterministic bend ids
/// mirror [`orthogonalize_moved_pin_edges`].
fn orthogonalize_touching_edges(
    path: &mut WirePath,
    touches: impl Fn(&WireEndpoint) -> bool,
) -> Vec<TopologyNode> {
    let mut new_nodes = Vec::new();
    let original_order = path.edge_order.clone();
    for edge_id in original_order {
        let Some(edge) = path.edges.get(&edge_id).cloned() else {
            continue;
        };
        if (!touches(&edge.start) && !touches(&edge.end)) || edge.is_orthogonal() {
            continue;
        }
        let bend = Point::new(edge.end.position.x, edge.start.position.y);
        let node_id = NodeId::new(Uuid::new_v5(
            &edge_id.0,
            format!("move-bend:{}:{}", bend.x, bend.y).as_bytes(),
        ));
        let second_id = WireEdgeId::new(Uuid::new_v5(
            &edge_id.0,
            format!("move-edge-second:{}:{}", bend.x, bend.y).as_bytes(),
        ));
        let bend_anchor = Anchor::Free(node_id);
        new_nodes.push(TopologyNode {
            id: node_id,
            kind: NodeKind::Free,
            position: bend,
        });
        let first = WireEdge {
            id: edge_id,
            start: edge.start,
            end: WireEndpoint {
                position: bend,
                anchor: bend_anchor.clone(),
            },
        };
        let second = WireEdge {
            id: second_id,
            start: WireEndpoint {
                position: bend,
                anchor: bend_anchor,
            },
            end: edge.end,
        };
        path.edges.insert(edge_id, first);
        path.edges.insert(second_id, second);
        if let Some(index) = path.edge_order.iter().position(|id| *id == edge_id) {
            path.edge_order.insert(index + 1, second_id);
        }
    }
    new_nodes
}

fn transform_symbol(
    document: &mut CoreDocument,
    sheet_id: &SheetId,
    symbol_id: SymbolId,
    transform: impl FnOnce(&mut SymbolInstance),
) -> Result<(), CommandError> {
    let sheet = document
        .sheets
        .get_mut(sheet_id)
        .ok_or_else(|| CommandError::MissingSheet(sheet_id.clone()))?;
    let symbol = sheet
        .symbols
        .get_mut(&symbol_id)
        .ok_or(CommandError::MissingSymbol(symbol_id))?;
    transform(symbol);
    let pin_positions: BTreeMap<_, _> = symbol
        .pins
        .keys()
        .filter_map(|key| {
            symbol
                .absolute_pin_position(key)
                .map(|position| (key.clone(), position))
        })
        .collect();
    let mut new_nodes = Vec::new();
    for path in sheet.wire_paths.values_mut() {
        for edge in path.edges.values_mut() {
            sync_pin_endpoint(&mut edge.start, symbol_id, &pin_positions);
            sync_pin_endpoint(&mut edge.end, symbol_id, &pin_positions);
        }
        new_nodes.extend(orthogonalize_moved_pin_edges(path, symbol_id));
    }
    for node in new_nodes {
        sheet.nodes.insert(node.id, node);
    }
    Ok(())
}

/// Batched multi-move (plan §4.3). Applies every move, then per affected path
/// either pure-translates it (both ends co-move by the same delta) or
/// orthogonalizes the moved-pin legs. Batching is what lets a co-selected drag
/// transform once instead of degrading through N sequential single moves.
fn move_symbols(
    document: &mut CoreDocument,
    moves: &[(SymbolId, Point)],
) -> Result<(), CommandError> {
    let mut deltas: BTreeMap<SymbolId, Vector> = BTreeMap::new();
    let mut sheet_of: BTreeMap<SymbolId, SheetId> = BTreeMap::new();
    let mut sheets_touched: BTreeSet<SheetId> = BTreeSet::new();
    for (symbol, to) in moves {
        let sheet_id = document
            .sheet_id_of_symbol(*symbol)
            .cloned()
            .ok_or(CommandError::MissingSymbol(*symbol))?;
        let sheet = document
            .sheets
            .get_mut(&sheet_id)
            .ok_or_else(|| CommandError::MissingSheet(sheet_id.clone()))?;
        let instance = sheet
            .symbols
            .get_mut(symbol)
            .ok_or(CommandError::MissingSymbol(*symbol))?;
        deltas.insert(
            *symbol,
            Vector::new(to.x - instance.position.x, to.y - instance.position.y),
        );
        instance.position = *to;
        sheet_of.insert(*symbol, sheet_id.clone());
        sheets_touched.insert(sheet_id);
    }

    for sheet_id in sheets_touched {
        let sheet = document
            .sheets
            .get_mut(&sheet_id)
            .ok_or_else(|| CommandError::MissingSheet(sheet_id.clone()))?;
        // Pin positions after the move, for every moved symbol on this sheet.
        let mut pin_positions: BTreeMap<SymbolId, BTreeMap<PinKey, Point>> = BTreeMap::new();
        for symbol_id in deltas.keys() {
            if sheet_of.get(symbol_id) != Some(&sheet_id) {
                continue;
            }
            if let Some(instance) = sheet.symbols.get(symbol_id) {
                let map = instance
                    .pins
                    .keys()
                    .filter_map(|key| {
                        instance
                            .absolute_pin_position(key)
                            .map(|position| (key.clone(), position))
                    })
                    .collect();
                pin_positions.insert(*symbol_id, map);
            }
        }

        let mut node_translation: BTreeMap<NodeId, Point> = BTreeMap::new();
        let mut new_free_nodes: Vec<TopologyNode> = Vec::new();
        let path_ids: Vec<WirePathId> = sheet.wire_paths.keys().copied().collect();
        for path_id in path_ids {
            let path = sheet.wire_paths.get_mut(&path_id).expect("listed path");
            // Phase A: pin endpoints follow their symbols.
            for edge in path.edges.values_mut() {
                sync_moved_pin(&mut edge.start, &pin_positions);
                sync_moved_pin(&mut edge.end, &pin_positions);
            }
            // Phase B: classify co-move vs partial.
            let terminals = path_terminals(path);
            let co_move = terminals.and_then(|(start, end)| {
                let start_delta = terminal_delta(&start, &deltas, &sheet_of, &sheet_id)?;
                let end_delta = terminal_delta(&end, &deltas, &sheet_of, &sheet_id)?;
                (start_delta == end_delta).then_some(start_delta)
            });
            match co_move {
                Some(delta) => {
                    // Pure-translate: shift the whole wire, no re-bending.
                    for edge in path.edges.values_mut() {
                        for endpoint in [&mut edge.start, &mut edge.end] {
                            if let Anchor::Free(id) | Anchor::Junction(id) = &endpoint.anchor {
                                let moved = Point::new(
                                    endpoint.position.x.saturating_add(delta.dx),
                                    endpoint.position.y.saturating_add(delta.dy),
                                );
                                endpoint.position = moved;
                                node_translation.insert(*id, moved);
                            }
                        }
                    }
                }
                None => {
                    for symbol_id in pin_positions.keys() {
                        new_free_nodes.extend(orthogonalize_moved_pin_edges(path, *symbol_id));
                    }
                }
            }
        }
        for (id, position) in node_translation {
            if let Some(node) = sheet.nodes.get_mut(&id) {
                node.position = position;
            }
        }
        for node in new_free_nodes {
            sheet.nodes.insert(node.id, node);
        }
    }
    Ok(())
}

fn sync_moved_pin(
    endpoint: &mut WireEndpoint,
    pin_positions: &BTreeMap<SymbolId, BTreeMap<PinKey, Point>>,
) {
    if let Anchor::Pin(pin) = &endpoint.anchor {
        if let Some(position) = pin_positions
            .get(&pin.symbol_id)
            .and_then(|map| map.get(&pin.pin))
        {
            endpoint.position = *position;
        }
    }
}

fn path_terminals(path: &WirePath) -> Option<(WireEndpoint, WireEndpoint)> {
    let first = path.edge_order.first()?;
    let last = path.edge_order.last()?;
    let start = path.edges.get(first)?.start.clone();
    let end = path.edges.get(last)?.end.clone();
    Some((start, end))
}

fn terminal_delta(
    endpoint: &WireEndpoint,
    deltas: &BTreeMap<SymbolId, Vector>,
    sheet_of: &BTreeMap<SymbolId, SheetId>,
    sheet_id: &SheetId,
) -> Option<Vector> {
    let Anchor::Pin(pin) = &endpoint.anchor else {
        return None;
    };
    if sheet_of.get(&pin.symbol_id) != Some(sheet_id) {
        return None;
    }
    deltas.get(&pin.symbol_id).copied()
}

/// Segment nudge (plan §4.4): moves one edge along its perpendicular. Only the
/// edge's bend nodes (and the edges that share them) move; pins are immovable
/// and the rest of the net is untouched.
fn move_wire_edge(
    document: &mut CoreDocument,
    sheet_id: &SheetId,
    path_id: WirePathId,
    edge_id: WireEdgeId,
    to: Point,
) -> Result<(), CommandError> {
    let sheet = document
        .sheets
        .get_mut(sheet_id)
        .ok_or_else(|| CommandError::MissingSheet(sheet_id.clone()))?;
    let path = sheet
        .wire_paths
        .get(&path_id)
        .ok_or(CommandError::MissingWirePath(path_id))?;
    let edge = path
        .edges
        .get(&edge_id)
        .ok_or(CommandError::MissingWireEdge(edge_id))?;
    let horizontal = edge.start.position.y == edge.end.position.y;
    let vertical = edge.start.position.x == edge.end.position.x;
    if horizontal == vertical {
        // Both (zero-length) or neither (diagonal): not a nudgeable segment.
        return Err(CommandError::NonOrthogonalEdgeMove(edge_id));
    }
    let new_start = if horizontal {
        Point::new(edge.start.position.x, to.y)
    } else {
        Point::new(to.x, edge.start.position.y)
    };
    let new_end = if horizontal {
        Point::new(edge.end.position.x, to.y)
    } else {
        Point::new(to.x, edge.end.position.y)
    };

    let mut node_moves: Vec<(NodeId, Point)> = Vec::new();
    for (endpoint, target) in [(&edge.start, new_start), (&edge.end, new_end)] {
        match &endpoint.anchor {
            Anchor::Pin(pin) => return Err(CommandError::ImmovablePinEndpoint(pin.symbol_id)),
            Anchor::SheetPin(_) | Anchor::Port(_) | Anchor::BusEntry(_) => {
                return Err(CommandError::ImmovableTerminalEndpoint)
            }
            Anchor::Free(id) | Anchor::Junction(id) => node_moves.push((*id, target)),
        }
    }

    for (id, target) in &node_moves {
        if let Some(node) = sheet.nodes.get_mut(id) {
            node.position = *target;
        }
    }
    let moved: BTreeMap<NodeId, Point> = node_moves.into_iter().collect();
    // Sync the cached endpoint position of EVERY path referencing a moved node,
    // not just this edge's own path. A bent native wire imports as sibling
    // single-edge paths that share bend nodes (adapter `endpoint_anchor` mints
    // node id = v5(position)); moving a shared node while a sibling's cached
    // endpoint stays stale trips whole-document validation
    // (`AnchorPositionMismatch`). Mirrors how `MoveSymbols` syncs co-moved nodes.
    for path in sheet.wire_paths.values_mut() {
        for edge in path.edges.values_mut() {
            for endpoint in [&mut edge.start, &mut edge.end] {
                if let Anchor::Free(id) | Anchor::Junction(id) = &endpoint.anchor {
                    if let Some(target) = moved.get(id) {
                        endpoint.position = *target;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Vivifies Free bend nodes a wire path references but that don't yet exist.
fn vivify_free_nodes(sheet: &mut Sheet) {
    let mut to_add: Vec<TopologyNode> = Vec::new();
    for path in sheet.wire_paths.values() {
        for edge in path.edges.values() {
            for endpoint in [&edge.start, &edge.end] {
                if let Anchor::Free(id) = &endpoint.anchor {
                    if !sheet.nodes.contains_key(id) {
                        to_add.push(TopologyNode {
                            id: *id,
                            kind: NodeKind::Free,
                            position: endpoint.position,
                        });
                    }
                }
            }
        }
    }
    for node in to_add {
        sheet.nodes.entry(node.id).or_insert(node);
    }
}

/// Removes Free bend nodes no wire (or no-connect) references anymore. Junction
/// nodes are never collected here — they carry electrical intent and are only
/// removed by an explicit `RemoveJunction`.
fn garbage_collect_free_nodes(sheet: &mut Sheet) {
    let mut referenced: BTreeSet<NodeId> = BTreeSet::new();
    for path in sheet.wire_paths.values() {
        for edge in path.edges.values() {
            for endpoint in [&edge.start, &edge.end] {
                if let Anchor::Free(id) | Anchor::Junction(id) = &endpoint.anchor {
                    referenced.insert(*id);
                }
            }
        }
    }
    for no_connect in sheet.no_connects.values() {
        if let Some(Anchor::Free(id) | Anchor::Junction(id)) = &no_connect.anchor {
            referenced.insert(*id);
        }
    }
    sheet
        .nodes
        .retain(|id, node| node.kind != NodeKind::Free || referenced.contains(id));
}

fn orthogonalize_moved_pin_edges(path: &mut WirePath, symbol: SymbolId) -> Vec<TopologyNode> {
    let mut new_nodes = Vec::new();
    let original_order = path.edge_order.clone();
    for edge_id in original_order {
        let Some(edge) = path.edges.get(&edge_id).cloned() else {
            continue;
        };
        let touches_symbol =
            endpoint_uses_symbol(&edge.start, symbol) || endpoint_uses_symbol(&edge.end, symbol);
        if !touches_symbol || edge.is_orthogonal() {
            continue;
        }

        let bend = Point::new(edge.end.position.x, edge.start.position.y);
        let node_id = NodeId::new(Uuid::new_v5(
            &edge_id.0,
            format!("move-bend:{}:{}", bend.x, bend.y).as_bytes(),
        ));
        let second_id = WireEdgeId::new(Uuid::new_v5(
            &edge_id.0,
            format!("move-edge-second:{}:{}", bend.x, bend.y).as_bytes(),
        ));
        let bend_anchor = Anchor::Free(node_id);
        new_nodes.push(TopologyNode {
            id: node_id,
            kind: NodeKind::Free,
            position: bend,
        });
        let first = WireEdge {
            id: edge_id,
            start: edge.start,
            end: WireEndpoint {
                position: bend,
                anchor: bend_anchor.clone(),
            },
        };
        let second = WireEdge {
            id: second_id,
            start: WireEndpoint {
                position: bend,
                anchor: bend_anchor,
            },
            end: edge.end,
        };
        path.edges.insert(edge_id, first);
        path.edges.insert(second_id, second);
        if let Some(index) = path.edge_order.iter().position(|id| *id == edge_id) {
            path.edge_order.insert(index + 1, second_id);
        }
    }
    new_nodes
}

fn sync_pin_endpoint(
    endpoint: &mut WireEndpoint,
    symbol: SymbolId,
    positions: &BTreeMap<crate::PinKey, Point>,
) {
    if let Anchor::Pin(pin) = &endpoint.anchor {
        if pin.symbol_id == symbol {
            if let Some(position) = positions.get(&pin.pin) {
                endpoint.position = *position;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn split_edge(
    document: &mut CoreDocument,
    sheet_id: &SheetId,
    path_id: WirePathId,
    edge_id: WireEdgeId,
    at: Point,
    junction_id: NodeId,
    first_id: WireEdgeId,
    second_id: WireEdgeId,
) -> Result<(), CommandError> {
    let sheet = document
        .sheets
        .get_mut(sheet_id)
        .ok_or_else(|| CommandError::MissingSheet(sheet_id.clone()))?;
    if first_id == second_id
        || sheet
            .wire_paths
            .values()
            .any(|path| path.edges.contains_key(&first_id) || path.edges.contains_key(&second_id))
    {
        return Err(CommandError::DuplicateEdgeId);
    }
    if sheet.nodes.contains_key(&junction_id) {
        return Err(CommandError::DuplicateNode(junction_id));
    }
    let path = sheet
        .wire_paths
        .get_mut(&path_id)
        .ok_or(CommandError::MissingWirePath(path_id))?;
    let edge = path
        .edges
        .remove(&edge_id)
        .ok_or(CommandError::MissingWireEdge(edge_id))?;
    if at == edge.start.position
        || at == edge.end.position
        || !at.is_on_orthogonal_segment(edge.start.position, edge.end.position)
    {
        return Err(CommandError::InvalidSplitPoint);
    }
    let anchor = Anchor::Junction(junction_id);
    let first = WireEdge {
        id: first_id,
        start: edge.start,
        end: WireEndpoint {
            position: at,
            anchor: anchor.clone(),
        },
    };
    let second = WireEdge {
        id: second_id,
        start: WireEndpoint {
            position: at,
            anchor,
        },
        end: edge.end,
    };
    path.edges.insert(first_id, first);
    path.edges.insert(second_id, second);
    let order_index = path
        .edge_order
        .iter()
        .position(|id| *id == edge_id)
        .ok_or(CommandError::MissingWireEdge(edge_id))?;
    path.edge_order
        .splice(order_index..=order_index, [first_id, second_id]);
    sheet.nodes.insert(
        junction_id,
        TopologyNode {
            id: junction_id,
            kind: NodeKind::Junction,
            position: at,
        },
    );
    Ok(())
}

fn endpoint_uses_symbol(endpoint: &WireEndpoint, symbol: SymbolId) -> bool {
    matches!(&endpoint.anchor, Anchor::Pin(pin) if pin.symbol_id == symbol)
}

fn endpoint_uses_node(endpoint: &WireEndpoint, node: NodeId) -> bool {
    matches!(endpoint.anchor, Anchor::Junction(id) | Anchor::Free(id) if id == node)
}
