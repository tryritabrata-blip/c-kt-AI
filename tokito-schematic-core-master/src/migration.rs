//! Legacy hierarchy migration (P4, §7).
//!
//! Before P4, hierarchical sheet connectivity was faked with net labels: a
//! parent sheet carried a [`NetLabelKind::Hierarchical`] label named
//! `"{child_sheet_id}/{net}"`, and the child sheet carried a hierarchical label
//! named `"{net}"` (or the same `"{child}/{net}"` form). Cross-sheet joining was
//! pure name matching (`apply_cross_sheet_label_links` in the native document).
//!
//! [`migrate_legacy_hierarchical_labels`] is the pure core primitive the adapter
//! calls on load. It converts the *child-side* fake labels into real
//! [`HierarchicalPort`]s. It CANNOT conjure parent-side [`SheetSymbol`]s from
//! labels alone (a label has no body, no child-pin geometry), so every detected
//! parent-side reference is reported as pending for the native layer to
//! materialize. The transform is deterministic and idempotent: running it twice
//! leaves the document byte-identical to after the first run.

use std::collections::BTreeMap;

use uuid::Uuid;

use crate::{
    Anchor, BusEdge, BusEdgeId, BusId, BusName, BusPath, BusPathId, CoreDocument, HierarchicalPort,
    HierarchicalPortId, LabelId, NetLabelKind, Point, PortDirection, SheetId,
};

/// Stable namespace so a re-run mints the same port id (idempotency).
const MIGRATION_NAMESPACE: Uuid = Uuid::from_u128(0x9d2b7f14_0c3a_5e77_b8a1_4f6c2d9e0a55);

/// Stable namespace for bus-stub migration ids (P5), distinct from the P4 one.
const BUS_MIGRATION_NAMESPACE: Uuid = Uuid::from_u128(0x4c1e_9a37_2f60_5b8d_a3e7_16c0_5d92_b4f1);

/// A child-side hierarchical port created from a legacy label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedPort {
    pub sheet: SheetId,
    pub port: HierarchicalPortId,
    pub name: String,
    /// The legacy child-side label that was converted (and removed).
    pub from_label: LabelId,
}

/// A parent-side fake port the migration detected but cannot convert on its own.
///
/// Native completes the parent side and MUST preserve connectivity. Connectivity
/// is anchor-only — a wire endpoint merely sitting at a position conducts nothing
/// (positional coincidence never binds) — so materialization has a strict
/// contract:
///
/// 1. Place a [`SheetSymbol`](crate::SheetSymbol) referencing `child_sheet` with a
///    [`SheetPin`](crate::SheetPin) named `net_name`, positioned so the pin's
///    **absolute** connection point (`sheet_symbol.position + pin.offset`) equals
///    this `position` (the removed parent label's spot, where the parent wire
///    ends). When several `PendingParentPort`s share a `(parent_sheet,
///    child_sheet)` pair, group them into ONE sheet symbol with one pin per net
///    (multiple instances of one child trip `MultipleSheetInstances` and skip
///    binding), each pin at its own `position`.
/// 2. Re-anchor every parent-sheet wire endpoint whose position equals `position`
///    (and that is currently a loose [`Anchor::Free`](crate::Anchor)) to
///    [`Anchor::SheetPin`](crate::Anchor) for that sheet symbol + pin. Without
///    this the parent wire silently detaches from the boundary crossing.
/// 3. Remove the parent `label`.
///
/// The child side is fully handled by [`migrate_legacy_hierarchical_labels`],
/// which converts the child label to a port AND re-anchors coincident child
/// wires to [`Anchor::Port`](crate::Anchor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingParentPort {
    pub parent_sheet: SheetId,
    pub child_sheet: SheetId,
    pub net_name: String,
    pub label: LabelId,
    pub position: Point,
}

/// The deterministic outcome of one migration pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// Child-side ports created from legacy labels (labels were removed).
    pub created_ports: Vec<CreatedPort>,
    /// Parent-side references needing native sheet-symbol placement.
    pub pending_parent_ports: Vec<PendingParentPort>,
    /// `(sheet, label)` pairs removed because they became ports.
    pub removed_labels: Vec<(SheetId, LabelId)>,
}

