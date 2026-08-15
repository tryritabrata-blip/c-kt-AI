//! Acyclic compatibility boundary between persisted v2 documents and the
//! pure canonical schematic core.

use std::collections::BTreeMap;

use tokito_schematic_core as core;
use uuid::Uuid;

use super::{
    DocumentBusEdge, DocumentBusEntry, DocumentBusPath, DocumentBusSegment, DocumentErcMarker,
    DocumentHierAnchor, DocumentHierarchicalPort, DocumentJunction, DocumentNetLabel,
    DocumentNoConnect, DocumentPin, DocumentPinAnchor, DocumentPoint, DocumentPowerSymbol,
    DocumentRect, DocumentSheetPin, DocumentSheetSymbol, DocumentSymbol, DocumentTextItem,
    DocumentWireSegment, ElectricalPinType, MirrorMode, NetLabelKind, PageSize, PinOrientation,
    PortDirection, SchematicDocument, SchematicSheet, SheetPinSide,
    SCHEMATIC_DOCUMENT_SCHEMA_VERSION,
};

const COMPAT_NAMESPACE: Uuid = Uuid::from_u128(0x58dc_2b26_98bf_46d7_88a8_31bf_5c0f_02d4);

pub const MAX_SCHEMATIC_DOCUMENT_JSON_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V2DocumentLimits {
    pub max_sheets: usize,
    pub max_symbols: usize,
    pub max_pins: usize,
    pub max_wire_segments: usize,
    pub max_other_items: usize,
    pub max_embedded_symbol_bytes: usize,
}

impl V2DocumentLimits {
    pub const PRODUCTION: Self = Self {
        max_sheets: 128,
        max_symbols: 100_000,
        max_pins: 1_000_000,
        max_wire_segments: 1_000_000,
        max_other_items: 500_000,
        max_embedded_symbol_bytes: 64 * 1024 * 1024,
    };
}

