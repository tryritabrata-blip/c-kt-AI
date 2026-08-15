use std::collections::{BTreeMap, BTreeSet, VecDeque};

use uuid::Uuid;

use crate::{
    Anchor, BusEntryId, BusPathId, CoreDocument, HierarchicalPortId, LabelId, NetId, NetLabelKind,
    PinKey, Point, PowerPortId, SheetId, SheetPinId, SheetSymbolId, SymbolId, WireEdgeId,
    WirePathId,
};

const DERIVED_NET_NAMESPACE: Uuid = Uuid::from_u128(0x32a8e508_ef35_5cb2_a741_58c956157b1f);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum ConnectionPoint {
    Pin(SymbolId, PinKey),
    Node(crate::NodeId),
    SheetPin(SheetSymbolId, SheetPinId),
    Port(HierarchicalPortId),
    BusEntry(crate::BusEntryId),
}

impl From<&Anchor> for ConnectionPoint {
    fn from(anchor: &Anchor) -> Self {
        match anchor {
            Anchor::Pin(pin) => Self::Pin(pin.symbol_id, pin.pin.clone()),
            Anchor::Junction(id) | Anchor::Free(id) => Self::Node(*id),
            Anchor::SheetPin(sheet_pin) => Self::SheetPin(sheet_pin.sheet_symbol, sheet_pin.pin),
            Anchor::Port(id) => Self::Port(*id),
            Anchor::BusEntry(id) => Self::BusEntry(*id),
        }
    }
}