impl MigrationReport {
    /// Whether the pass changed the document at all.
    pub fn is_empty(&self) -> bool {
        self.created_ports.is_empty() && self.removed_labels.is_empty()
    }
}

/// `"child/net"` → `("child", "net")`, trimmed, non-empty on both sides.
fn parse_legacy_name(name: &str) -> Option<(String, String)> {
    let name = name.trim();
    let (child, net) = name.split_once('/')?;
    let child = child.trim();
    let net = net.trim();
    if child.is_empty() || net.is_empty() {
        return None;
    }
    Some((child.to_string(), net.to_string()))
}

/// Deterministic port id for `(child, net)`; identical across runs (idempotency).
fn migrated_port_id(child: &SheetId, net: &str) -> HierarchicalPortId {
    let key = format!("{child}\u{0}{net}");
    HierarchicalPortId::new(Uuid::new_v5(&MIGRATION_NAMESPACE, key.as_bytes()))
}

/// Does `sheet` carry a hierarchical label whose name binds it to child `child`
/// net `net` (either the bare `net` or the `"child/net"` form)?
fn child_label_matches(name: &str, child: &SheetId, net: &str) -> bool {
    let trimmed = name.trim();
    trimmed == net || trimmed == format!("{child}/{net}")
}

/// Convert the legacy fake-hierarchy convention into real [`HierarchicalPort`]s.
///
/// Contract:
/// - **Child side (converted):** for each `(child, net)` a parent references,
///   the lowest-`LabelId` hierarchical label on `child` named `net` or
///   `"child/net"` becomes a [`HierarchicalPort`] (direction `Bidirectional`,
///   position/orientation copied from the label) and the label is removed.
/// - **Parent side (reported only):** every hierarchical label `"child/net"`
///   whose `child` is a real sheet that carries a matching child label is
///   recorded in `pending_parent_ports`; the label is left in place for native
///   to replace with a real sheet symbol.
/// - **Deterministic & idempotent:** iteration is BTreeMap-ordered and port ids
///   are content-derived, so a second call is a document no-op (the child labels
///   are already gone and the ports already exist).
///
/// Scope note: only ONE representative child label per `(child, net)` becomes the
/// boundary port (unique-name invariant). This matches the conventional
/// one-label-per-hier-net layout; extra same-named child labels stay as labels.
pub fn migrate_legacy_hierarchical_labels(document: &mut CoreDocument) -> MigrationReport {
    let mut report = MigrationReport::default();

    let sheet_ids: std::collections::BTreeSet<SheetId> = document.sheets.keys().cloned().collect();

    // Pass 1: find genuine parent references — a hierarchical label "child/net"
    // where `child` is a real, different sheet that carries a matching label.
    // `referenced` is a sorted set so conversion order is deterministic.
    let mut referenced: std::collections::BTreeSet<(SheetId, String)> =
        std::collections::BTreeSet::new();
    for (parent_id, parent_sheet) in &document.sheets {
        for label in parent_sheet.labels.values() {
            if label.kind != NetLabelKind::Hierarchical {
                continue;
            }
            let Some((child, net)) = parse_legacy_name(&label.name) else {
                continue;
            };
            let child = SheetId::new(child);
            if &child == parent_id || !sheet_ids.contains(&child) {
                continue;
            }
            let has_child_label = document.sheets.get(&child).is_some_and(|child_sheet| {
                child_sheet.labels.values().any(|other| {
                    other.kind == NetLabelKind::Hierarchical
                        && child_label_matches(&other.name, &child, &net)
                })
            });
            if !has_child_label {
                continue;
            }
            report.pending_parent_ports.push(PendingParentPort {
                parent_sheet: parent_id.clone(),
                child_sheet: child.clone(),
                net_name: net.clone(),
                label: label.id,
                position: label.position,
            });
            referenced.insert((child, net));
        }
    }

    // Pass 2: convert one representative child label per referenced (child, net).
    for (child, net) in &referenced {
        let port_id = migrated_port_id(child, net);
        let Some(child_sheet) = document.sheets.get_mut(child) else {
            continue;
        };
        // Idempotency / uniqueness: already migrated, or a port already owns
        // this name — do nothing.
        if child_sheet.hierarchical_ports.contains_key(&port_id)
            || child_sheet
                .hierarchical_ports
                .values()
                .any(|port| port.name == *net)
        {
            continue;
        }
        // Deterministic representative: lowest LabelId among matching labels.
        let Some((&label_id, label)) = child_sheet
            .labels
            .iter()
            .filter(|(_, label)| {
                label.kind == NetLabelKind::Hierarchical
                    && child_label_matches(&label.name, child, net)
            })
            .min_by_key(|(id, _)| **id)
        else {
            continue;
        };
        let port_position = label.position;
        let port = HierarchicalPort {
            id: port_id,
            name: net.clone(),
            direction: PortDirection::Bidirectional,
            position: port_position,
            orientation: label.orientation,
        };
        child_sheet.hierarchical_ports.insert(port_id, port);
        child_sheet.labels.remove(&label_id);
        // Re-anchor loose wire endpoints coincident with the converted label to
        // the new port. Connectivity is anchor-only (positional coincidence does
        // not conduct), so without this the child-side wires would silently
        // detach from the boundary crossing. Only free-node ends are re-anchored:
        // a Free node is a loose wire terminus and every edge sharing it moves to
        // the port together (staying connected); junctions/pins are real terminals
        // left untouched. Any free node left fully orphaned is pruned.
        let mut freed_nodes: std::collections::BTreeSet<crate::NodeId> =
            std::collections::BTreeSet::new();
        for path in child_sheet.wire_paths.values_mut() {
            for edge in path.edges.values_mut() {
                for endpoint in [&mut edge.start, &mut edge.end] {
                    if endpoint.position == port_position {
                        if let Anchor::Free(node) = endpoint.anchor {
                            freed_nodes.insert(node);
                            endpoint.anchor = Anchor::Port(port_id);
                        }
                    }
                }
            }
        }
        // Prune free nodes no edge references any more.
        if !freed_nodes.is_empty() {
            let still_referenced: std::collections::BTreeSet<crate::NodeId> = child_sheet
                .wire_paths
                .values()
                .flat_map(|path| path.edges.values())
                .flat_map(|edge| [&edge.start.anchor, &edge.end.anchor])
                .filter_map(|anchor| match anchor {
                    Anchor::Free(node) | Anchor::Junction(node) => Some(*node),
                    _ => None,
                })
                .collect();
            for node in freed_nodes {
                if !still_referenced.contains(&node) {
                    child_sheet.nodes.remove(&node);
                }
            }
        }
        report.created_ports.push(CreatedPort {
            sheet: child.clone(),
            port: port_id,
            name: net.clone(),
            from_label: label_id,
        });
        report.removed_labels.push((child.clone(), label_id));
    }

    report
}