impl Default for V2DocumentLimits {
    fn default() -> Self {
        Self::PRODUCTION
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompatibilitySeverity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatibilityDiagnostic {
    pub severity: CompatibilitySeverity,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CoreImport {
    pub document: core::CoreDocument,
    pub diagnostics: Vec<CompatibilityDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct V2Export {
    pub document: SchematicDocument,
    pub diagnostics: Vec<CompatibilityDiagnostic>,
}

#[derive(Debug, thiserror::Error)]
pub enum CompatibilityError {
    #[error("unsupported schematic document schema version {0}")]
    UnsupportedSchema(u32),
    #[error("duplicate sheet id '{0}'")]
    DuplicateSheet(String),
    #[error("{kind} {id} references missing sheet '{sheet_id}'")]
    MissingSheet {
        kind: &'static str,
        id: Uuid,
        sheet_id: String,
    },
    #[error("duplicate {kind} id {id} on sheet '{sheet_id}'")]
    DuplicateItem {
        kind: &'static str,
        id: Uuid,
        sheet_id: String,
    },
    #[error("{field} is not a finite coordinate")]
    NonFiniteCoordinate { field: String },
    #[error("{field} coordinate {value} is outside the supported integer range")]
    CoordinateOutOfRange { field: String, value: f64 },
    #[error("sheet '{sheet_id}' has invalid grid spacing {spacing}")]
    InvalidGrid { sheet_id: String, spacing: i64 },
    #[error("core document failed validation: {0:?}")]
    InvalidCore(Vec<core::ValidationError>),
    #[error("{kind} count {actual} exceeds limit {limit}")]
    ResourceLimit {
        kind: &'static str,
        actual: usize,
        limit: usize,
    },
    #[error("embedded symbol data exceeds limit {limit} bytes")]
    EmbeddedSymbolLimit { limit: usize },
    #[error("bus path {id} has malformed name '{name}': {source}")]
    InvalidBusName {
        id: Uuid,
        name: String,
        source: core::BusNameError,
    },
    #[error(transparent)]
    CoreResourceLimit(#[from] core::ResourceLimitError),
}

pub fn core_from_v2(source: &SchematicDocument) -> Result<CoreImport, CompatibilityError> {
    core_from_v2_with_limits(source, V2DocumentLimits::PRODUCTION)
}

pub fn core_from_v2_with_limits(
    source: &SchematicDocument,
    limits: V2DocumentLimits,
) -> Result<CoreImport, CompatibilityError> {
    if source.schema_version > SCHEMATIC_DOCUMENT_SCHEMA_VERSION {
        return Err(CompatibilityError::UnsupportedSchema(source.schema_version));
    }
    check_v2_limits(source, limits)?;

    let mut diagnostics = Vec::new();
    let mut document = core::CoreDocument::empty();
    document.embedded_symbols = source.lib_symbols.clone();

    for sheet in &source.sheets {
        let id = core::SheetId::new(sheet.id.clone());
        let grid_spacing = quantize(
            &format!("sheet '{}' grid", sheet.id),
            sheet.grid,
            &mut diagnostics,
        )?;
        let grid = core::Grid::new(grid_spacing).map_err(|_| CompatibilityError::InvalidGrid {
            sheet_id: sheet.id.clone(),
            spacing: grid_spacing,
        })?;
        let core_sheet = core::Sheet {
            id: id.clone(),
            name: sheet.name.clone(),
            path: sheet.path.clone(),
            page_size: core::Size::new(sheet.page_size.width, sheet.page_size.height),
            grid,
            title_block: sheet.title_block.clone(),
            symbols: BTreeMap::new(),
            nodes: BTreeMap::new(),
            wire_paths: BTreeMap::new(),
            labels: BTreeMap::new(),
            power_ports: BTreeMap::new(),
            no_connects: BTreeMap::new(),
            text_items: BTreeMap::new(),
            buses: BTreeMap::new(),
            bus_paths: BTreeMap::new(),
            bus_entries: BTreeMap::new(),
            markers: BTreeMap::new(),
            sheet_symbols: BTreeMap::new(),
            hierarchical_ports: BTreeMap::new(),
        };
        if document.sheets.insert(id.clone(), core_sheet).is_some() {
            return Err(CompatibilityError::DuplicateSheet(sheet.id.clone()));
        }
        document.sheet_order.push(id);
    }

    for symbol in &source.symbols {
        let sheet = sheet_mut(&mut document, "symbol", symbol.id, &symbol.sheet_id)?;
        let position = point(
            &format!("symbol {} position", symbol.id),
            symbol.position,
            &mut diagnostics,
        )?;
        let rotation = rotation(
            &format!("symbol {} rotation", symbol.id),
            symbol.rotation,
            &mut diagnostics,
        )?;
        let mut pins = BTreeMap::new();
        let mut pin_order = Vec::with_capacity(symbol.pins.len());
        let mut base_counts = BTreeMap::<String, usize>::new();
        for (index, pin) in symbol.pins.iter().enumerate() {
            let base = persisted_pin_key(pin);
            let count = base_counts.entry(base.clone()).or_default();
            *count += 1;
            let key = if *count == 1 {
                core::PinKey::new(base)
            } else {
                let disambiguated = core::PinKey::new(format!("{}#{}", base, *count));
                diagnostics.push(warning(
                    "V2_DUPLICATE_PIN_KEY",
                    format!(
                        "symbol {} pin {} reused key '{}'; canonical key '{}' was assigned",
                        symbol.id,
                        index,
                        persisted_pin_key(pin),
                        disambiguated
                    ),
                ));
                disambiguated
            };
            let core_pin = core::Pin {
                key: key.clone(),
                number: pin.number.clone(),
                name: pin.name.clone(),
                electrical_type: electrical_pin_type(pin.electrical_type),
                offset: point(
                    &format!("symbol {} pin '{}' offset", symbol.id, key),
                    pin.offset,
                    &mut diagnostics,
                )?,
                orientation: orientation(pin.orientation),
                visible: pin.visible,
            };
            pins.insert(key.clone(), core_pin);
            pin_order.push(key);
        }
        let id = core::SymbolId::new(symbol.id);
        let body = symbol_body_rect(&pins);
        insert_unique(
            &mut sheet.symbols,
            id,
            core::SymbolInstance {
                id,
                part_id: symbol.part_id,
                library_id: symbol.symbol_id.clone(),
                reference: symbol.ref_des.clone(),
                value: symbol.value.clone(),
                position,
                rotation,
                mirror: mirror(symbol.mirror),
                fields: symbol.fields.clone(),
                footprint_ref: symbol.footprint_ref.clone(),
                pins,
                pin_order,
                body,
            },
            "symbol",
            symbol.id,
            &symbol.sheet_id,
        )?;
    }

    for junction in &source.junctions {
        let sheet = sheet_mut(&mut document, "junction", junction.id, &junction.sheet_id)?;
        let id = core::NodeId::new(junction.id);
        let node = core::TopologyNode {
            id,
            kind: core::NodeKind::Junction,
            position: point(
                &format!("junction {} position", junction.id),
                junction.position,
                &mut diagnostics,
            )?,
        };
        insert_unique(
            &mut sheet.nodes,
            id,
            node,
            "junction",
            junction.id,
            &junction.sheet_id,
        )?;
    }

    // P4 hierarchy: sheet symbols and hierarchical ports must land before wires
    // so that hierarchy wire anchors can resolve against them.
    for sheet_symbol in &source.sheet_symbols {
        let sheet = sheet_mut(
            &mut document,
            "sheet symbol",
            sheet_symbol.id,
            &sheet_symbol.sheet_id,
        )?;
        let id = core::SheetSymbolId::new(sheet_symbol.id);
        let mut pins = BTreeMap::new();
        let mut pin_order = Vec::new();
        for pin in &sheet_symbol.pins {
            let pin_id = core::SheetPinId::new(pin.id);
            pins.insert(
                pin_id,
                core::SheetPin {
                    id: pin_id,
                    name: pin.name.clone(),
                    direction: port_direction(pin.direction),
                    side: sheet_pin_side(pin.side),
                    offset: point(
                        &format!("sheet pin {} offset", pin.id),
                        pin.offset,
                        &mut diagnostics,
                    )?,
                },
            );
            pin_order.push(pin_id);
        }
        let item = core::SheetSymbol {
            id,
            child: core::SheetId::new(sheet_symbol.child_sheet_id.clone()),
            position: point(
                &format!("sheet symbol {} position", sheet_symbol.id),
                sheet_symbol.position,
                &mut diagnostics,
            )?,
            body: rect(
                &format!("sheet symbol {} body", sheet_symbol.id),
                sheet_symbol.body,
                &mut diagnostics,
            )?,
            pins,
            pin_order,
        };
        insert_unique(
            &mut sheet.sheet_symbols,
            id,
            item,
            "sheet symbol",
            sheet_symbol.id,
            &sheet_symbol.sheet_id,
        )?;
    }

    for port in &source.hierarchical_ports {
        let sheet = sheet_mut(&mut document, "hierarchical port", port.id, &port.sheet_id)?;
        let id = core::HierarchicalPortId::new(port.id);
        let item = core::HierarchicalPort {
            id,
            name: port.name.clone(),
            direction: port_direction(port.direction),
            position: point(
                &format!("hierarchical port {} position", port.id),
                port.position,
                &mut diagnostics,
            )?,
            orientation: orientation(port.orientation),
        };
        insert_unique(
            &mut sheet.hierarchical_ports,
            id,
            item,
            "hierarchical port",
            port.id,
            &port.sheet_id,
        )?;
    }

    // P5 buses: bus paths and rippers must land before wires so a wire's
    // BusEntry hierarchy anchor can resolve against them.
    for bus_path in &source.bus_paths {
        let sheet = sheet_mut(&mut document, "bus path", bus_path.id, &bus_path.sheet_id)?;
        let id = core::BusPathId::new(bus_path.id);
        let name = core::BusName::parse(&bus_path.name).map_err(|source| {
            CompatibilityError::InvalidBusName {
                id: bus_path.id,
                name: bus_path.name.clone(),
                source,
            }
        })?;
        let mut edges = BTreeMap::new();
        let mut edge_order = Vec::with_capacity(bus_path.edges.len());
        for edge in &bus_path.edges {
            let edge_id = core::BusEdgeId::new(edge.id);
            edges.insert(
                edge_id,
                core::BusEdge {
                    id: edge_id,
                    start: point(
                        &format!("bus path {} edge start", bus_path.id),
                        edge.start,
                        &mut diagnostics,
                    )?,
                    end: point(
                        &format!("bus path {} edge end", bus_path.id),
                        edge.end,
                        &mut diagnostics,
                    )?,
                },
            );
            edge_order.push(edge_id);
        }
        let item = core::BusPath {
            id,
            name,
            edges,
            edge_order,
        };
        insert_unique(
            &mut sheet.bus_paths,
            id,
            item,
            "bus path",
            bus_path.id,
            &bus_path.sheet_id,
        )?;
    }

    for entry in &source.bus_entries {
        let sheet = sheet_mut(&mut document, "bus entry", entry.id, &entry.sheet_id)?;
        let id = core::BusEntryId::new(entry.id);
        let item = core::BusEntry {
            id,
            bus: core::BusPathId::new(entry.bus),
            member: entry.member.clone(),
            bus_point: point(
                &format!("bus entry {} bus point", entry.id),
                entry.bus_point,
                &mut diagnostics,
            )?,
            wire_point: point(
                &format!("bus entry {} wire point", entry.id),
                entry.wire_point,
                &mut diagnostics,
            )?,
        };
        insert_unique(
            &mut sheet.bus_entries,
            id,
            item,
            "bus entry",
            entry.id,
            &entry.sheet_id,
        )?;
    }

    for segment in &source.wire_segments {
        import_wire(segment, &mut document, &mut diagnostics)?;
    }

    for label in &source.net_labels {
        let sheet = sheet_mut(&mut document, "net label", label.id, &label.sheet_id)?;
        let id = core::LabelId::new(label.id);
        let item = core::NetLabel {
            id,
            name: label.name.clone(),
            kind: net_label_kind(label.kind),
            position: point(
                &format!("net label {} position", label.id),
                label.position,
                &mut diagnostics,
            )?,
            orientation: orientation(label.orientation),
        };
        insert_unique(
            &mut sheet.labels,
            id,
            item,
            "net label",
            label.id,
            &label.sheet_id,
        )?;
    }

    for power in &source.power_symbols {
        let sheet = sheet_mut(&mut document, "power port", power.id, &power.sheet_id)?;
        let id = core::PowerPortId::new(power.id);
        let item = core::PowerPort {
            id,
            name: power.name.clone(),
            position: point(
                &format!("power port {} position", power.id),
                power.position,
                &mut diagnostics,
            )?,
        };
        insert_unique(
            &mut sheet.power_ports,
            id,
            item,
            "power port",
            power.id,
            &power.sheet_id,
        )?;
    }

    for no_connect in &source.no_connects {
        let sheet = sheet_mut(
            &mut document,
            "no-connect",
            no_connect.id,
            &no_connect.sheet_id,
        )?;
        let position = point(
            &format!("no-connect {} position", no_connect.id),
            no_connect.position,
            &mut diagnostics,
        )?;
        let id = core::NoConnectId::new(no_connect.id);
        let item = core::NoConnect {
            id,
            position,
            anchor: pin_at_position(sheet, position).map(core::Anchor::Pin),
        };
        insert_unique(
            &mut sheet.no_connects,
            id,
            item,
            "no-connect",
            no_connect.id,
            &no_connect.sheet_id,
        )?;
    }

    for text in &source.text_items {
        let sheet = sheet_mut(&mut document, "text item", text.id, &text.sheet_id)?;
        let id = core::TextId::new(text.id);
        let item = core::TextItem {
            id,
            text: text.text.clone(),
            position: point(
                &format!("text item {} position", text.id),
                text.position,
                &mut diagnostics,
            )?,
            rotation: rotation(
                &format!("text item {} rotation", text.id),
                text.rotation,
                &mut diagnostics,
            )?,
        };
        insert_unique(
            &mut sheet.text_items,
            id,
            item,
            "text item",
            text.id,
            &text.sheet_id,
        )?;
    }

    for bus in &source.buses {
        let sheet = sheet_mut(&mut document, "bus", bus.id, &bus.sheet_id)?;
        let id = core::BusId::new(bus.id);
        let item = core::Bus {
            id,
            start: point(
                &format!("bus {} start", bus.id),
                bus.start,
                &mut diagnostics,
            )?,
            end: point(&format!("bus {} end", bus.id), bus.end, &mut diagnostics)?,
            name: bus.name.clone(),
        };
        insert_unique(&mut sheet.buses, id, item, "bus", bus.id, &bus.sheet_id)?;
    }

    for marker in &source.erc_markers {
        let sheet = sheet_mut(&mut document, "ERC marker", marker.id, &marker.sheet_id)?;
        let id = core::MarkerId::new(marker.id);
        let item = core::CompatibilityMarker {
            id,
            severity: marker.severity.clone(),
            code: marker.code.clone(),
            message: marker.message.clone(),
            position: point(
                &format!("ERC marker {} position", marker.id),
                marker.position,
                &mut diagnostics,
            )?,
            instance_ref: marker.instance_ref.clone(),
            net_name: marker.net_name.clone(),
        };
        insert_unique(
            &mut sheet.markers,
            id,
            item,
            "ERC marker",
            marker.id,
            &marker.sheet_id,
        )?;
    }

    let validation = document.validate();
    if !validation.is_empty() {
        return Err(CompatibilityError::InvalidCore(validation));
    }
    document.check_resource_limits(core::ResourceLimits::PRODUCTION)?;

    Ok(CoreImport {
        document,
        diagnostics,
    })
}

/// Migrate a v2 document in place: import to core, run the legacy hierarchy
/// migration + parent-side materialization, and write the result back. A no-op
/// when there is nothing to migrate or when the document cannot be imported
/// (the original is preserved). Idempotent, so it is safe on every load.
pub fn migrate_legacy_hierarchy_v2(document: &mut SchematicDocument) {
    let Ok(imported) = core_from_v2(document) else {
        return;
    };
    let mut core = imported.document;
    let report = migrate_legacy_hierarchy(&mut core);
    if report.created_ports.is_empty() && report.pending_parent_ports.is_empty() {
        return;
    }
    match v2_from_core(&core) {
        Ok(export) => *document = export.document,
        Err(err) => {
            // The migrated document failed validation (e.g. the legacy labels
            // encode a recursive sheet hierarchy, which core now rejects).
            // Keep the document unmigrated rather than corrupting it — but say
            // so instead of silently no-oping (adversarial-review note).
            tracing::warn!(
                %err,
                "legacy hierarchy migration discarded: migrated document failed validation"
            );
        }
    }
}

/// Migrate a v2 document's legacy fixed-length bus stubs into real routed buses
/// with member semantics (P5). Imports to core, runs
/// [`core::migrate_legacy_bus_stubs`], writes the result back when something was
/// upgraded, and returns the report so the caller can surface migrated
/// single-member-group defaults and skipped stubs to the user. A no-op (empty
/// report) when the document cannot be imported (the original is preserved).
/// Idempotent, so safe on every load.
pub fn migrate_legacy_bus_stubs_v2(document: &mut SchematicDocument) -> core::BusMigrationReport {
    let Ok(imported) = core_from_v2(document) else {
        return core::BusMigrationReport::default();
    };
    let mut core = imported.document;
    let report = core::migrate_legacy_bus_stubs(&mut core);
    // Only migrations mutate the document; a report of pure skips leaves it
    // untouched but still needs surfacing.
    if !report.is_empty() {
        match v2_from_core(&core) {
            Ok(export) => *document = export.document,
            Err(err) => {
                tracing::warn!(
                    %err,
                    "legacy bus-stub migration discarded: migrated document failed validation"
                );
                return core::BusMigrationReport::default();
            }
        }
    }
    report
}

/// Stable namespace so re-running materialization mints identical ids (idempotency).
const MATERIALIZE_NAMESPACE: Uuid = Uuid::from_u128(0x4a1e_9c73_2f68_51db_9e0a_7c4d_3b62_18f5);

/// Materialized sheet-symbol body margin around its pins (own coordinates).
const MATERIALIZE_BODY_MARGIN: i64 = 40;

/// Run the legacy hierarchy migration on `document` and materialize each
/// pending parent-side reference into a real [`core::SheetSymbol`].
///
/// The core primitive [`core::migrate_legacy_hierarchical_labels`] converts the
/// child-side fake labels into [`core::HierarchicalPort`]s but cannot conjure
/// parent-side sheet symbols. This function completes the parent side: pending
/// references are grouped by `(parent_sheet, child_sheet)` into ONE sheet symbol
/// per child (avoiding the `MultipleSheetInstances` diagnostic), one sheet pin
/// per referenced net (named to bind by name to the child port), and the
/// originating parent labels are removed. Deterministic + idempotent: ids are
/// content-derived, so a second run is a no-op.
pub fn migrate_legacy_hierarchy(document: &mut core::CoreDocument) -> core::MigrationReport {
    let report = core::migrate_legacy_hierarchical_labels(document);

    // Group pending parent references by (parent, child). Each net keeps its own
    // label position — that is the parent wire endpoint the sheet pin must land
    // ON (connectivity is anchor-only). BTreeMap keeps ordering deterministic.
    // net_name -> label position; a Vec of labels to remove.
    type PendingGroup = (BTreeMap<String, core::Point>, Vec<core::LabelId>);
    let mut groups: BTreeMap<(String, String), PendingGroup> = BTreeMap::new();
    for pending in &report.pending_parent_ports {
        let key = (
            pending.parent_sheet.0.clone(),
            pending.child_sheet.0.clone(),
        );
        let entry = groups.entry(key).or_default();
        entry
            .0
            .entry(pending.net_name.clone())
            .or_insert(pending.position);
        entry.1.push(pending.label);
    }

    for ((parent_sheet, child_sheet), (nets, labels)) in groups {
        let parent_id = core::SheetId::new(parent_sheet.clone());
        let child_id = core::SheetId::new(child_sheet.clone());

        let sheet_symbol_id = core::SheetSymbolId::new(Uuid::new_v5(
            &MATERIALIZE_NAMESPACE,
            format!("sheet-symbol\0{parent_sheet}\0{child_sheet}").as_bytes(),
        ));

        let Some(sheet) = document.sheets.get_mut(&parent_id) else {
            continue;
        };

        // Idempotency: only materialize + re-anchor on the first pass. On a later
        // load the child labels are already gone, so `nets` would be empty anyway.
        if !sheet.sheet_symbols.contains_key(&sheet_symbol_id) && !nets.is_empty() {
            // Anchor the instance at the min corner of its pin positions so every
            // pin offset is non-negative and each pin's ABSOLUTE point equals the
            // parent wire endpoint (position + offset == label position).
            let base = core::Point::new(
                nets.values().map(|p| p.x).min().unwrap_or(0),
                nets.values().map(|p| p.y).min().unwrap_or(0),
            );
            let mut pins = BTreeMap::new();
            let mut pin_order = Vec::new();
            // (pin id, absolute connection point) for the re-anchor pass.
            let mut pin_points: Vec<(core::SheetPinId, core::Point)> = Vec::new();
            let mut max_off = core::Point::new(0, 0);
            for (net, position) in &nets {
                let pin_id = core::SheetPinId::new(Uuid::new_v5(
                    &MATERIALIZE_NAMESPACE,
                    format!("sheet-pin\0{parent_sheet}\0{child_sheet}\0{net}").as_bytes(),
                ));
                let offset = core::Point::new(position.x - base.x, position.y - base.y);
                max_off = core::Point::new(max_off.x.max(offset.x), max_off.y.max(offset.y));
                pins.insert(
                    pin_id,
                    core::SheetPin {
                        id: pin_id,
                        name: net.clone(),
                        direction: core::PortDirection::Bidirectional,
                        side: core::SheetPinSide::Left,
                        offset,
                    },
                );
                pin_order.push(pin_id);
                pin_points.push((pin_id, *position));
            }
            let body = core::Rect::new(
                core::Point::new(-MATERIALIZE_BODY_MARGIN, -MATERIALIZE_BODY_MARGIN),
                core::Point::new(
                    max_off.x + MATERIALIZE_BODY_MARGIN,
                    max_off.y + MATERIALIZE_BODY_MARGIN,
                ),
            );
            sheet.sheet_symbols.insert(
                sheet_symbol_id,
                core::SheetSymbol {
                    id: sheet_symbol_id,
                    child: child_id,
                    position: base,
                    body,
                    pins,
                    pin_order,
                },
            );

            // Re-anchor loose (Free) parent wire endpoints coincident with each
            // pin to Anchor::SheetPin, then prune any orphaned free nodes — the
            // parent-side twin of the core child-side re-anchoring.
            let mut freed: std::collections::BTreeSet<core::NodeId> =
                std::collections::BTreeSet::new();
            for (pin_id, point) in &pin_points {
                for path in sheet.wire_paths.values_mut() {
                    for edge in path.edges.values_mut() {
                        for endpoint in [&mut edge.start, &mut edge.end] {
                            if endpoint.position == *point {
                                if let core::Anchor::Free(node) = endpoint.anchor {
                                    freed.insert(node);
                                    endpoint.anchor =
                                        core::Anchor::SheetPin(core::SheetPinAnchor {
                                            sheet_symbol: sheet_symbol_id,
                                            pin: *pin_id,
                                        });
                                }
                            }
                        }
                    }
                }
            }
            if !freed.is_empty() {
                let still_referenced: std::collections::BTreeSet<core::NodeId> = sheet
                    .wire_paths
                    .values()
                    .flat_map(|path| path.edges.values())
                    .flat_map(|edge| [&edge.start.anchor, &edge.end.anchor])
                    .filter_map(|anchor| match anchor {
                        core::Anchor::Free(node) | core::Anchor::Junction(node) => Some(*node),
                        _ => None,
                    })
                    .collect();
                for node in freed {
                    if !still_referenced.contains(&node) {
                        sheet.nodes.remove(&node);
                    }
                }
            }
        }

        // Remove the originating parent labels (idempotent — already gone on re-run).
        for label in labels {
            sheet.labels.remove(&label);
        }
    }

    report
}

fn check_v2_limits(
    source: &SchematicDocument,
    limits: V2DocumentLimits,
) -> Result<(), CompatibilityError> {
    check_v2_count("sheet", source.sheets.len(), limits.max_sheets)?;
    check_v2_count("symbol", source.symbols.len(), limits.max_symbols)?;
    check_v2_count(
        "pin",
        source.symbols.iter().fold(0_usize, |total, symbol| {
            total.saturating_add(symbol.pins.len())
        }),
        limits.max_pins,
    )?;
    check_v2_count(
        "wire segment",
        source.wire_segments.len(),
        limits.max_wire_segments,
    )?;
    let other_items = source
        .junctions
        .len()
        .saturating_add(source.net_labels.len())
        .saturating_add(source.power_symbols.len())
        .saturating_add(source.no_connects.len())
        .saturating_add(source.text_items.len())
        .saturating_add(source.buses.len())
        .saturating_add(source.bus_paths.len())
        .saturating_add(source.bus_entries.len())
        .saturating_add(source.erc_markers.len());
    check_v2_count("other item", other_items, limits.max_other_items)?;

    let embedded_bytes = source
        .lib_symbols
        .iter()
        .try_fold(0_usize, |total, (key, value)| {
            total
                .checked_add(key.len())
                .and_then(|value_len| value_len.checked_add(value.len()))
        });
    if embedded_bytes.is_none_or(|bytes| bytes > limits.max_embedded_symbol_bytes) {
        return Err(CompatibilityError::EmbeddedSymbolLimit {
            limit: limits.max_embedded_symbol_bytes,
        });
    }
    Ok(())
}

fn check_v2_count(
    kind: &'static str,
    actual: usize,
    limit: usize,
) -> Result<(), CompatibilityError> {
    if actual > limit {
        return Err(CompatibilityError::ResourceLimit {
            kind,
            actual,
            limit,
        });
    }
    Ok(())
}

/// Derive a symbol body rectangle (symbol-local, pre-transform, integer world
/// units) from the pin extents so the core can build its own routing obstacle
/// set (plan §4.1). This mirrors the native hit-test extent source of truth
/// (`canvas::symbol_hit_half_extents`) minus the hit-testing pad, so pins land
/// exactly on the body boundary and a wire can still exit its own pin. A
/// pinless symbol yields no body (no obstacle).
fn symbol_body_rect(pins: &BTreeMap<core::PinKey, core::Pin>) -> Option<core::Rect> {
    if pins.is_empty() {
        return None;
    }
    let mut half_x: i64 = 16;
    let mut half_y: i64 = 16;
    for pin in pins.values() {
        half_x = half_x.max(pin.offset.x.abs());
        half_y = half_y.max(pin.offset.y.abs());
    }
    Some(core::Rect::new(
        core::Point::new(-half_x, -half_y),
        core::Point::new(half_x, half_y),
    ))
}

pub fn v2_from_core(source: &core::CoreDocument) -> Result<V2Export, CompatibilityError> {
    source.check_resource_limits(core::ResourceLimits::PRODUCTION)?;
    let validation = source.validate();
    if !validation.is_empty() {
        return Err(CompatibilityError::InvalidCore(validation));
    }

    let mut document = SchematicDocument {
        schema_version: SCHEMATIC_DOCUMENT_SCHEMA_VERSION,
        sheets: Vec::new(),
        symbols: Vec::new(),
        wire_segments: Vec::new(),
        junctions: Vec::new(),
        net_labels: Vec::new(),
        power_symbols: Vec::new(),
        no_connects: Vec::new(),
        text_items: Vec::new(),
        buses: Vec::new(),
        bus_paths: Vec::new(),
        bus_entries: Vec::new(),
        erc_markers: Vec::new(),
        sheet_symbols: Vec::new(),
        hierarchical_ports: Vec::new(),
        lib_symbols: source.embedded_symbols.clone(),
    };

    for sheet_id in &source.sheet_order {
        let sheet = &source.sheets[sheet_id];
        document.sheets.push(SchematicSheet {
            id: sheet_id.0.clone(),
            name: sheet.name.clone(),
            path: sheet.path.clone(),
            page_size: PageSize {
                width: sheet.page_size.width,
                height: sheet.page_size.height,
            },
            grid: sheet.grid.spacing() as f64,
            title_block: sheet.title_block.clone(),
        });

        for symbol in sheet.symbols.values() {
            let pins = symbol
                .pin_order
                .iter()
                .filter_map(|key| symbol.pins.get(key))
                .map(|pin| DocumentPin {
                    key: Some(pin.key.0.clone()),
                    number: pin.number.clone(),
                    name: pin.name.clone(),
                    electrical_type: v2_electrical_pin_type(pin.electrical_type),
                    offset: document_point(pin.offset),
                    orientation: v2_orientation(pin.orientation),
                    visible: pin.visible,
                })
                .collect();
            document.symbols.push(DocumentSymbol {
                id: symbol.id.0,
                sheet_id: sheet_id.0.clone(),
                part_id: symbol.part_id,
                symbol_id: symbol.library_id.clone(),
                ref_des: symbol.reference.clone(),
                value: symbol.value.clone(),
                position: document_point(symbol.position),
                rotation: f64::from(symbol.rotation.degrees()),
                mirror: v2_mirror(symbol.mirror),
                fields: symbol.fields.clone(),
                footprint_ref: symbol.footprint_ref.clone(),
                pins,
            });
        }

        for node in sheet.nodes.values() {
            if node.kind == core::NodeKind::Junction {
                document.junctions.push(DocumentJunction {
                    id: node.id.0,
                    sheet_id: sheet_id.0.clone(),
                    position: document_point(node.position),
                });
            }
        }

        for path in sheet.wire_paths.values() {
            let logical_net = path
                .logical_net
                .and_then(|net_id| source.logical_nets.get(&net_id));
            for edge_id in &path.edge_order {
                let edge = &path.edges[edge_id];
                document.wire_segments.push(DocumentWireSegment {
                    id: edge.id.0,
                    sheet_id: sheet_id.0.clone(),
                    start: document_point(edge.start.position),
                    end: document_point(edge.end.position),
                    net_name: logical_net.and_then(|net| net.name.clone()),
                    net_id: logical_net.map(|net| net.id.0),
                    start_pin: v2_pin_anchor(source, &edge.start.anchor),
                    end_pin: v2_pin_anchor(source, &edge.end.anchor),
                    start_hier: v2_hier_anchor(&edge.start.anchor),
                    end_hier: v2_hier_anchor(&edge.end.anchor),
                });
            }
        }

        for sheet_symbol in sheet.sheet_symbols.values() {
            let pins = sheet_symbol
                .pin_order
                .iter()
                .filter_map(|id| sheet_symbol.pins.get(id))
                .map(|pin| DocumentSheetPin {
                    id: pin.id.0,
                    name: pin.name.clone(),
                    direction: v2_port_direction(pin.direction),
                    side: v2_sheet_pin_side(pin.side),
                    offset: document_point(pin.offset),
                })
                .collect();
            document.sheet_symbols.push(DocumentSheetSymbol {
                id: sheet_symbol.id.0,
                sheet_id: sheet_id.0.clone(),
                child_sheet_id: sheet_symbol.child.0.clone(),
                position: document_point(sheet_symbol.position),
                body: doc_rect(sheet_symbol.body),
                pins,
            });
        }

        document
            .hierarchical_ports
            .extend(
                sheet
                    .hierarchical_ports
                    .values()
                    .map(|port| DocumentHierarchicalPort {
                        id: port.id.0,
                        sheet_id: sheet_id.0.clone(),
                        name: port.name.clone(),
                        direction: v2_port_direction(port.direction),
                        position: document_point(port.position),
                        orientation: v2_orientation(port.orientation),
                    }),
            );

        document
            .net_labels
            .extend(sheet.labels.values().map(|label| DocumentNetLabel {
                id: label.id.0,
                sheet_id: sheet_id.0.clone(),
                name: label.name.clone(),
                kind: v2_net_label_kind(label.kind),
                position: document_point(label.position),
                orientation: v2_orientation(label.orientation),
            }));
        document
            .power_symbols
            .extend(sheet.power_ports.values().map(|power| DocumentPowerSymbol {
                id: power.id.0,
                sheet_id: sheet_id.0.clone(),
                name: power.name.clone(),
                position: document_point(power.position),
            }));
        document
            .no_connects
            .extend(sheet.no_connects.values().map(|item| DocumentNoConnect {
                id: item.id.0,
                sheet_id: sheet_id.0.clone(),
                position: document_point(item.position),
            }));
        document
            .text_items
            .extend(sheet.text_items.values().map(|item| DocumentTextItem {
                id: item.id.0,
                sheet_id: sheet_id.0.clone(),
                text: item.text.clone(),
                position: document_point(item.position),
                rotation: f64::from(item.rotation.degrees()),
            }));
        document
            .buses
            .extend(sheet.buses.values().map(|bus| DocumentBusSegment {
                id: bus.id.0,
                sheet_id: sheet_id.0.clone(),
                start: document_point(bus.start),
                end: document_point(bus.end),
                name: bus.name.clone(),
            }));
        document
            .bus_paths
            .extend(sheet.bus_paths.values().map(|bus| {
                DocumentBusPath {
                    id: bus.id.0,
                    sheet_id: sheet_id.0.clone(),
                    name: bus.name.to_string(),
                    edges: bus
                        .edge_order
                        .iter()
                        .filter_map(|edge_id| bus.edges.get(edge_id))
                        .map(|edge| DocumentBusEdge {
                            id: edge.id.0,
                            start: document_point(edge.start),
                            end: document_point(edge.end),
                        })
                        .collect(),
                }
            }));
        document
            .bus_entries
            .extend(sheet.bus_entries.values().map(|entry| DocumentBusEntry {
                id: entry.id.0,
                sheet_id: sheet_id.0.clone(),
                bus: entry.bus.0,
                member: entry.member.clone(),
                bus_point: document_point(entry.bus_point),
                wire_point: document_point(entry.wire_point),
            }));
        document
            .erc_markers
            .extend(sheet.markers.values().map(|marker| DocumentErcMarker {
                id: marker.id.0,
                sheet_id: sheet_id.0.clone(),
                severity: marker.severity.clone(),
                code: marker.code.clone(),
                message: marker.message.clone(),
                position: document_point(marker.position),
                instance_ref: marker.instance_ref.clone(),
                net_name: marker.net_name.clone(),
            }));
    }

    Ok(V2Export {
        document,
        diagnostics: Vec::new(),
    })
}

fn import_wire(
    segment: &DocumentWireSegment,
    document: &mut core::CoreDocument,
    diagnostics: &mut Vec<CompatibilityDiagnostic>,
) -> Result<(), CompatibilityError> {
    let start = point(
        &format!("wire {} start", segment.id),
        segment.start,
        diagnostics,
    )?;
    let end = point(
        &format!("wire {} end", segment.id),
        segment.end,
        diagnostics,
    )?;

    let logical_net = match (segment.net_id, normalized_name(segment.net_name.as_deref())) {
        (None, None) => None,
        (Some(id), name) => {
            let id = core::NetId::new(id);
            merge_logical_net(document, id, name, diagnostics);
            Some(id)
        }
        (None, Some(name)) => {
            let id = core::NetId::new(Uuid::new_v5(
                &COMPAT_NAMESPACE,
                format!("v2-net-name\0{name}").as_bytes(),
            ));
            merge_logical_net(document, id, Some(name), diagnostics);
            Some(id)
        }
    };

    let sheet = sheet_mut(document, "wire segment", segment.id, &segment.sheet_id)?;
    let start_anchor = match segment
        .start_hier
        .as_ref()
        .and_then(|hier| resolve_hier_anchor(sheet, hier, start))
    {
        Some(anchor) => anchor,
        None => endpoint_anchor(
            sheet,
            segment.start_pin.as_ref(),
            start,
            segment.id,
            "start",
            diagnostics,
        ),
    };
    let end_anchor = match segment
        .end_hier
        .as_ref()
        .and_then(|hier| resolve_hier_anchor(sheet, hier, end))
    {
        Some(anchor) => anchor,
        None => endpoint_anchor(
            sheet,
            segment.end_pin.as_ref(),
            end,
            segment.id,
            "end",
            diagnostics,
        ),
    };
    let mut split_points: Vec<(core::Point, core::NodeId)> = sheet
        .nodes
        .values()
        .filter(|node| {
            node.kind == core::NodeKind::Junction
                && node.position != start
                && node.position != end
                && node.position.is_on_orthogonal_segment(start, end)
        })
        .map(|node| (node.position, node.id))
        .collect();
    split_points.sort_by_key(|(point, _)| {
        if start.x == end.x {
            (point.y - start.y).abs()
        } else {
            (point.x - start.x).abs()
        }
    });

    let path_id = core::WirePathId::new(Uuid::new_v5(
        &COMPAT_NAMESPACE,
        format!("v2-wire-path\0{}", segment.id).as_bytes(),
    ));
    let mut edges = BTreeMap::new();
    let mut edge_order = Vec::new();
    let mut previous = core::WireEndpoint {
        position: start,
        anchor: start_anchor,
    };
    let point_count = split_points.len();
    for (index, (position, junction)) in split_points.into_iter().enumerate() {
        let edge_id = if index == 0 {
            core::WireEdgeId::new(segment.id)
        } else {
            compatibility_edge_id(segment.id, index)
        };
        let next = core::WireEndpoint {
            position,
            anchor: core::Anchor::Junction(junction),
        };
        edges.insert(
            edge_id,
            core::WireEdge {
                id: edge_id,
                start: previous,
                end: next.clone(),
            },
        );
        edge_order.push(edge_id);
        previous = next;
    }
    let final_id = if point_count == 0 {
        core::WireEdgeId::new(segment.id)
    } else {
        compatibility_edge_id(segment.id, point_count)
    };
    edges.insert(
        final_id,
        core::WireEdge {
            id: final_id,
            start: previous,
            end: core::WireEndpoint {
                position: end,
                anchor: end_anchor,
            },
        },
    );
    edge_order.push(final_id);
    insert_unique(
        &mut sheet.wire_paths,
        path_id,
        core::WirePath {
            id: path_id,
            logical_net,
            edges,
            edge_order,
        },
        "wire path",
        segment.id,
        &segment.sheet_id,
    )
}

fn compatibility_edge_id(segment: Uuid, ordinal: usize) -> core::WireEdgeId {
    core::WireEdgeId::new(Uuid::new_v5(
        &COMPAT_NAMESPACE,
        format!("v2-wire-edge\0{segment}\0{ordinal}").as_bytes(),
    ))
}

fn merge_logical_net(
    document: &mut core::CoreDocument,
    id: core::NetId,
    name: Option<String>,
    diagnostics: &mut Vec<CompatibilityDiagnostic>,
) {
    match document.logical_nets.get_mut(&id) {
        Some(existing) if existing.name != name && name.is_some() => {
            diagnostics.push(warning(
                "V2_CONFLICTING_NET_NAME",
                format!(
                    "logical net {} has both {:?} and {:?}; retaining {:?}",
                    id, existing.name, name, existing.name
                ),
            ));
            if existing.name.is_none() {
                existing.name = name;
            }
        }
        Some(_) => {}
        None => {
            document
                .logical_nets
                .insert(id, core::LogicalNet { id, name });
        }
    }
}

fn endpoint_anchor(
    sheet: &mut core::Sheet,
    persisted: Option<&DocumentPinAnchor>,
    position: core::Point,
    segment_id: Uuid,
    side: &'static str,
    diagnostics: &mut Vec<CompatibilityDiagnostic>,
) -> core::Anchor {
    if let Some(persisted) = persisted {
        if let Some(anchor) = resolve_pin_anchor(sheet, persisted, diagnostics) {
            let resolved = sheet
                .symbols
                .get(&anchor.symbol_id)
                .and_then(|symbol| symbol.absolute_pin_position(&anchor.pin));
            if resolved == Some(position) {
                return core::Anchor::Pin(anchor);
            }
            diagnostics.push(warning(
                "V2_PIN_ANCHOR_POSITION_MISMATCH",
                format!(
                    "wire {segment_id} {side} pin anchor does not match its endpoint; preserving geometry as a free node"
                ),
            ));
        } else {
            diagnostics.push(warning(
                "V2_UNRESOLVED_PIN_ANCHOR",
                format!(
                    "wire {segment_id} {side} anchor {}:{} could not be resolved; preserving geometry as a free node",
                    persisted.ref_des, persisted.pin_name
                ),
            ));
        }
    }

    if let Some(node) = sheet
        .nodes
        .values()
        .find(|node| node.kind == core::NodeKind::Junction && node.position == position)
    {
        return core::Anchor::Junction(node.id);
    }

    let node_id = core::NodeId::new(Uuid::new_v5(
        &COMPAT_NAMESPACE,
        format!(
            "v2-wire-free\0{}\0{}\0{}",
            sheet.id.as_str(),
            position.x,
            position.y
        )
        .as_bytes(),
    ));
    sheet.nodes.entry(node_id).or_insert(core::TopologyNode {
        id: node_id,
        kind: core::NodeKind::Free,
        position,
    });
    core::Anchor::Free(node_id)
}

fn resolve_pin_anchor(
    sheet: &core::Sheet,
    persisted: &DocumentPinAnchor,
    diagnostics: &mut Vec<CompatibilityDiagnostic>,
) -> Option<core::PinAnchor> {
    if let Some(symbol) = persisted
        .symbol_id
        .map(core::SymbolId::new)
        .and_then(|id| sheet.symbols.get(&id))
    {
        if let Some(pin) = pin_key_for_legacy(symbol, &persisted.pin_name) {
            return Some(core::PinAnchor {
                symbol_id: symbol.id,
                pin,
                legacy: Some(core::LegacyPinRef {
                    reference: persisted.ref_des.clone(),
                    pin_key: persisted.pin_name.clone(),
                }),
            });
        }
    }

    let symbol = sheet
        .symbols
        .values()
        .find(|symbol| symbol.reference == persisted.ref_des)?;
    let pin = pin_key_for_legacy(symbol, &persisted.pin_name)?;
    diagnostics.push(warning(
        "V2_LEGACY_ANCHOR_REFDES_FALLBACK",
        format!(
            "resolved legacy pin anchor {}:{} by refdes",
            persisted.ref_des, persisted.pin_name
        ),
    ));
    Some(core::PinAnchor {
        symbol_id: symbol.id,
        pin,
        legacy: Some(core::LegacyPinRef {
            reference: persisted.ref_des.clone(),
            pin_key: persisted.pin_name.clone(),
        }),
    })
}

fn pin_key_for_legacy(symbol: &core::SymbolInstance, persisted_key: &str) -> Option<core::PinKey> {
    symbol
        .pin_order
        .iter()
        .find(|key| {
            symbol
                .pins
                .get(*key)
                .is_some_and(|pin| pin.number.as_deref() == Some(persisted_key))
        })
        .or_else(|| {
            symbol
                .pin_order
                .iter()
                .find(|key| key.as_str() == persisted_key)
        })
        .or_else(|| {
            symbol.pin_order.iter().find(|key| {
                symbol
                    .pins
                    .get(*key)
                    .is_some_and(|pin| pin.name == persisted_key)
            })
        })
        .cloned()
}

fn pin_at_position(sheet: &core::Sheet, position: core::Point) -> Option<core::PinAnchor> {
    for symbol in sheet.symbols.values() {
        for key in &symbol.pin_order {
            if symbol.absolute_pin_position(key) == Some(position) {
                return Some(core::PinAnchor {
                    symbol_id: symbol.id,
                    pin: key.clone(),
                    legacy: None,
                });
            }
        }
    }
    None
}

fn persisted_pin_key(pin: &DocumentPin) -> String {
    if let Some(key) = pin
        .key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        return key.to_string();
    }
    pin.number
        .as_deref()
        .map(str::trim)
        .filter(|number| !number.is_empty())
        .unwrap_or_else(|| pin.name.trim())
        .to_string()
}

fn sheet_mut<'a>(
    document: &'a mut core::CoreDocument,
    kind: &'static str,
    id: Uuid,
    sheet_id: &str,
) -> Result<&'a mut core::Sheet, CompatibilityError> {
    document
        .sheets
        .get_mut(&core::SheetId::new(sheet_id))
        .ok_or_else(|| CompatibilityError::MissingSheet {
            kind,
            id,
            sheet_id: sheet_id.to_string(),
        })
}

fn insert_unique<K: Ord, V>(
    map: &mut BTreeMap<K, V>,
    key: K,
    value: V,
    kind: &'static str,
    id: Uuid,
    sheet_id: &str,
) -> Result<(), CompatibilityError> {
    if map.insert(key, value).is_some() {
        return Err(CompatibilityError::DuplicateItem {
            kind,
            id,
            sheet_id: sheet_id.to_string(),
        });
    }
    Ok(())
}

fn point(
    field: &str,
    point: DocumentPoint,
    diagnostics: &mut Vec<CompatibilityDiagnostic>,
) -> Result<core::Point, CompatibilityError> {
    Ok(core::Point::new(
        quantize(&format!("{field}.x"), point.x, diagnostics)?,
        quantize(&format!("{field}.y"), point.y, diagnostics)?,
    ))
}

fn quantize(
    field: &str,
    value: f64,
    diagnostics: &mut Vec<CompatibilityDiagnostic>,
) -> Result<i64, CompatibilityError> {
    if !value.is_finite() {
        return Err(CompatibilityError::NonFiniteCoordinate {
            field: field.to_string(),
        });
    }
    let rounded = value.round();
    if rounded < i64::MIN as f64 || rounded > i64::MAX as f64 {
        return Err(CompatibilityError::CoordinateOutOfRange {
            field: field.to_string(),
            value,
        });
    }
    if rounded != value {
        diagnostics.push(warning(
            "V2_COORDINATE_QUANTIZED",
            format!("{field} was quantized from {value} to {rounded}"),
        ));
    }
    Ok(rounded as i64)
}

fn rotation(
    field: &str,
    degrees: f64,
    diagnostics: &mut Vec<CompatibilityDiagnostic>,
) -> Result<core::Rotation, CompatibilityError> {
    if !degrees.is_finite() {
        return Err(CompatibilityError::NonFiniteCoordinate {
            field: field.to_string(),
        });
    }
    let turns = (degrees / 90.0).round() as i64;
    let normalized = core::Rotation::from_quarter_turns(turns);
    let canonical = f64::from(normalized.degrees());
    if (degrees.rem_euclid(360.0) - canonical).abs() > f64::EPSILON {
        diagnostics.push(warning(
            "V2_ROTATION_QUANTIZED",
            format!("{field} was quantized from {degrees} degrees to {canonical} degrees"),
        ));
    }
    Ok(normalized)
}

fn warning(code: &'static str, message: String) -> CompatibilityDiagnostic {
    CompatibilityDiagnostic {
        severity: CompatibilitySeverity::Warning,
        code,
        message,
    }
}

fn normalized_name(name: Option<&str>) -> Option<String> {
    let name = name?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn document_point(point: core::Point) -> DocumentPoint {
    DocumentPoint {
        x: point.x as f64,
        y: point.y as f64,
    }
}

fn v2_pin_anchor(
    document: &core::CoreDocument,
    anchor: &core::Anchor,
) -> Option<DocumentPinAnchor> {
    let core::Anchor::Pin(anchor) = anchor else {
        return None;
    };
    let legacy = anchor.legacy.as_ref();
    Some(DocumentPinAnchor {
        ref_des: legacy
            .map(|legacy| legacy.reference.clone())
            .or_else(|| {
                document
                    .symbol(anchor.symbol_id)
                    .map(|symbol| symbol.reference.clone())
            })
            .unwrap_or_default(),
        pin_name: legacy
            .map(|legacy| legacy.pin_key.clone())
            .unwrap_or_else(|| anchor.pin.0.clone()),
        symbol_id: Some(anchor.symbol_id.0),
    })
}

fn mirror(mode: MirrorMode) -> core::Mirror {
    match mode {
        MirrorMode::None => core::Mirror::None,
        MirrorMode::X => core::Mirror::X,
        MirrorMode::Y => core::Mirror::Y,
    }
}

fn v2_mirror(mode: core::Mirror) -> MirrorMode {
    match mode {
        core::Mirror::None => MirrorMode::None,
        core::Mirror::X => MirrorMode::X,
        core::Mirror::Y => MirrorMode::Y,
    }
}

fn orientation(value: PinOrientation) -> core::Orientation {
    match value {
        PinOrientation::Up => core::Orientation::Up,
        PinOrientation::Down => core::Orientation::Down,
        PinOrientation::Left => core::Orientation::Left,
        PinOrientation::Right => core::Orientation::Right,
    }
}

fn v2_orientation(value: core::Orientation) -> PinOrientation {
    match value {
        core::Orientation::Up => PinOrientation::Up,
        core::Orientation::Down => PinOrientation::Down,
        core::Orientation::Left => PinOrientation::Left,
        core::Orientation::Right => PinOrientation::Right,
    }
}

fn electrical_pin_type(value: ElectricalPinType) -> core::ElectricalPinType {
    match value {
        ElectricalPinType::Input => core::ElectricalPinType::Input,
        ElectricalPinType::Output => core::ElectricalPinType::Output,
        ElectricalPinType::Bidirectional => core::ElectricalPinType::Bidirectional,
        ElectricalPinType::TriState => core::ElectricalPinType::TriState,
        ElectricalPinType::Passive => core::ElectricalPinType::Passive,
        ElectricalPinType::PowerIn => core::ElectricalPinType::PowerIn,
        ElectricalPinType::PowerOut => core::ElectricalPinType::PowerOut,
        ElectricalPinType::OpenCollector => core::ElectricalPinType::OpenCollector,
        ElectricalPinType::OpenEmitter => core::ElectricalPinType::OpenEmitter,
        ElectricalPinType::NoConnect => core::ElectricalPinType::NoConnect,
        ElectricalPinType::Unspecified => core::ElectricalPinType::Unspecified,
    }
}

fn v2_electrical_pin_type(value: core::ElectricalPinType) -> ElectricalPinType {
    match value {
        core::ElectricalPinType::Input => ElectricalPinType::Input,
        core::ElectricalPinType::Output => ElectricalPinType::Output,
        core::ElectricalPinType::Bidirectional => ElectricalPinType::Bidirectional,
        core::ElectricalPinType::TriState => ElectricalPinType::TriState,
        core::ElectricalPinType::Passive => ElectricalPinType::Passive,
        core::ElectricalPinType::PowerIn => ElectricalPinType::PowerIn,
        core::ElectricalPinType::PowerOut => ElectricalPinType::PowerOut,
        core::ElectricalPinType::OpenCollector => ElectricalPinType::OpenCollector,
        core::ElectricalPinType::OpenEmitter => ElectricalPinType::OpenEmitter,
        core::ElectricalPinType::NoConnect => ElectricalPinType::NoConnect,
        core::ElectricalPinType::Unspecified => ElectricalPinType::Unspecified,
    }
}

fn net_label_kind(value: NetLabelKind) -> core::NetLabelKind {
    match value {
        NetLabelKind::Local => core::NetLabelKind::Local,
        NetLabelKind::Global => core::NetLabelKind::Global,
        NetLabelKind::Hierarchical => core::NetLabelKind::Hierarchical,
        NetLabelKind::NetClassDirective => core::NetLabelKind::NetClassDirective,
    }
}

fn v2_net_label_kind(value: core::NetLabelKind) -> NetLabelKind {
    match value {
        core::NetLabelKind::Local => NetLabelKind::Local,
        core::NetLabelKind::Global => NetLabelKind::Global,
        core::NetLabelKind::Hierarchical => NetLabelKind::Hierarchical,
        core::NetLabelKind::NetClassDirective => NetLabelKind::NetClassDirective,
    }
}

fn rect(
    field: &str,
    value: DocumentRect,
    diagnostics: &mut Vec<CompatibilityDiagnostic>,
) -> Result<core::Rect, CompatibilityError> {
    Ok(core::Rect::new(
        point(&format!("{field}.min"), value.min, diagnostics)?,
        point(&format!("{field}.max"), value.max, diagnostics)?,
    ))
}

fn doc_rect(value: core::Rect) -> DocumentRect {
    DocumentRect {
        min: document_point(value.min),
        max: document_point(value.max),
    }
}

fn port_direction(value: PortDirection) -> core::PortDirection {
    match value {
        PortDirection::Input => core::PortDirection::Input,
        PortDirection::Output => core::PortDirection::Output,
        PortDirection::Bidirectional => core::PortDirection::Bidirectional,
        PortDirection::Passive => core::PortDirection::Passive,
    }
}

fn v2_port_direction(value: core::PortDirection) -> PortDirection {
    match value {
        core::PortDirection::Input => PortDirection::Input,
        core::PortDirection::Output => PortDirection::Output,
        core::PortDirection::Bidirectional => PortDirection::Bidirectional,
        core::PortDirection::Passive => PortDirection::Passive,
    }
}

fn sheet_pin_side(value: SheetPinSide) -> core::SheetPinSide {
    match value {
        SheetPinSide::Left => core::SheetPinSide::Left,
        SheetPinSide::Right => core::SheetPinSide::Right,
        SheetPinSide::Top => core::SheetPinSide::Top,
        SheetPinSide::Bottom => core::SheetPinSide::Bottom,
    }
}

fn v2_sheet_pin_side(value: core::SheetPinSide) -> SheetPinSide {
    match value {
        core::SheetPinSide::Left => SheetPinSide::Left,
        core::SheetPinSide::Right => SheetPinSide::Right,
        core::SheetPinSide::Top => SheetPinSide::Top,
        core::SheetPinSide::Bottom => SheetPinSide::Bottom,
    }
}

/// Resolve a persisted P4 hierarchy wire anchor against an imported sheet.
/// Returns `None` (falling back to the pin/free-node path) when the referenced
/// object is missing or its connection point does not match the wire endpoint.
fn resolve_hier_anchor(
    sheet: &core::Sheet,
    persisted: &DocumentHierAnchor,
    position: core::Point,
) -> Option<core::Anchor> {
    match persisted {
        DocumentHierAnchor::SheetPin { sheet_symbol, pin } => {
            let sheet_symbol_id = core::SheetSymbolId::new(*sheet_symbol);
            let pin_id = core::SheetPinId::new(*pin);
            let symbol = sheet.sheet_symbols.get(&sheet_symbol_id)?;
            if symbol.absolute_pin_position(pin_id) != Some(position) {
                return None;
            }
            Some(core::Anchor::SheetPin(core::SheetPinAnchor {
                sheet_symbol: sheet_symbol_id,
                pin: pin_id,
            }))
        }
        DocumentHierAnchor::Port { port } => {
            let port_id = core::HierarchicalPortId::new(*port);
            let port = sheet.hierarchical_ports.get(&port_id)?;
            if port.position != position {
                return None;
            }
            Some(core::Anchor::Port(port_id))
        }
        DocumentHierAnchor::BusEntry { entry } => {
            let entry_id = core::BusEntryId::new(*entry);
            let ripper = sheet.bus_entries.get(&entry_id)?;
            if ripper.wire_point != position {
                return None;
            }
            Some(core::Anchor::BusEntry(entry_id))
        }
    }
}

/// Encode a core anchor as a P4 hierarchy wire anchor, if it is one.
fn v2_hier_anchor(anchor: &core::Anchor) -> Option<DocumentHierAnchor> {
    match anchor {
        core::Anchor::SheetPin(anchor) => Some(DocumentHierAnchor::SheetPin {
            sheet_symbol: anchor.sheet_symbol.0,
            pin: anchor.pin.0,
        }),
        core::Anchor::Port(id) => Some(DocumentHierAnchor::Port { port: id.0 }),
        core::Anchor::BusEntry(id) => Some(DocumentHierAnchor::BusEntry { entry: id.0 }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compatibility_document() -> SchematicDocument {
        let mut document = SchematicDocument::empty();
        document.sheets.push(SchematicSheet {
            id: "power".into(),
            name: "Power".into(),
            path: "/power".into(),
            page_size: PageSize {
                width: 13_228.0,
                height: 9_354.0,
            },
            grid: 40.0,
            title_block: BTreeMap::from([("title".into(), "Power tree".into())]),
        });

        let symbol_id = Uuid::new_v4();
        document.symbols.push(DocumentSymbol {
            id: symbol_id,
            sheet_id: "power".into(),
            part_id: Some(Uuid::new_v4()),
            symbol_id: Some("Device:R".into()),
            ref_des: "R7".into(),
            value: Some("10k".into()),
            position: DocumentPoint { x: 200.0, y: 120.0 },
            rotation: 90.0,
            mirror: MirrorMode::Y,
            fields: BTreeMap::from([("Tolerance".into(), "1%".into())]),
            footprint_ref: Some("R_0603".into()),
            pins: vec![DocumentPin {
                key: Some("1".into()),
                number: Some("1".into()),
                name: "A".into(),
                electrical_type: ElectricalPinType::Passive,
                offset: DocumentPoint { x: 40.0, y: 0.0 },
                orientation: PinOrientation::Right,
                visible: true,
            }],
        });
        let pin_position = DocumentPoint { x: 200.0, y: 80.0 };
        let wire_id = Uuid::new_v4();
        let net_id = Uuid::new_v4();
        document.wire_segments.push(DocumentWireSegment {
            start_hier: None,
            end_hier: None,
            id: wire_id,
            sheet_id: "power".into(),
            start: pin_position,
            end: DocumentPoint { x: 280.0, y: 80.0 },
            net_name: Some("SENSE".into()),
            net_id: Some(net_id),
            start_pin: Some(DocumentPinAnchor {
                ref_des: "R7".into(),
                pin_name: "1".into(),
                symbol_id: Some(symbol_id),
            }),
            end_pin: None,
        });
        document.junctions.push(DocumentJunction {
            id: Uuid::new_v4(),
            sheet_id: "power".into(),
            position: DocumentPoint { x: 280.0, y: 80.0 },
        });
        document.net_labels.push(DocumentNetLabel {
            id: Uuid::new_v4(),
            sheet_id: "power".into(),
            name: "SENSE".into(),
            kind: NetLabelKind::Global,
            position: DocumentPoint { x: 280.0, y: 80.0 },
            orientation: PinOrientation::Right,
        });
        document.power_symbols.push(DocumentPowerSymbol {
            id: Uuid::new_v4(),
            sheet_id: "power".into(),
            name: "VCC".into(),
            position: DocumentPoint { x: 320.0, y: 80.0 },
        });
        document.no_connects.push(DocumentNoConnect {
            id: Uuid::new_v4(),
            sheet_id: "power".into(),
            position: pin_position,
        });
        document.text_items.push(DocumentTextItem {
            id: Uuid::new_v4(),
            sheet_id: "power".into(),
            text: "sense".into(),
            position: DocumentPoint { x: 200.0, y: 40.0 },
            rotation: 270.0,
        });
        document.buses.push(DocumentBusSegment {
            id: Uuid::new_v4(),
            sheet_id: "power".into(),
            start: DocumentPoint { x: 40.0, y: 40.0 },
            end: DocumentPoint { x: 120.0, y: 40.0 },
            name: Some("DATA[0..7]".into()),
        });
        document.erc_markers.push(DocumentErcMarker {
            id: Uuid::new_v4(),
            sheet_id: "power".into(),
            severity: "warning".into(),
            code: "ERC_TEST".into(),
            message: "test marker".into(),
            position: DocumentPoint { x: 240.0, y: 80.0 },
            instance_ref: Some("R7".into()),
            net_name: Some("SENSE".into()),
        });
        document
            .lib_symbols
            .insert("Device:R".into(), "(kicad_symbol_lib ...)".into());
        document
    }

    #[test]
    fn v2_round_trip_preserves_compatibility_fields_and_ids() {
        let source = compatibility_document();
        let imported = core_from_v2(&source).unwrap();
        assert!(imported.diagnostics.is_empty());
        let exported = v2_from_core(&imported.document).unwrap().document;

        assert_eq!(
            serde_json::to_value(&exported).unwrap(),
            serde_json::to_value(&source).unwrap()
        );
    }

    #[test]
    fn legacy_refdes_anchor_is_upgraded_without_losing_legacy_key() {
        let mut source = compatibility_document();
        source.wire_segments[0]
            .start_pin
            .as_mut()
            .unwrap()
            .symbol_id = None;

        let imported = core_from_v2(&source).unwrap();
        assert!(imported
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "V2_LEGACY_ANCHOR_REFDES_FALLBACK"));
        let exported = v2_from_core(&imported.document).unwrap().document;
        let anchor = exported.wire_segments[0].start_pin.as_ref().unwrap();
        assert_eq!(anchor.symbol_id, Some(source.symbols[0].id));
        assert_eq!(anchor.ref_des, "R7");
        assert_eq!(anchor.pin_name, "1");
    }

    #[test]
    fn coincident_legacy_endpoints_share_one_explicit_free_node() {
        let mut source = compatibility_document();
        source.junctions.clear();
        let shared = source.wire_segments[0].end;
        source.wire_segments.push(DocumentWireSegment {
            start_hier: None,
            end_hier: None,
            id: Uuid::new_v4(),
            sheet_id: "power".into(),
            start: shared,
            end: DocumentPoint {
                x: shared.x,
                y: shared.y + 40.0,
            },
            net_name: Some("SENSE".into()),
            net_id: source.wire_segments[0].net_id,
            start_pin: None,
            end_pin: None,
        });

        let imported = core_from_v2(&source).unwrap();
        let sheet = &imported.document.sheets[&core::SheetId::new("power")];
        let anchors: Vec<_> = sheet
            .wire_paths
            .values()
            .flat_map(|path| path.edges.values())
            .flat_map(|edge| [&edge.start.anchor, &edge.end.anchor])
            .filter_map(|anchor| match anchor {
                core::Anchor::Junction(id) | core::Anchor::Free(id) => Some(*id),
                core::Anchor::Pin(_)
                | core::Anchor::SheetPin(_)
                | core::Anchor::Port(_)
                | core::Anchor::BusEntry(_) => None,
            })
            .collect();
        let shared_id = anchors
            .iter()
            .find(|id| anchors.iter().filter(|candidate| *candidate == *id).count() >= 2)
            .expect("coincident endpoints should reference the same explicit node");
        assert_eq!(sheet.nodes[shared_id].kind, core::NodeKind::Free);
    }

    #[test]
    fn fractional_coordinates_are_diagnosed_and_quantized_once() {
        let mut source = compatibility_document();
        source.symbols[0].position.x = 200.4;
        source.wire_segments[0].start.x = 200.4;

        let imported = core_from_v2(&source).unwrap();
        assert!(imported
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "V2_COORDINATE_QUANTIZED"));
        assert_eq!(
            imported.document.sheets[&core::SheetId::new("power")].symbols
                [&core::SymbolId::new(source.symbols[0].id)]
                .position
                .x,
            200
        );
    }

    #[test]
    fn explicit_junction_inside_wire_is_materialized_as_core_topology() {
        let mut source = compatibility_document();
        source.junctions[0].position = DocumentPoint { x: 240.0, y: 80.0 };

        let imported = core_from_v2(&source).unwrap();
        let sheet = &imported.document.sheets[&core::SheetId::new("power")];
        let path = sheet.wire_paths.values().next().unwrap();
        assert_eq!(path.edges.len(), 2);
        let junction = core::NodeId::new(source.junctions[0].id);
        assert!(path.edges.values().any(|edge| {
            matches!(edge.start.anchor, core::Anchor::Junction(id) if id == junction)
                || matches!(edge.end.anchor, core::Anchor::Junction(id) if id == junction)
        }));
    }

    #[test]
    fn bounded_import_rejects_oversized_documents_before_conversion() {
        let source = compatibility_document();
        let error = core_from_v2_with_limits(
            &source,
            V2DocumentLimits {
                max_wire_segments: 0,
                ..V2DocumentLimits::PRODUCTION
            },
        )
        .expect_err("wire limit");
        assert!(matches!(
            error,
            CompatibilityError::ResourceLimit {
                kind: "wire segment",
                actual: 1,
                limit: 0
            }
        ));
    }

    #[test]
    fn malformed_coordinates_and_future_schema_fail_cleanly() {
        let mut non_finite = compatibility_document();
        non_finite.symbols[0].position.x = f64::NAN;
        assert!(matches!(
            core_from_v2(&non_finite),
            Err(CompatibilityError::NonFiniteCoordinate { .. })
        ));

        let mut future = compatibility_document();
        future.schema_version = SCHEMATIC_DOCUMENT_SCHEMA_VERSION + 1;
        assert!(matches!(
            core_from_v2(&future),
            Err(CompatibilityError::UnsupportedSchema(_))
        ));
    }

    #[test]
    fn multisheet_serialization_is_deterministic_across_core_round_trips() {
        let source = compatibility_document();
        let first_core = core_from_v2(&source).unwrap().document;
        let first_v2 = v2_from_core(&first_core).unwrap().document;
        let encoded = serde_json::to_vec(&first_v2).unwrap();
        let decoded: SchematicDocument = serde_json::from_slice(&encoded).unwrap();
        let second_core = core_from_v2(&decoded).unwrap().document;
        let second_v2 = v2_from_core(&second_core).unwrap().document;
        assert_eq!(
            serde_json::to_vec(&second_v2).unwrap(),
            encoded,
            "multi-sheet compatibility serialization must be byte-stable"
        );
    }

    // --- P4 hierarchy (§7 P4) ---

    fn sheet(id: &str, name: &str) -> SchematicSheet {
        SchematicSheet {
            id: id.into(),
            name: name.into(),
            path: format!("/{id}"),
            page_size: PageSize {
                width: 13_228.0,
                height: 9_354.0,
            },
            grid: 40.0,
            title_block: BTreeMap::new(),
        }
    }

    fn wire(sheet_id: &str, start: (f64, f64), end: (f64, f64)) -> DocumentWireSegment {
        DocumentWireSegment {
            id: Uuid::new_v4(),
            sheet_id: sheet_id.into(),
            start: DocumentPoint {
                x: start.0,
                y: start.1,
            },
            end: DocumentPoint { x: end.0, y: end.1 },
            net_name: None,
            net_id: None,
            start_pin: None,
            end_pin: None,
            start_hier: None,
            end_hier: None,
        }
    }

    /// A parent wire on a sheet-symbol pin and a child wire on the matching
    /// hierarchical port unify into ONE net through the v2 round-trip, proving
    /// cross-sheet connectivity flows by port (not by name-prefix labels).
    #[test]
    fn parent_sheet_pin_and_child_port_unify_through_round_trip() {
        let mut doc = SchematicDocument::empty();
        // Replace the default root sheet with an explicit parent + child.
        doc.sheets = vec![sheet("root", "Root"), sheet("child", "Child")];

        let sheet_symbol_id = Uuid::new_v4();
        let sheet_pin_id = Uuid::new_v4();
        let port_id = Uuid::new_v4();

        // Parent sheet symbol at (400,400); one Left pin "DATA" at offset (0,80)
        // => absolute (400,480).
        doc.sheet_symbols.push(DocumentSheetSymbol {
            id: sheet_symbol_id,
            sheet_id: "root".into(),
            child_sheet_id: "child".into(),
            position: DocumentPoint { x: 400.0, y: 400.0 },
            body: DocumentRect {
                min: DocumentPoint { x: 0.0, y: 0.0 },
                max: DocumentPoint { x: 240.0, y: 160.0 },
            },
            pins: vec![DocumentSheetPin {
                id: sheet_pin_id,
                name: "DATA".into(),
                direction: PortDirection::Bidirectional,
                side: SheetPinSide::Left,
                offset: DocumentPoint { x: 0.0, y: 80.0 },
            }],
        });
        // Child hierarchical port "DATA" at (200,200).
        doc.hierarchical_ports.push(DocumentHierarchicalPort {
            id: port_id,
            sheet_id: "child".into(),
            name: "DATA".into(),
            direction: PortDirection::Bidirectional,
            position: DocumentPoint { x: 200.0, y: 200.0 },
            orientation: PinOrientation::Right,
        });
        // Parent wire terminating on the sheet pin; child wire on the port.
        let mut parent_wire = wire("root", (400.0, 480.0), (280.0, 480.0));
        parent_wire.start_hier = Some(DocumentHierAnchor::SheetPin {
            sheet_symbol: sheet_symbol_id,
            pin: sheet_pin_id,
        });
        doc.wire_segments.push(parent_wire);
        let mut child_wire = wire("child", (200.0, 200.0), (320.0, 200.0));
        child_wire.start_hier = Some(DocumentHierAnchor::Port { port: port_id });
        doc.wire_segments.push(child_wire);

        // Byte-stable round-trip through the adapter.
        let core = core_from_v2(&doc).unwrap().document;
        let exported = v2_from_core(&core).unwrap().document;
        let reimported = core_from_v2(&exported).unwrap().document;
        assert_eq!(
            serde_json::to_vec(&v2_from_core(&reimported).unwrap().document).unwrap(),
            serde_json::to_vec(&exported).unwrap(),
            "P4 hierarchy round-trip must be byte-stable"
        );

        // Connectivity: the sheet pin binds by name to the child port, and BOTH
        // wires join that one net (unify).
        let snapshot = core::ConnectivitySnapshot::build(&core);
        assert!(
            !snapshot.diagnostics.iter().any(|d| matches!(
                d,
                core::ConnectivityDiagnostic::UnboundSheetPin { .. }
                    | core::ConnectivityDiagnostic::UnboundHierarchicalPort { .. }
            )),
            "matching names must bind with no unbound diagnostic: {:?}",
            snapshot.diagnostics
        );
        let pin_net = snapshot.sheet_pin_nets[&(
            core::SheetSymbolId::new(sheet_symbol_id),
            core::SheetPinId::new(sheet_pin_id),
        )];
        let port_net = snapshot.port_nets[&core::HierarchicalPortId::new(port_id)];
        assert_eq!(
            pin_net, port_net,
            "parent sheet pin and child port must resolve to one net"
        );
        let resolved = &snapshot.nets[&pin_net];
        assert!(resolved.sheet_pins.contains(&(
            core::SheetSymbolId::new(sheet_symbol_id),
            core::SheetPinId::new(sheet_pin_id)
        )));
        assert!(resolved
            .ports
            .contains(&core::HierarchicalPortId::new(port_id)));
    }

    /// A legacy fake-hierarchy document (parent "child/NET" label + child "NET"
    /// hierarchical label) migrates to a real SheetSymbol + HierarchicalPort and
    /// is idempotent across repeated loads.
    #[test]
    fn legacy_hierarchy_migration_is_idempotent() {
        let mut doc = SchematicDocument::empty();
        doc.sheets = vec![sheet("root", "Root"), sheet("child", "Child")];
        doc.net_labels.push(DocumentNetLabel {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            name: "child/NET".into(),
            kind: NetLabelKind::Hierarchical,
            position: DocumentPoint { x: 400.0, y: 400.0 },
            orientation: PinOrientation::Right,
        });
        doc.net_labels.push(DocumentNetLabel {
            id: Uuid::new_v4(),
            sheet_id: "child".into(),
            name: "NET".into(),
            kind: NetLabelKind::Hierarchical,
            position: DocumentPoint { x: 200.0, y: 200.0 },
            orientation: PinOrientation::Right,
        });

        let mut core = core_from_v2(&doc).unwrap().document;
        let report = migrate_legacy_hierarchy(&mut core);
        assert_eq!(report.created_ports.len(), 1, "one child port created");
        assert_eq!(
            report.pending_parent_ports.len(),
            1,
            "one pending parent reference"
        );

        // A real port replaced the child label; a real sheet symbol replaced the
        // parent label.
        let child = &core.sheets[&core::SheetId::new("child")];
        assert_eq!(child.hierarchical_ports.len(), 1);
        assert!(
            child.labels.is_empty(),
            "child hierarchical label converted"
        );
        let root = &core.sheets[&core::SheetId::new("root")];
        assert_eq!(root.sheet_symbols.len(), 1);
        assert!(root.labels.is_empty(), "parent hierarchical label removed");
        let sheet_symbol = root.sheet_symbols.values().next().unwrap();
        assert_eq!(sheet_symbol.child, core::SheetId::new("child"));
        assert_eq!(sheet_symbol.pins.len(), 1);
        assert_eq!(sheet_symbol.pins.values().next().unwrap().name, "NET");

        // Binds by name with no unbound diagnostic.
        let snapshot = core::ConnectivitySnapshot::build(&core);
        assert!(!snapshot.diagnostics.iter().any(|d| matches!(
            d,
            core::ConnectivityDiagnostic::UnboundSheetPin { .. }
                | core::ConnectivityDiagnostic::UnboundHierarchicalPort { .. }
        )));

        // Idempotent: a second migration pass leaves the document unchanged.
        let before = core.clone();
        let second = migrate_legacy_hierarchy(&mut core);
        assert!(second.created_ports.is_empty());
        assert!(second.pending_parent_ports.is_empty());
        assert_eq!(before, core, "re-running migration must be a no-op");
    }

    /// C1 native side: a legacy doc WITH wires on both sides, migrated through the
    /// load-path entry point (`migrate_legacy_hierarchy_v2`), yields ONE unified
    /// net (parent wire re-anchored to the sheet pin, child wire to the port) and
    /// is idempotent across a second load.
    #[test]
    fn wired_legacy_migration_unifies_and_is_idempotent_through_load_path() {
        let mut doc = SchematicDocument::empty();
        doc.sheets = vec![sheet("root", "Root"), sheet("sub", "Sub")];
        // Parent fake port "sub/CLK" with a wire ending exactly on it.
        doc.net_labels.push(DocumentNetLabel {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            name: "sub/CLK".into(),
            kind: NetLabelKind::Hierarchical,
            position: DocumentPoint { x: 400.0, y: 400.0 },
            orientation: PinOrientation::Left,
        });
        doc.wire_segments
            .push(wire("root", (200.0, 400.0), (400.0, 400.0)));
        // Child fake port "CLK" with a wire ending exactly on it.
        doc.net_labels.push(DocumentNetLabel {
            id: Uuid::new_v4(),
            sheet_id: "sub".into(),
            name: "CLK".into(),
            kind: NetLabelKind::Hierarchical,
            position: DocumentPoint { x: 200.0, y: 200.0 },
            orientation: PinOrientation::Left,
        });
        doc.wire_segments
            .push(wire("sub", (200.0, 200.0), (360.0, 200.0)));

        // Load-path migration (exactly what apply_document_to_canvas calls).
        migrate_legacy_hierarchy_v2(&mut doc);

        // No fake hierarchical labels remain; real objects were materialized.
        assert!(doc
            .net_labels
            .iter()
            .all(|l| l.kind != NetLabelKind::Hierarchical));
        assert_eq!(doc.sheet_symbols.len(), 1);
        assert_eq!(doc.hierarchical_ports.len(), 1);
        // The sheet pin sits AT the parent wire endpoint (contract).
        let ss = &doc.sheet_symbols[0];
        let pin = &ss.pins[0];
        assert_eq!(ss.position.x + pin.offset.x, 400.0);
        assert_eq!(ss.position.y + pin.offset.y, 400.0);

        // Connectivity: one unified net, no unbound diagnostics, both wires in it.
        let core = core_from_v2(&doc).unwrap().document;
        let snapshot = core::ConnectivitySnapshot::build(&core);
        assert!(
            !snapshot.diagnostics.iter().any(|d| matches!(
                d,
                core::ConnectivityDiagnostic::UnboundSheetPin { .. }
                    | core::ConnectivityDiagnostic::UnboundHierarchicalPort { .. }
            )),
            "no unbound diagnostics: {:?}",
            snapshot.diagnostics
        );
        assert_eq!(snapshot.sheet_pin_nets.len(), 1);
        assert_eq!(snapshot.port_nets.len(), 1);
        let sp_net = *snapshot.sheet_pin_nets.values().next().unwrap();
        let port_net = *snapshot.port_nets.values().next().unwrap();
        assert_eq!(
            sp_net, port_net,
            "parent and child wires unify into one net"
        );
        assert_eq!(
            snapshot.nets[&sp_net].edges.len(),
            2,
            "both the parent and child wire edges belong to the unified net"
        );

        // Idempotent across a second load.
        let once = serde_json::to_vec(&doc).unwrap();
        migrate_legacy_hierarchy_v2(&mut doc);
        assert_eq!(
            once,
            serde_json::to_vec(&doc).unwrap(),
            "a second load is a document no-op"
        );
    }

    /// A routed bus, two rippers tapping the SAME member, and a wire on each
    /// ripper round-trip byte-stably through the v2 adapter and unify into ONE
    /// member net — proving `BusPath` / `BusEntry` / `Anchor::BusEntry` survive
    /// commit_projection and that member connectivity is name-based.
    #[test]
    fn bus_path_ripper_and_wire_round_trip_and_unify() {
        let mut doc = SchematicDocument::empty();
        doc.sheets = vec![sheet("root", "Root")];

        // Horizontal bus DATA[0..3] on one edge from (200,200) to (600,200).
        let bus_id = Uuid::new_v4();
        let edge_id = Uuid::new_v4();
        doc.bus_paths.push(DocumentBusPath {
            id: bus_id,
            sheet_id: "root".into(),
            name: "DATA[0..3]".into(),
            edges: vec![DocumentBusEdge {
                id: edge_id,
                start: DocumentPoint { x: 200.0, y: 200.0 },
                end: DocumentPoint { x: 600.0, y: 200.0 },
            }],
        });

        // Two rippers both tapping member DATA3, wire_point one grid below the bus.
        let ripper_a = Uuid::new_v4();
        let ripper_b = Uuid::new_v4();
        doc.bus_entries.push(DocumentBusEntry {
            id: ripper_a,
            sheet_id: "root".into(),
            bus: bus_id,
            member: "DATA3".into(),
            bus_point: DocumentPoint { x: 280.0, y: 200.0 },
            wire_point: DocumentPoint { x: 280.0, y: 240.0 },
        });
        doc.bus_entries.push(DocumentBusEntry {
            id: ripper_b,
            sheet_id: "root".into(),
            bus: bus_id,
            member: "DATA3".into(),
            bus_point: DocumentPoint { x: 360.0, y: 200.0 },
            wire_point: DocumentPoint { x: 360.0, y: 240.0 },
        });

        // A wire off each ripper's wire_point, anchored via BusEntry.
        let mut wire_a = wire("root", (280.0, 240.0), (280.0, 320.0));
        wire_a.start_hier = Some(DocumentHierAnchor::BusEntry { entry: ripper_a });
        doc.wire_segments.push(wire_a);
        let mut wire_b = wire("root", (360.0, 240.0), (360.0, 320.0));
        wire_b.start_hier = Some(DocumentHierAnchor::BusEntry { entry: ripper_b });
        doc.wire_segments.push(wire_b);

        // Byte-stable round-trip through the adapter.
        let core = core_from_v2(&doc).unwrap().document;
        let exported = v2_from_core(&core).unwrap().document;
        let reimported = core_from_v2(&exported).unwrap().document;
        assert_eq!(
            serde_json::to_vec(&v2_from_core(&reimported).unwrap().document).unwrap(),
            serde_json::to_vec(&exported).unwrap(),
            "P5 bus round-trip must be byte-stable"
        );

        // The wire endpoints kept their BusEntry anchors across the round-trip.
        let sheet_core = &core.sheets[&core::SheetId::new("root")];
        let bus_anchor_count = sheet_core
            .wire_paths
            .values()
            .flat_map(|path| path.edges.values())
            .flat_map(|edge| [&edge.start.anchor, &edge.end.anchor])
            .filter(|anchor| matches!(anchor, core::Anchor::BusEntry(_)))
            .count();
        assert_eq!(
            bus_anchor_count, 2,
            "both wires re-anchored to their rippers"
        );

        // Connectivity: both rippers name their member net DATA3 and unify.
        let snapshot = core::ConnectivitySnapshot::build(&core);
        assert!(
            !snapshot.diagnostics.iter().any(|d| matches!(
                d,
                core::ConnectivityDiagnostic::BusEntryMemberNotInBus { .. }
            )),
            "DATA3 is a real member of DATA[0..3]: {:?}",
            snapshot.diagnostics
        );
        let net_a = snapshot.bus_entry_nets[&core::BusEntryId::new(ripper_a)];
        let net_b = snapshot.bus_entry_nets[&core::BusEntryId::new(ripper_b)];
        assert_eq!(
            net_a, net_b,
            "two rippers tapping the same member unify into one net"
        );
        assert_eq!(
            snapshot.nets[&net_a].name.as_deref(),
            Some("DATA3"),
            "the unified net is named for the tapped member"
        );
    }

    /// A ripper tapping a member NOT in its bus surfaces `BusEntryMemberNotInBus`
    /// but still names its net (never silently detached).
    #[test]
    fn bus_ripper_off_member_is_diagnosed_but_still_names() {
        let mut doc = SchematicDocument::empty();
        doc.sheets = vec![sheet("root", "Root")];
        let bus_id = Uuid::new_v4();
        let edge_id = Uuid::new_v4();
        doc.bus_paths.push(DocumentBusPath {
            id: bus_id,
            sheet_id: "root".into(),
            name: "DATA[0..3]".into(),
            edges: vec![DocumentBusEdge {
                id: edge_id,
                start: DocumentPoint { x: 200.0, y: 200.0 },
                end: DocumentPoint { x: 600.0, y: 200.0 },
            }],
        });
        let ripper = Uuid::new_v4();
        // DATA9 is out of the 0..3 range.
        doc.bus_entries.push(DocumentBusEntry {
            id: ripper,
            sheet_id: "root".into(),
            bus: bus_id,
            member: "DATA9".into(),
            bus_point: DocumentPoint { x: 280.0, y: 200.0 },
            wire_point: DocumentPoint { x: 280.0, y: 240.0 },
        });
        let mut w = wire("root", (280.0, 240.0), (280.0, 320.0));
        w.start_hier = Some(DocumentHierAnchor::BusEntry { entry: ripper });
        doc.wire_segments.push(w);

        let core = core_from_v2(&doc).unwrap().document;
        let snapshot = core::ConnectivitySnapshot::build(&core);
        assert!(
            snapshot.diagnostics.iter().any(|d| matches!(
                d,
                core::ConnectivityDiagnostic::BusEntryMemberNotInBus { entry, .. }
                    if *entry == core::BusEntryId::new(ripper)
            )),
            "off-member ripper is flagged: {:?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot
                .bus_entry_nets
                .contains_key(&core::BusEntryId::new(ripper)),
            "an off-member ripper still names a net rather than detaching"
        );
    }

    /// Legacy fixed-length bus stubs migrate to real bus paths on the load path,
    /// and a second load is a document no-op (idempotent).
    #[test]
    fn legacy_bus_stub_migration_is_idempotent_through_load_path() {
        let mut doc = SchematicDocument::empty();
        doc.sheets = vec![sheet("root", "Root")];
        // A named, orthogonal, non-degenerate legacy stub -> migrated.
        doc.buses.push(DocumentBusSegment {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            start: DocumentPoint { x: 200.0, y: 200.0 },
            end: DocumentPoint { x: 600.0, y: 200.0 },
            name: Some("DATA[0..3]".into()),
        });

        let report = migrate_legacy_bus_stubs_v2(&mut doc);
        assert_eq!(report.migrated.len(), 1, "the named stub migrated");
        assert!(report.skipped.is_empty());
        assert!(
            doc.buses.is_empty(),
            "the migrated stub left the legacy list"
        );
        assert_eq!(doc.bus_paths.len(), 1, "a real bus path was produced");
        assert_eq!(doc.bus_paths[0].name, "DATA[0..3]");

        // Idempotent across a second load.
        let once = serde_json::to_vec(&doc).unwrap();
        let second = migrate_legacy_bus_stubs_v2(&mut doc);
        assert!(second.is_empty(), "second migration finds nothing");
        assert_eq!(
            once,
            serde_json::to_vec(&doc).unwrap(),
            "a second load is a document no-op"
        );
    }
}