/// Canonical electrical pin identity; display names and refdes are excluded.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PinIdentity {
    pub symbol: SymbolId,
    pub key: PinKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameSource {
    Local,
    Hierarchical,
    Global,
    Power,
    Persistent,
    /// A net named by a bus ripper tapping a member (P5).
    Bus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedNet {
    pub id: NetId,
    pub name: Option<String>,
    pub name_source: Option<NameSource>,
    pub logical_members: BTreeSet<NetId>,
    pub paths: BTreeSet<(SheetId, WirePathId)>,
    pub edges: BTreeSet<(SheetId, WireEdgeId)>,
    pub pins: BTreeSet<PinIdentity>,
    /// Parent-side sheet-symbol pins carried by this net (P4 hierarchy).
    pub sheet_pins: BTreeSet<(SheetSymbolId, SheetPinId)>,
    /// Child-side hierarchical ports carried by this net (P4 hierarchy).
    pub ports: BTreeSet<HierarchicalPortId>,
    /// Bus rippers whose tapped member this net carries (P5).
    pub bus_entries: BTreeSet<BusEntryId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectivityDiagnostic {
    MultipleLogicalNets {
        chosen: NetId,
        members: BTreeSet<NetId>,
    },
    ConflictingNames {
        net: NetId,
        chosen: String,
        names: BTreeSet<String>,
    },
    AmbiguousLabelAttachment {
        sheet: SheetId,
        label: LabelId,
        position: Point,
    },
    AmbiguousPowerAttachment {
        sheet: SheetId,
        port: PowerPortId,
        position: Point,
    },
    /// A child sheet is instantiated by more than one sheet symbol. Per-instance
    /// net expansion is out of scope for P4: rather than short every instance's
    /// nets together through the shared child, hierarchy binding is SKIPPED for
    /// this child and reported here. Single-instance binding stays exact.
    MultipleSheetInstances {
        child: SheetId,
        instances: BTreeSet<SheetSymbolId>,
    },
    /// A parent sheet pin has no same-named hierarchical port in its child sheet,
    /// so it binds to nothing (the binding-by-name contract is unsatisfied).
    UnboundSheetPin {
        sheet_symbol: SheetSymbolId,
        pin: SheetPinId,
        child: SheetId,
        name: String,
    },
    /// A child hierarchical port has no same-named pin on the sheet symbol that
    /// instantiates it, so it binds to nothing.
    UnboundHierarchicalPort {
        child: SheetId,
        port: HierarchicalPortId,
        sheet_symbol: SheetSymbolId,
        name: String,
    },
    /// A bus ripper taps a `member` that is not in its bus's member set (P5).
    /// The wire still forms a net named `member` (never silently detached), but
    /// the tap is flagged for the user.
    BusEntryMemberNotInBus {
        sheet: SheetId,
        entry: BusEntryId,
        bus: BusPathId,
        member: String,
    },
    /// A sheet pin or hierarchical port carries a *bus* name. Expanding a bus
    /// member-wise across the P4 sheet boundary is a deliberate scope limit:
    /// the P4 anchor model binds a single scalar name per pin/port, so
    /// bus-through-hierarchy is reported here rather than bound wrongly. Bus
    /// members remain sheet-local; this is a safe under-approximation (never a
    /// false cross-sheet short), mirroring `MultipleSheetInstances`.
    BusThroughHierarchyUnsupported { sheet: SheetId, name: String },
}

/// Read-only connectivity derived from one immutable document revision.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConnectivitySnapshot {
    pub nets: BTreeMap<NetId, ResolvedNet>,
    pub edge_nets: BTreeMap<(SheetId, WireEdgeId), NetId>,
    pub pin_nets: BTreeMap<PinIdentity, NetId>,
    pub sheet_pin_nets: BTreeMap<(SheetSymbolId, SheetPinId), NetId>,
    pub port_nets: BTreeMap<HierarchicalPortId, NetId>,
    pub bus_entry_nets: BTreeMap<BusEntryId, NetId>,
    pub diagnostics: Vec<ConnectivityDiagnostic>,
}

impl ConnectivitySnapshot {
    pub fn build(document: &CoreDocument) -> Self {
        Builder::new(document).build()
    }
}

#[derive(Debug, Clone)]
struct PhysicalComponent {
    paths: BTreeSet<(SheetId, WirePathId)>,
    edges: BTreeSet<(SheetId, WireEdgeId)>,
    pins: BTreeSet<PinIdentity>,
    sheet_pins: BTreeSet<(SheetSymbolId, SheetPinId)>,
    ports: BTreeSet<HierarchicalPortId>,
    bus_entries: BTreeSet<BusEntryId>,
    points: BTreeSet<Point>,
    logical_nets: BTreeSet<NetId>,
    names: Vec<NameCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct NameCandidate {
    priority: u8,
    source: NameSource,
    name: String,
    scope_key: String,
}

struct Builder<'a> {
    document: &'a CoreDocument,
    components: Vec<PhysicalComponent>,
    endpoint_components: BTreeMap<(SheetId, Point), BTreeSet<usize>>,
    /// Component index that a wire anchors a given sheet pin / port into.
    sheet_pin_components: BTreeMap<(SheetSymbolId, SheetPinId), usize>,
    port_components: BTreeMap<HierarchicalPortId, usize>,
    /// Component index that a wire anchors a given bus ripper into (P5).
    bus_entry_components: BTreeMap<BusEntryId, usize>,
    /// Component pairs to unify because a sheet pin binds to a child port.
    hierarchy_unions: Vec<(usize, usize)>,
    diagnostics: Vec<ConnectivityDiagnostic>,
}

impl<'a> Builder<'a> {
    fn new(document: &'a CoreDocument) -> Self {
        Self {
            document,
            components: Vec::new(),
            endpoint_components: BTreeMap::new(),
            sheet_pin_components: BTreeMap::new(),
            port_components: BTreeMap::new(),
            bus_entry_components: BTreeMap::new(),
            hierarchy_unions: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn build(mut self) -> ConnectivitySnapshot {
        self.collect_physical_components();
        self.attach_names();
        self.bind_hierarchy();
        self.attach_bus_members();
        self.resolve_named_components()
    }

    fn collect_physical_components(&mut self) {
        for (sheet_id, sheet) in &self.document.sheets {
            let mut adjacency = BTreeMap::<ConnectionPoint, BTreeSet<ConnectionPoint>>::new();
            let mut point_positions = BTreeMap::<ConnectionPoint, Point>::new();
            let mut edge_records = Vec::new();
            for (path_id, path) in &sheet.wire_paths {
                for (edge_id, edge) in &path.edges {
                    let start = ConnectionPoint::from(&edge.start.anchor);
                    let end = ConnectionPoint::from(&edge.end.anchor);
                    adjacency
                        .entry(start.clone())
                        .or_default()
                        .insert(end.clone());
                    adjacency
                        .entry(end.clone())
                        .or_default()
                        .insert(start.clone());
                    point_positions.insert(start.clone(), edge.start.position);
                    point_positions.insert(end.clone(), edge.end.position);
                    edge_records.push((*path_id, *edge_id, start, end, path.logical_net));
                }
            }

            let mut visited = BTreeSet::new();
            for start in adjacency.keys() {
                if visited.contains(start) {
                    continue;
                }
                let mut queue = VecDeque::from([start.clone()]);
                let mut points = BTreeSet::new();
                while let Some(point) = queue.pop_front() {
                    if !visited.insert(point.clone()) {
                        continue;
                    }
                    points.insert(point.clone());
                    if let Some(neighbors) = adjacency.get(&point) {
                        queue.extend(neighbors.iter().cloned());
                    }
                }

                let component_index = self.components.len();
                let mut component = PhysicalComponent {
                    paths: BTreeSet::new(),
                    edges: BTreeSet::new(),
                    pins: BTreeSet::new(),
                    sheet_pins: BTreeSet::new(),
                    ports: BTreeSet::new(),
                    bus_entries: BTreeSet::new(),
                    points: BTreeSet::new(),
                    logical_nets: BTreeSet::new(),
                    names: Vec::new(),
                };
                for point in &points {
                    match point {
                        ConnectionPoint::Pin(symbol, key) => {
                            component.pins.insert(PinIdentity {
                                symbol: *symbol,
                                key: key.clone(),
                            });
                        }
                        ConnectionPoint::SheetPin(sheet_symbol, pin) => {
                            component.sheet_pins.insert((*sheet_symbol, *pin));
                            self.sheet_pin_components
                                .insert((*sheet_symbol, *pin), component_index);
                        }
                        ConnectionPoint::Port(port) => {
                            component.ports.insert(*port);
                            self.port_components.insert(*port, component_index);
                        }
                        ConnectionPoint::BusEntry(entry) => {
                            component.bus_entries.insert(*entry);
                            self.bus_entry_components.insert(*entry, component_index);
                        }
                        ConnectionPoint::Node(_) => {}
                    }
                    if let Some(position) = point_positions.get(point) {
                        component.points.insert(*position);
                    }
                }
                for (path_id, edge_id, edge_start, edge_end, logical_net) in &edge_records {
                    if points.contains(edge_start) || points.contains(edge_end) {
                        component.paths.insert((sheet_id.clone(), *path_id));
                        component.edges.insert((sheet_id.clone(), *edge_id));
                        if let Some(net) = logical_net {
                            component.logical_nets.insert(*net);
                        }
                    }
                }
                for position in &component.points {
                    self.endpoint_components
                        .entry((sheet_id.clone(), *position))
                        .or_default()
                        .insert(component_index);
                }
                self.components.push(component);
            }
        }
    }

    fn attach_names(&mut self) {
        for (sheet_id, sheet) in &self.document.sheets {
            for label in sheet.labels.values() {
                let Some(component) =
                    self.single_component_at(sheet_id, label.position, Some(label.id), None)
                else {
                    continue;
                };
                let (priority, source, scope) = match label.kind {
                    NetLabelKind::Local => (
                        1,
                        NameSource::Local,
                        format!("local:{}:{}", sheet_id, label.name),
                    ),
                    NetLabelKind::Hierarchical => (
                        2,
                        NameSource::Hierarchical,
                        format!("hier:{}:{}", hierarchy_scope(&sheet.path), label.name),
                    ),
                    NetLabelKind::Global | NetLabelKind::NetClassDirective => {
                        (3, NameSource::Global, format!("global:{}", label.name))
                    }
                };
                self.components[component].names.push(NameCandidate {
                    priority,
                    source,
                    name: label.name.clone(),
                    scope_key: scope,
                });
            }
            for port in sheet.power_ports.values() {
                let Some(component) =
                    self.single_component_at(sheet_id, port.position, None, Some(port.id))
                else {
                    continue;
                };
                self.components[component].names.push(NameCandidate {
                    priority: 4,
                    source: NameSource::Power,
                    name: port.name.clone(),
                    scope_key: format!("power:{}", port.name),
                });
            }
        }
        for component in &mut self.components {
            for net_id in &component.logical_nets {
                if let Some(name) = self
                    .document
                    .logical_nets
                    .get(net_id)
                    .and_then(|net| net.name.clone())
                {
                    component.names.push(NameCandidate {
                        priority: 5,
                        source: NameSource::Persistent,
                        name,
                        scope_key: format!("net:{net_id}"),
                    });
                }
            }
        }
    }

    /// Hierarchy-aware unification (P4). A net touching a hierarchical port in a
    /// child sheet unifies with the net touching the same-named sheet pin on the
    /// sheet symbol that instantiates that child. Binding is BY NAME within the
    /// parent/child pair (KiCad semantics). The port also names its (child) net,
    /// so after unification the whole net carries the port name.
    ///
    /// Multi-instance scope limit: if a child is instantiated more than once,
    /// per-instance net expansion would be required to avoid shorting the
    /// instances together through the single shared child. That is out of scope
    /// for P4, so binding is skipped for such children and a
    /// [`ConnectivityDiagnostic::MultipleSheetInstances`] is emitted. This is a
    /// safe under-approximation (never a false short), not silent wrongness.
    fn bind_hierarchy(&mut self) {
        // Every port that carries copper names its child net.
        for (sheet_id, sheet) in &self.document.sheets {
            for (port_id, port) in &sheet.hierarchical_ports {
                if let Some(&component) = self.port_components.get(port_id) {
                    self.components[component].names.push(NameCandidate {
                        priority: 2,
                        source: NameSource::Hierarchical,
                        name: port.name.clone(),
                        scope_key: format!("port:{sheet_id}:{port_id}"),
                    });
                }
            }
        }

        // Group sheet-symbol instances by the child sheet they reference.
        let mut instances_by_child: BTreeMap<SheetId, Vec<SheetSymbolId>> = BTreeMap::new();
        for sheet in self.document.sheets.values() {
            for (id, instance) in &sheet.sheet_symbols {
                instances_by_child
                    .entry(instance.child.clone())
                    .or_default()
                    .push(*id);
            }
        }

        for (child, instances) in &instances_by_child {
            let Some(child_sheet) = self.document.sheets.get(child) else {
                // A dangling child reference is a validation error, not ours.
                continue;
            };
            if instances.len() > 1 {
                self.diagnostics
                    .push(ConnectivityDiagnostic::MultipleSheetInstances {
                        child: child.clone(),
                        instances: instances.iter().copied().collect(),
                    });
                continue;
            }
            let instance_id = instances[0];
            let Some(instance) = self.document.sheet_symbol(instance_id) else {
                continue;
            };
            // Child ports indexed by name (validation forbids duplicates).
            let mut port_by_name: BTreeMap<&str, HierarchicalPortId> = BTreeMap::new();
            for (port_id, port) in &child_sheet.hierarchical_ports {
                port_by_name.entry(port.name.as_str()).or_insert(*port_id);
            }
            let mut pin_names: BTreeSet<&str> = BTreeSet::new();
            // Bind each sheet pin to its same-named child port (deterministic order).
            for pin_id in &instance.pin_order {
                let Some(pin) = instance.pins.get(pin_id) else {
                    continue;
                };
                pin_names.insert(pin.name.as_str());
                match port_by_name.get(pin.name.as_str()) {
                    Some(port_id) => {
                        if let (Some(&sheet_pin_component), Some(&port_component)) = (
                            self.sheet_pin_components.get(&(instance_id, *pin_id)),
                            self.port_components.get(port_id),
                        ) {
                            self.hierarchy_unions
                                .push((sheet_pin_component, port_component));
                        }
                    }
                    None => {
                        self.diagnostics
                            .push(ConnectivityDiagnostic::UnboundSheetPin {
                                sheet_symbol: instance_id,
                                pin: *pin_id,
                                child: child.clone(),
                                name: pin.name.clone(),
                            });
                    }
                }
            }
            // Report child ports with no matching parent pin.
            for (port_id, port) in &child_sheet.hierarchical_ports {
                if !pin_names.contains(port.name.as_str()) {
                    self.diagnostics
                        .push(ConnectivityDiagnostic::UnboundHierarchicalPort {
                            child: child.clone(),
                            port: *port_id,
                            sheet_symbol: instance_id,
                            name: port.name.clone(),
                        });
                }
            }
        }
    }

    /// Member-wise bus semantics (P5). A wire anchored to a [`BusEntry`] joins
    /// the net of the entry's tapped member. The member's canonical net name
    /// (sheet-scoped, like a local label) is what unifies:
    ///
    /// * two rippers tapping the same member of the same-named bus (`DATA[3]`
    ///   here == `DATA[3]` there) resolve to one net, because both name their
    ///   components identically;
    /// * a hand-placed **local label** with the member's canonical name (`DATA3`,
    ///   `USB.DP`) joins that same member net — members share the `local:` scope
    ///   namespace precisely so a labelled wire and a ripped-out member are one
    ///   net, matching KiCad, instead of two identically-named nets;
    /// * a ripper whose `member` is not in its bus's member set is flagged with
    ///   `BusEntryMemberNotInBus` but still names its net (never silently
    ///   detached).
    ///
    /// A bus never conducts as a blob: only a member tapped by a ripper with an
    /// attached wire names anything, so "no member, no connection" holds.
    ///
    /// Cross-sheet bus-through-hierarchy is a diagnosed limit
    /// ([`ConnectivityDiagnostic::BusThroughHierarchyUnsupported`]): member nets
    /// stay sheet-local.
    fn attach_bus_members(&mut self) {
        for (sheet_id, sheet) in &self.document.sheets {
            for entry in sheet.bus_entries.values() {
                if let Some(bus) = sheet.bus_paths.get(&entry.bus) {
                    if !bus.name.contains_member(&entry.member) {
                        self.diagnostics
                            .push(ConnectivityDiagnostic::BusEntryMemberNotInBus {
                                sheet: sheet_id.clone(),
                                entry: entry.id,
                                bus: entry.bus,
                                member: entry.member.clone(),
                            });
                    }
                }
                let Some(&component) = self.bus_entry_components.get(&entry.id) else {
                    // No wire anchors this ripper: it conducts nothing.
                    continue;
                };
                self.components[component].names.push(NameCandidate {
                    priority: 2,
                    source: NameSource::Bus,
                    name: entry.member.clone(),
                    // A member net is sheet-scoped by its canonical name, exactly
                    // like a local label — so it MUST share the `local:` scope
                    // namespace. This unifies a ripped-out member (`DATA3`,
                    // `USB.DP`) with a same-named hand-placed local label on the
                    // same sheet (KiCad semantics), instead of silently forming a
                    // second, identically-named net. Different-base group members
                    // (`USB.DP` vs `PCIE.DP`) keep distinct canonical names, so
                    // they stay isolated.
                    scope_key: format!("local:{sheet_id}:{}", entry.member),
                });
            }

            // Guard: a bus name on a P4 boundary crossing is out of scope.
            let mut flagged: BTreeSet<String> = BTreeSet::new();
            for instance in sheet.sheet_symbols.values() {
                for pin in instance.pins.values() {
                    if crate::BusName::parse(&pin.name).is_ok() && flagged.insert(pin.name.clone())
                    {
                        self.diagnostics.push(
                            ConnectivityDiagnostic::BusThroughHierarchyUnsupported {
                                sheet: sheet_id.clone(),
                                name: pin.name.clone(),
                            },
                        );
                    }
                }
            }
            for port in sheet.hierarchical_ports.values() {
                if crate::BusName::parse(&port.name).is_ok() && flagged.insert(port.name.clone()) {
                    self.diagnostics
                        .push(ConnectivityDiagnostic::BusThroughHierarchyUnsupported {
                            sheet: sheet_id.clone(),
                            name: port.name.clone(),
                        });
                }
            }
        }
    }

    fn single_component_at(
        &mut self,
        sheet: &SheetId,
        position: Point,
        label: Option<LabelId>,
        port: Option<PowerPortId>,
    ) -> Option<usize> {
        let components = self
            .endpoint_components
            .get(&(sheet.clone(), position))
            .cloned()
            .unwrap_or_default();
        if components.len() == 1 {
            return components.first().copied();
        }
        if components.len() > 1 {
            if let Some(label) = label {
                self.diagnostics
                    .push(ConnectivityDiagnostic::AmbiguousLabelAttachment {
                        sheet: sheet.clone(),
                        label,
                        position,
                    });
            }
            if let Some(port) = port {
                self.diagnostics
                    .push(ConnectivityDiagnostic::AmbiguousPowerAttachment {
                        sheet: sheet.clone(),
                        port,
                        position,
                    });
            }
        }
        None
    }

    fn resolve_named_components(mut self) -> ConnectivitySnapshot {
        let mut sets = DisjointSets::new(self.components.len());
        let mut by_scope = BTreeMap::<String, usize>::new();
        for (index, component) in self.components.iter().enumerate() {
            for name in &component.names {
                if let Some(other) = by_scope.insert(name.scope_key.clone(), index) {
                    sets.union(index, other);
                }
            }
        }
        // Cross-sheet hierarchy binding: sheet pin ↔ same-named child port.
        for (left, right) in &self.hierarchy_unions {
            sets.union(*left, *right);
        }

        let mut groups = BTreeMap::<usize, Vec<usize>>::new();
        for index in 0..self.components.len() {
            groups.entry(sets.find(index)).or_default().push(index);
        }

        let mut snapshot = ConnectivitySnapshot::default();
        snapshot.diagnostics.append(&mut self.diagnostics);
        for members in groups.values() {
            let logical_members: BTreeSet<_> = members
                .iter()
                .flat_map(|index| self.components[*index].logical_nets.iter().copied())
                .collect();
            let id = logical_members
                .first()
                .copied()
                .unwrap_or_else(|| derived_net_id(members, &self.components));
            if logical_members.len() > 1 {
                snapshot
                    .diagnostics
                    .push(ConnectivityDiagnostic::MultipleLogicalNets {
                        chosen: id,
                        members: logical_members.clone(),
                    });
            }

            let mut candidates: Vec<_> = members
                .iter()
                .flat_map(|index| self.components[*index].names.iter().cloned())
                .collect();
            candidates.sort_by(|left, right| {
                right
                    .priority
                    .cmp(&left.priority)
                    .then_with(|| left.name.cmp(&right.name))
                    .then_with(|| left.scope_key.cmp(&right.scope_key))
            });
            let chosen_name = candidates.first().map(|candidate| candidate.name.clone());
            let chosen_source = candidates.first().map(|candidate| candidate.source);
            let names: BTreeSet<_> = candidates
                .iter()
                .map(|candidate| candidate.name.clone())
                .collect();
            if names.len() > 1 {
                snapshot
                    .diagnostics
                    .push(ConnectivityDiagnostic::ConflictingNames {
                        net: id,
                        chosen: chosen_name.clone().unwrap_or_default(),
                        names,
                    });
            }

            let mut net = ResolvedNet {
                id,
                name: chosen_name,
                name_source: chosen_source,
                logical_members,
                paths: BTreeSet::new(),
                edges: BTreeSet::new(),
                pins: BTreeSet::new(),
                sheet_pins: BTreeSet::new(),
                ports: BTreeSet::new(),
                bus_entries: BTreeSet::new(),
            };
            for index in members {
                let component = &self.components[*index];
                net.paths.extend(component.paths.iter().cloned());
                net.edges.extend(component.edges.iter().cloned());
                net.pins.extend(component.pins.iter().cloned());
                net.sheet_pins.extend(component.sheet_pins.iter().cloned());
                net.ports.extend(component.ports.iter().cloned());
                net.bus_entries
                    .extend(component.bus_entries.iter().cloned());
            }
            for edge in &net.edges {
                snapshot.edge_nets.insert(edge.clone(), id);
            }
            for pin in &net.pins {
                snapshot.pin_nets.insert(pin.clone(), id);
            }
            for sheet_pin in &net.sheet_pins {
                snapshot.sheet_pin_nets.insert(*sheet_pin, id);
            }
            for port in &net.ports {
                snapshot.port_nets.insert(*port, id);
            }
            for entry in &net.bus_entries {
                snapshot.bus_entry_nets.insert(*entry, id);
            }
            snapshot.nets.insert(id, net);
        }
        snapshot
    }
}

fn hierarchy_scope(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(parent, _)| parent)
}

fn derived_net_id(members: &[usize], components: &[PhysicalComponent]) -> NetId {
    let mut stable_parts = Vec::new();
    for index in members {
        let component = &components[*index];
        stable_parts.extend(
            component
                .paths
                .iter()
                .map(|(sheet, path)| format!("p:{sheet}:{path}")),
        );
        stable_parts.extend(
            component
                .pins
                .iter()
                .map(|pin| format!("n:{}:{}", pin.symbol, pin.key)),
        );
    }
    stable_parts.sort();
    NetId::new(Uuid::new_v5(
        &DERIVED_NET_NAMESPACE,
        stable_parts.join("|").as_bytes(),
    ))
}

#[derive(Debug)]
struct DisjointSets {
    parent: Vec<usize>,
}

impl DisjointSets {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    fn find(&mut self, index: usize) -> usize {
        let mut root = index;
        while self.parent[root] != root {
            root = self.parent[root];
        }
        let mut cursor = index;
        while self.parent[cursor] != cursor {
            let next = self.parent[cursor];
            self.parent[cursor] = root;
            cursor = next;
        }
        root
    }

    fn union(&mut self, left: usize, right: usize) {
        let left = self.find(left);
        let right = self.find(right);
        if left == right {
            return;
        }
        let (root, child) = if left < right {
            (left, right)
        } else {
            (right, left)
        };
        self.parent[child] = root;
    }
}