// ---------------------------------------------------------------------------
// P5: legacy bus-stub migration.
// ---------------------------------------------------------------------------

/// Why a legacy bus stub was left un-migrated (its stub stays in `buses`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusSkipReason {
    /// The stub had no usable name, so no bus could be derived from it.
    Unnamed,
    /// The name was neither a bus expression nor a legal single-member base.
    InvalidName,
    /// The stub's two points coincide (a valid bus needs a real edge).
    ZeroLength,
    /// The stub's segment is not axis-aligned.
    NonOrthogonal,
}

/// One legacy [`crate::Bus`] stub upgraded to a real [`BusPath`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigratedBus {
    pub sheet: SheetId,
    pub from: BusId,
    pub to: BusPathId,
    /// Canonical name of the migrated bus.
    pub name: String,
    /// `true` when a plain scalar name was wrapped as a one-member group bus
    /// (`NAME{NAME}`) because the stub carried no member information. Native
    /// should surface these so the user can give them real member semantics.
    pub single_member_group: bool,
}

/// A legacy bus stub the migration could not upgrade; its stub is left in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedBus {
    pub sheet: SheetId,
    pub bus: BusId,
    pub reason: BusSkipReason,
}

/// The deterministic outcome of one bus-stub migration pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BusMigrationReport {
    pub migrated: Vec<MigratedBus>,
    pub skipped: Vec<SkippedBus>,
}

impl BusMigrationReport {
    /// Whether the pass changed the document at all (skips don't mutate).
    pub fn is_empty(&self) -> bool {
        self.migrated.is_empty()
    }
}

/// Deterministic ids for a migrated stub; identical across runs (idempotency).
fn migrated_bus_path_id(from: BusId) -> BusPathId {
    BusPathId::new(Uuid::new_v5(&BUS_MIGRATION_NAMESPACE, from.0.as_bytes()))
}

fn migrated_bus_edge_id(from: BusId) -> BusEdgeId {
    let key = format!("edge:{from}");
    BusEdgeId::new(Uuid::new_v5(&BUS_MIGRATION_NAMESPACE, key.as_bytes()))
}

/// Upgrade the legacy fixed-length [`crate::Bus`] stubs into real [`BusPath`]s
/// carrying member semantics (P5).
///
/// Contract:
/// - **Named, orthogonal, non-degenerate stub → migrated.** If the name parses
///   as a bus expression (`DATA[0..3]`, `USB{DP DM}`) it is used verbatim.
///   Otherwise the plain scalar is wrapped as a one-member group `NAME{NAME}`
///   and reported with `single_member_group = true` for native user attention —
///   the legacy stub carried a name but no member structure, so member
///   semantics cannot be inferred, only defaulted.
/// - **Otherwise skipped** (`Unnamed` / `InvalidName` / `ZeroLength` /
///   `NonOrthogonal`): the legacy stub is left untouched in `buses` for native
///   to reconcile. A migrated stub is *removed* from `buses`.
/// - **Deterministic & idempotent:** sheets and buses iterate in BTreeMap order,
///   ids are content-derived, and a migrated stub is consumed — so a second call
///   finds nothing to migrate and is a document no-op.
///
/// Note: legacy bus stubs were inert in the core (never part of connectivity),
/// so migration changes the *representation*, not any net. Wires are never
/// touched.
pub fn migrate_legacy_bus_stubs(document: &mut CoreDocument) -> BusMigrationReport {
    let mut report = BusMigrationReport::default();

    for (sheet_id, sheet) in &mut document.sheets {
        // Snapshot stubs in deterministic order; mutate afterwards.
        let stubs: Vec<(BusId, crate::Bus)> = sheet
            .buses
            .iter()
            .map(|(id, bus)| (*id, bus.clone()))
            .collect();
        let mut to_remove: Vec<BusId> = Vec::new();

        for (bus_id, bus) in stubs {
            let to = migrated_bus_path_id(bus_id);

            // Idempotency guard: a prior run already produced this bus path.
            if sheet.bus_paths.contains_key(&to) {
                to_remove.push(bus_id);
                continue;
            }

            let Some(raw) = bus.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
                report.skipped.push(SkippedBus {
                    sheet: sheet_id.clone(),
                    bus: bus_id,
                    reason: BusSkipReason::Unnamed,
                });
                continue;
            };
            if bus.start == bus.end {
                report.skipped.push(SkippedBus {
                    sheet: sheet_id.clone(),
                    bus: bus_id,
                    reason: BusSkipReason::ZeroLength,
                });
                continue;
            }
            if bus.start.x != bus.end.x && bus.start.y != bus.end.y {
                report.skipped.push(SkippedBus {
                    sheet: sheet_id.clone(),
                    bus: bus_id,
                    reason: BusSkipReason::NonOrthogonal,
                });
                continue;
            }

            let (name, single_member_group) = match BusName::parse(raw) {
                Ok(parsed) => (parsed, false),
                Err(_) => match BusName::single_group(raw) {
                    Ok(group) => (group, true),
                    Err(_) => {
                        report.skipped.push(SkippedBus {
                            sheet: sheet_id.clone(),
                            bus: bus_id,
                            reason: BusSkipReason::InvalidName,
                        });
                        continue;
                    }
                },
            };

            let edge_id = migrated_bus_edge_id(bus_id);
            let bus_path = BusPath {
                id: to,
                name: name.clone(),
                edges: BTreeMap::from([(
                    edge_id,
                    BusEdge {
                        id: edge_id,
                        start: bus.start,
                        end: bus.end,
                    },
                )]),
                edge_order: vec![edge_id],
            };
            sheet.bus_paths.insert(to, bus_path);
            to_remove.push(bus_id);
            report.migrated.push(MigratedBus {
                sheet: sheet_id.clone(),
                from: bus_id,
                to,
                name: name.to_string(),
                single_member_group,
            });
        }

        for bus_id in to_remove {
            sheet.buses.remove(&bus_id);
        }
    }

    report
}
