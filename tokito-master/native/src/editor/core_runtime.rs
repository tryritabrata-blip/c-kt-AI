//! Canonical schematic-core ownership for the native editor.
//!
//! The egui-facing vectors are a projection. Persistent state, connectivity,
//! and undo/redo are owned here and are only published through validated core
//! commands.

use std::collections::BTreeSet;
use tokito::models::{
    core_from_v2, v2_from_core, CompatibilityDiagnostic, CompatibilityError, SchematicDocument,
};
use tokito_schematic_core::{
    infer_junctions, reroute_net, simplify_wire_paths, BusEntryId, BusPathId, Command,
    CommandError, CommandStack, ConnectivitySnapshot, CoreDocument, NetId, Point, PreviewState,
    SheetId, WireEdgeId, WirePathId,
};

#[derive(Debug, thiserror::Error)]
pub enum CoreRuntimeError {
    #[error(transparent)]
    Compatibility(#[from] CompatibilityError),
    #[error(transparent)]
    Command(#[from] CommandError),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShadowComparison {
    pub legacy_symbols: usize,
    pub core_symbols: usize,
    pub legacy_edges: usize,
    pub core_paths: usize,
    pub core_edges: usize,
    pub legacy_junctions: usize,
    pub core_junctions: usize,
    pub legacy_net_names: BTreeSet<String>,
    pub core_net_names: BTreeSet<String>,
}

impl ShadowComparison {
    pub fn matches(&self) -> bool {
        self.legacy_symbols == self.core_symbols
            && self.legacy_edges == self.core_edges
            && self.legacy_junctions == self.core_junctions
            && self.legacy_net_names == self.core_net_names
    }
}

#[derive(Debug, Clone)]
pub struct EditorCore {
    document: CoreDocument,
    commands: CommandStack,
    connectivity: ConnectivitySnapshot,
    pub preview: PreviewState,
    pub diagnostics: Vec<CompatibilityDiagnostic>,
    pub last_shadow: ShadowComparison,
}

impl Default for EditorCore {
    fn default() -> Self {
        Self::from_v2(&SchematicDocument::empty())
            .expect("the built-in empty schematic document must be core-compatible")
    }
}

impl EditorCore {
    pub fn from_v2(source: &SchematicDocument) -> Result<Self, CoreRuntimeError> {
        let imported = core_from_v2(source)?;
        let connectivity = ConnectivitySnapshot::build(&imported.document);
        let last_shadow = compare(source, &imported.document);
        Ok(Self {
            document: imported.document,
            commands: CommandStack::default(),
            connectivity,
            preview: PreviewState::default(),
            diagnostics: imported.diagnostics,
            last_shadow,
        })
    }

    pub fn document(&self) -> &CoreDocument {
        &self.document
    }

    /// Orthogonal drag-preview projection (plan §3, §4.2). Runs the cheap,
    /// borrowing, zero-mutation core `preview_move` over the affected symbols
    /// and returns (a) the rubber-banded route polylines (core world units) and
    /// (b) the set of native wire-segment ids (= core `WireEdge` ids on the
    /// active sheet) that those previewed paths cover, so the renderer can hide
    /// the stale underlying copper and draw the preview instead. No document
    /// mutation happens here (§2.2 / §2.7).
    pub fn preview_symbol_move(
        &self,
        sheet_id: &SheetId,
        moves: &[(
            tokito_schematic_core::SymbolId,
            tokito_schematic_core::Point,
        )],
    ) -> (Vec<Vec<tokito_schematic_core::Point>>, BTreeSet<uuid::Uuid>) {
        let Some(sheet) = self.document.sheets.get(sheet_id) else {
            return (Vec::new(), BTreeSet::new());
        };
        let spacing = sheet.grid.spacing().max(1);
        let index = match tokito_schematic_core::build_obstacle_index(sheet, spacing) {
            Ok(index) => index,
            Err(_) => return (Vec::new(), BTreeSet::new()),
        };
        let preview = tokito_schematic_core::preview_move(&self.document, moves, &index);
        let mut routes = Vec::with_capacity(preview.routes.len());
        let mut suppressed = BTreeSet::new();
        for (path_id, points) in &preview.routes {
            if points.len() >= 2 {
                routes.push(points.clone());
            }
            if let Some(path) = sheet.wire_paths.get(path_id) {
                for edge_id in path.edges.keys() {
                    suppressed.insert(edge_id.0);
                }
            }
        }
        (routes, suppressed)
    }

    /// Route an orthogonal polyline between two world points over the active
    /// sheet's obstacle set (symbol bodies), via the core router (plan §3, §4).
    /// This is the SOLE wire-geometry source for the native gesture layer — it
    /// replaces the deleted native `manhattan_*` routing. The caller supplies
    /// pin-exit orientations (derived from the live gesture-layer symbols, which
    /// during staging may not yet be canonical); a supplied exit forces a
    /// KiCad-style side standoff. A symbol owning a pin at either endpoint is
    /// dropped from the obstacle set so a wire can leave its own pin. Falls back
    /// to a simple L when the router finds no path. Read-only borrow, no
    /// document clone, no `execute` (plan §2.7).
    pub fn route_orthogonal(
        &self,
        sheet_id: &SheetId,
        start: tokito_schematic_core::Point,
        end: tokito_schematic_core::Point,
        start_exit: Option<tokito_schematic_core::Orientation>,
        end_exit: Option<tokito_schematic_core::Orientation>,
    ) -> Vec<tokito_schematic_core::Point> {
        let Some(sheet) = self.document.sheets.get(sheet_id) else {
            return manual_terminal_l(start, end);
        };
        let spacing = sheet.grid.spacing().max(1);
        let mut index =
            tokito_schematic_core::build_obstacle_index(sheet, spacing).unwrap_or_else(|_| {
                tokito_schematic_core::SpatialIndex::new(spacing).expect("positive bucket size")
            });
        for point in [start, end] {
            if let Some(id) = symbol_owning_pin_at(sheet, point) {
                index.remove(tokito_schematic_core::symbol_obstacle_id(id));
            }
        }
        let start_ep = route_endpoint(start, start_exit);
        let end_ep = route_endpoint(end, end_exit);
        let request = tokito_schematic_core::RouteRequest::new(start_ep, end_ep, sheet.grid);
        tokito_schematic_core::route(request, &index)
            .unwrap_or_else(|_| manual_terminal_l(start, end))
    }

    /// Publish a segment nudge (plan §4.4) as ONE undoable core transaction:
    /// surgically move a single wire edge perpendicular via `MoveWireEdge`
    /// (pin-anchor-scoped — it errors on pin endpoints and non-orthogonal edges,
    /// which is exactly the never-auto-connect / immovable-pin enforcement), then
    /// infer junctions and simplify on the post-move document. The whole thing is
    /// one `Batch` so it is a single undo step. No sanitize / prune / global
    /// cleanup runs (plan §2.2).
    pub fn commit_wire_edge_move(
        &mut self,
        sheet: &SheetId,
        path: WirePathId,
        edge: WireEdgeId,
        to: Point,
    ) -> Result<(), CoreRuntimeError> {
        let mut scratch = self.document.clone();
        let mv = Command::MoveWireEdge {
            sheet: sheet.clone(),
            path,
            edge,
            to,
        };
        tokito_schematic_core::execute(&mut scratch, mv.clone())?;
        let mut executed = vec![mv];

        let mut cleanup = infer_junctions(&scratch, sheet);
        cleanup.extend(simplify_wire_paths(&scratch, sheet));
        if !cleanup.is_empty() {
            let batch = Command::Batch(cleanup);
            tokito_schematic_core::execute(&mut scratch, batch.clone())?;
            executed.push(batch);
        }

        self.commands
            .execute(&mut self.document, Command::Batch(executed))?;
        self.rebuild_derived();
        Ok(())
    }

    /// P5: move a bus ripper via `MoveBusEntry` (anchored wire endpoints follow
    /// the new wire point and any leg made non-orthogonal gains a bend — the
    /// core contract), then infer junctions + simplify on the post-move document,
    /// all as one undo step. Mirrors `commit_wire_edge_move`.
    pub fn commit_bus_entry_move(
        &mut self,
        sheet: &SheetId,
        entry: BusEntryId,
        bus_point: Point,
        wire_point: Point,
    ) -> Result<(), CoreRuntimeError> {
        let mut scratch = self.document.clone();
        let mv = Command::MoveBusEntry {
            sheet: sheet.clone(),
            entry,
            bus_point,
            wire_point,
        };
        tokito_schematic_core::execute(&mut scratch, mv.clone())?;
        let mut executed = vec![mv];
        let mut cleanup = infer_junctions(&scratch, sheet);
        cleanup.extend(simplify_wire_paths(&scratch, sheet));
        if !cleanup.is_empty() {
            let batch = Command::Batch(cleanup);
            tokito_schematic_core::execute(&mut scratch, batch.clone())?;
            executed.push(batch);
        }
        self.commands
            .execute(&mut self.document, Command::Batch(executed))?;
        self.rebuild_derived();
        Ok(())
    }

    /// P5: re-parse and rename a bus via `RenameBus`. Errors (InvalidBusName /
    /// missing) leave the document untouched; stale rippers surface
    /// `BusEntryMemberNotInBus` on the next snapshot (never cascaded).
    pub fn commit_bus_rename(
        &mut self,
        sheet: &SheetId,
        bus_path: BusPathId,
        name: String,
    ) -> Result<(), CoreRuntimeError> {
        let rename = Command::RenameBus {
            sheet: sheet.clone(),
            bus_path,
            name,
        };
        self.commands.execute(&mut self.document, rename)?;
        self.rebuild_derived();
        Ok(())
    }

    /// The `(path, edge)` on `sheet` whose leaf `WireEdge` id equals `edge_id`
    /// (native `WireSegment.id` ↔ core `WireEdge.id`, P2a). Targets a segment
    /// nudge at the exact core edge the user grabbed.
    pub fn wire_edge_location(
        &self,
        sheet: &SheetId,
        edge_id: WireEdgeId,
    ) -> Option<(WirePathId, WireEdgeId)> {
        let sheet = self.document.sheets.get(sheet)?;
        sheet.wire_paths.iter().find_map(|(path_id, path)| {
            path.edges
                .contains_key(&edge_id)
                .then_some((*path_id, edge_id))
        })
    }

    pub fn connectivity(&self) -> &ConnectivitySnapshot {
        &self.connectivity
    }

    pub fn export_v2(&self) -> Result<SchematicDocument, CoreRuntimeError> {
        Ok(v2_from_core(&self.document)?.document)
    }

    pub fn execute(&mut self, command: Command) -> Result<(), CoreRuntimeError> {
        self.commands.execute(&mut self.document, command)?;
        self.rebuild_derived();
        Ok(())
    }

    /// Publish a symbol transform gesture (move / rotate / mirror / multi-drag)
    /// as ONE undoable core transaction, mirroring the P0 `commit_drag`
    /// orchestration (plan §3 lifecycle): apply the transform, reroute each
    /// affected multi-pin net over the *post-transform* document, then infer
    /// junctions and simplify — each stage computed on the document the prior
    /// stage produced. The flattened command list is executed once through the
    /// validating command stack, so the whole gesture is a single undo step and
    /// the preview path never mutated anything (plan §2.2, §2.7). No legacy
    /// repair, sanitize, prune, or MST-materialize runs anywhere in here.
    pub fn commit_symbol_gesture(
        &mut self,
        sheet: &SheetId,
        transform: Vec<Command>,
        nets: &[NetId],
        changed: &[tokito_schematic_core::SymbolId],
    ) -> Result<(), CoreRuntimeError> {
        if transform.is_empty() {
            self.rebuild_derived();
            return Ok(());
        }

        // Stage on a scratch clone so reroute / junction inference / simplify
        // each observe the document their predecessor produced. Commit is a
        // pure, order-free function of the emitted batch (P0
        // prop_commit_equals_replayed_batch), so executing the flat list once
        // on the real stack is equivalent to the staged sequence.
        let mut scratch = self.document.clone();
        let mut executed: Vec<Command> = Vec::new();

        let transform_batch = Command::Batch(transform);
        tokito_schematic_core::execute(&mut scratch, transform_batch.clone())?;
        executed.push(transform_batch);

        let mut reroute = Vec::new();
        for net in nets {
            reroute.extend(reroute_net(&scratch, *net));
        }
        if !reroute.is_empty() {
            let batch = Command::Batch(reroute);
            tokito_schematic_core::execute(&mut scratch, batch.clone())?;
            executed.push(batch);
        }

        // Single-pin power/label terminal reroute (plan P2 deferral). A wire
        // from a moved pin to a bare power/net-label terminal is a single-pin
        // net: `reroute_net` cannot rebuild it (it needs two pins for an MST
        // hop), so it is rerouted+orthogonalized here over the same stateless
        // `route()`, pin-anchor-scoped to the moved symbols' incident paths
        // (plan §2.3). The terminal endpoint's node anchor is preserved so its
        // positional link to the label/power port is unchanged.
        let terminal_reroute = reroute_single_pin_terminals(&scratch, sheet, changed);
        if !terminal_reroute.is_empty() {
            let batch = Command::Batch(terminal_reroute);
            tokito_schematic_core::execute(&mut scratch, batch.clone())?;
            executed.push(batch);
        }

        let mut cleanup = infer_junctions(&scratch, sheet);
        cleanup.extend(simplify_wire_paths(&scratch, sheet));
        if !cleanup.is_empty() {
            let batch = Command::Batch(cleanup);
            tokito_schematic_core::execute(&mut scratch, batch.clone())?;
            executed.push(batch);
        }

        self.commands
            .execute(&mut self.document, Command::Batch(executed))?;
        self.rebuild_derived();
        Ok(())
    }

    /// Publish an already-staged native/AI edit as one validated transaction.
    pub fn commit_v2(&mut self, staged: &SchematicDocument) -> Result<(), CoreRuntimeError> {
        let imported = core_from_v2(staged)?;
        self.last_shadow = compare(staged, &imported.document);
        self.diagnostics = imported.diagnostics;
        if imported.document == self.document {
            self.rebuild_derived();
            return Ok(());
        }
        self.commands.execute(
            &mut self.document,
            Command::ReplaceDocument {
                document: Box::new(imported.document),
            },
        )?;
        self.rebuild_derived();
        Ok(())
    }

    /// Publish persistence-only derived fields (currently ERC markers) without
    /// adding a user-visible undo step.
    pub fn publish_derived_v2(
        &mut self,
        staged: &SchematicDocument,
    ) -> Result<(), CoreRuntimeError> {
        let imported = core_from_v2(staged)?;
        self.last_shadow = compare(staged, &imported.document);
        self.diagnostics = imported.diagnostics;
        tokito_schematic_core::execute(
            &mut self.document,
            Command::ReplaceDocument {
                document: Box::new(imported.document),
            },
        )?;
        self.rebuild_derived();
        Ok(())
    }

    pub fn undo(&mut self) -> Result<(), CoreRuntimeError> {
        self.commands.undo(&mut self.document)?;
        self.rebuild_derived();
        Ok(())
    }

    pub fn redo(&mut self) -> Result<(), CoreRuntimeError> {
        self.commands.redo(&mut self.document)?;
        self.rebuild_derived();
        Ok(())
    }

    pub fn clear_history(&mut self) {
        self.commands = CommandStack::default();
    }

    pub fn can_undo(&self) -> bool {
        self.commands.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.commands.can_redo()
    }

    fn rebuild_derived(&mut self) {
        self.connectivity = ConnectivitySnapshot::build(&self.document);
        self.preview.clear();
    }
}

fn compare(legacy: &SchematicDocument, core: &CoreDocument) -> ShadowComparison {
    ShadowComparison {
        legacy_symbols: legacy.symbols.len(),
        core_symbols: core.sheets.values().map(|sheet| sheet.symbols.len()).sum(),
        legacy_edges: legacy.wire_segments.len(),
        core_paths: core
            .sheets
            .values()
            .map(|sheet| sheet.wire_paths.len())
            .sum(),
        core_edges: core
            .sheets
            .values()
            .flat_map(|sheet| sheet.wire_paths.values())
            .map(|path| path.edges.len())
            .sum(),
        legacy_junctions: legacy.junctions.len(),
        core_junctions: core
            .sheets
            .values()
            .flat_map(|sheet| sheet.nodes.values())
            .filter(|node| node.kind == tokito_schematic_core::NodeKind::Junction)
            .count(),
        legacy_net_names: legacy
            .wire_segments
            .iter()
            .filter_map(|wire| wire.net_name.clone())
            .chain(legacy.net_labels.iter().map(|label| label.name.clone()))
            .chain(legacy.power_symbols.iter().map(|power| power.name.clone()))
            .filter(|name| !name.trim().is_empty())
            .collect(),
        core_net_names: ConnectivitySnapshot::build(core)
            .nets
            .values()
            .filter_map(|net| net.name.clone())
            .collect(),
    }
}

/// Deterministic namespace for native-side single-pin terminal reroute ids.
const TERMINAL_REROUTE_NS: uuid::Uuid =
    uuid::Uuid::from_u128(0x0f0e_2c17_5a44_4d9b_9c31_7e6b_1a2d_3f40);

/// Rebuilds every single-pin pin→terminal wire incident to a moved symbol over
/// the stateless core `route()`, orthogonalizing it exactly like a multi-pin
/// net reroute. Pure: emits `PutWirePath` commands for the caller's batch, never
/// mutates. Scope is the moved symbols' incident paths only (plan §2.3).
fn reroute_single_pin_terminals(
    scratch: &CoreDocument,
    sheet_id: &SheetId,
    changed: &[tokito_schematic_core::SymbolId],
) -> Vec<Command> {
    use std::collections::BTreeSet;
    use tokito_schematic_core::{
        affected_wire_paths, build_obstacle_index, route, symbol_obstacle_id, Anchor, PinIdentity,
        RouteEndpoint, RouteRequest, SpatialIndex, WirePathId,
    };

    let Some(sheet) = scratch.sheets.get(sheet_id) else {
        return Vec::new();
    };
    let snapshot = ConnectivitySnapshot::build(scratch);
    let spacing = sheet.grid.spacing().max(1);
    let base_index = build_obstacle_index(sheet, spacing)
        .unwrap_or_else(|_| SpatialIndex::new(spacing).expect("positive bucket size"));

    let mut commands = Vec::new();
    let mut seen: BTreeSet<WirePathId> = BTreeSet::new();
    for &symbol in changed {
        for path_id in affected_wire_paths(scratch, symbol) {
            if !seen.insert(path_id) {
                continue;
            }
            let Some(path) = sheet.wire_paths.get(&path_id) else {
                continue;
            };
            let (Some(first), Some(last)) = (path.edge_order.first(), path.edge_order.last())
            else {
                continue;
            };
            let (Some(first_edge), Some(last_edge)) = (path.edges.get(first), path.edges.get(last))
            else {
                continue;
            };
            let start_ep = first_edge.start.clone();
            let end_ep = last_edge.end.clone();
            // Identify the pin end and the terminal (node) end. Pin↔pin and
            // node↔node paths are not single-pin-to-terminal wires.
            let (pin_ep, term_ep) = match (&start_ep.anchor, &end_ep.anchor) {
                (Anchor::Pin(_), Anchor::Junction(_) | Anchor::Free(_)) => (&start_ep, &end_ep),
                (Anchor::Junction(_) | Anchor::Free(_), Anchor::Pin(_)) => (&end_ep, &start_ep),
                _ => continue,
            };
            let Anchor::Pin(pin) = &pin_ep.anchor else {
                continue;
            };
            // Only reroute when the pin's net has exactly one pin (a true
            // pin→terminal net). Multi-pin nets are handled by `reroute_net`.
            let single_pin = snapshot
                .pin_nets
                .get(&PinIdentity {
                    symbol: pin.symbol_id,
                    key: pin.pin.clone(),
                })
                .and_then(|net| snapshot.nets.get(net))
                .is_some_and(|resolved| resolved.pins.len() == 1);
            if !single_pin {
                continue;
            }
            let Some(instance) = scratch.symbol(pin.symbol_id) else {
                continue;
            };
            let Some(pin_pos) = instance.absolute_pin_position(&pin.pin) else {
                continue;
            };
            let Some(core_pin) = instance.pins.get(&pin.pin) else {
                continue;
            };
            let exit = core_pin
                .orientation
                .transformed(instance.mirror, instance.rotation);
            let term_pos = term_ep.position;
            let mut index = base_index.clone();
            index.remove(symbol_obstacle_id(pin.symbol_id));
            let request = RouteRequest::new(
                RouteEndpoint::pin(pin_pos, exit),
                RouteEndpoint::free(term_pos),
                sheet.grid,
            );
            let points =
                route(request, &index).unwrap_or_else(|_| manual_terminal_l(pin_pos, term_pos));
            let new_path = build_terminal_path(
                path_id,
                path.logical_net,
                &points,
                pin_ep.anchor.clone(),
                term_ep.anchor.clone(),
            );
            commands.push(Command::PutWirePath {
                sheet: sheet_id.clone(),
                path: new_path,
            });
        }
    }
    commands
}

/// A supplied exit orientation yields a pin standoff; otherwise the endpoint is
/// a free grid point.
fn route_endpoint(
    point: tokito_schematic_core::Point,
    exit: Option<tokito_schematic_core::Orientation>,
) -> tokito_schematic_core::RouteEndpoint {
    match exit {
        Some(orientation) => tokito_schematic_core::RouteEndpoint::pin(point, orientation),
        None => tokito_schematic_core::RouteEndpoint::free(point),
    }
}

/// The id of a canonical symbol owning a pin sitting exactly at `point`, if any,
/// so its body can be dropped from the obstacle set while routing out of it.
fn symbol_owning_pin_at(
    sheet: &tokito_schematic_core::Sheet,
    point: tokito_schematic_core::Point,
) -> Option<tokito_schematic_core::SymbolId> {
    sheet.symbols.values().find_map(|symbol| {
        symbol
            .pin_order
            .iter()
            .any(|key| symbol.absolute_pin_position(key) == Some(point))
            .then_some(symbol.id)
    })
}

fn manual_terminal_l(
    a: tokito_schematic_core::Point,
    b: tokito_schematic_core::Point,
) -> Vec<tokito_schematic_core::Point> {
    use tokito_schematic_core::Point;
    if a.x == b.x || a.y == b.y {
        vec![a, b]
    } else {
        vec![a, Point::new(b.x, a.y), b]
    }
}

/// Builds a wire path from routed pin→terminal points, preserving the pin
/// anchor at the start and the terminal node anchor at the end; interior bends
/// become deterministic `Free` nodes that `PutWirePath` vivifies.
fn build_terminal_path(
    path_id: tokito_schematic_core::WirePathId,
    net: Option<NetId>,
    points: &[tokito_schematic_core::Point],
    pin_anchor: tokito_schematic_core::Anchor,
    terminal_anchor: tokito_schematic_core::Anchor,
) -> tokito_schematic_core::WirePath {
    use std::collections::BTreeMap;
    use tokito_schematic_core::{
        normalize, Anchor, NodeId, WireEdge, WireEdgeId, WireEndpoint, WirePath,
    };

    let normalized = normalize(points.to_vec());
    let last = normalized.len().saturating_sub(1);
    let mut endpoints: Vec<WireEndpoint> = Vec::with_capacity(normalized.len().max(2));
    for (i, point) in normalized.iter().enumerate() {
        let anchor = if i == 0 {
            pin_anchor.clone()
        } else if i == last {
            terminal_anchor.clone()
        } else {
            Anchor::Free(NodeId::new(uuid::Uuid::new_v5(
                &TERMINAL_REROUTE_NS,
                format!("bend:{path_id}:{i}:{}:{}", point.x, point.y).as_bytes(),
            )))
        };
        endpoints.push(WireEndpoint {
            position: *point,
            anchor,
        });
    }
    if endpoints.len() < 2 {
        endpoints = vec![
            WireEndpoint {
                position: normalized
                    .first()
                    .copied()
                    .unwrap_or(tokito_schematic_core::Point::ORIGIN),
                anchor: pin_anchor,
            },
            WireEndpoint {
                position: normalized
                    .last()
                    .copied()
                    .unwrap_or(tokito_schematic_core::Point::ORIGIN),
                anchor: terminal_anchor,
            },
        ];
    }

    let mut edges = BTreeMap::new();
    let mut edge_order = Vec::new();
    for window in endpoints.windows(2) {
        let start = window[0].clone();
        let end = window[1].clone();
        let edge_id = WireEdgeId::new(uuid::Uuid::new_v5(
            &TERMINAL_REROUTE_NS,
            format!(
                "edge:{path_id}:{}:{}:{}:{}",
                start.position.x, start.position.y, end.position.x, end.position.y
            )
            .as_bytes(),
        ));
        edges.insert(
            edge_id,
            WireEdge {
                id: edge_id,
                start,
                end,
            },
        );
        edge_order.push(edge_id);
    }
    WirePath {
        id: path_id,
        logical_net: net,
        edges,
        edge_order,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staircase_path(
        core: &mut EditorCore,
        sheet: &SheetId,
        base: u128,
        pts: [Point; 4],
    ) -> (WirePathId, Vec<WireEdgeId>) {
        use tokito_schematic_core::{Anchor, NodeId, WireEdge, WireEndpoint, WirePath};
        let id = |n: u128| uuid::Uuid::from_u128(base + n);
        let node = |n: u128, p: Point| WireEndpoint {
            position: p,
            anchor: Anchor::Free(NodeId::new(id(n))),
        };
        let mut edges = std::collections::BTreeMap::new();
        let mut order = Vec::new();
        for k in 0..3u128 {
            let e = WireEdgeId::new(id(10 + k));
            edges.insert(
                e,
                WireEdge {
                    id: e,
                    start: node(k, pts[k as usize]),
                    end: node(k + 1, pts[k as usize + 1]),
                },
            );
            order.push(e);
        }
        let path = WirePathId::new(id(20));
        core.execute(Command::PutWirePath {
            sheet: sheet.clone(),
            path: WirePath {
                id: path,
                logical_net: None,
                edges,
                edge_order: order.clone(),
            },
        })
        .unwrap();
        (path, order)
    }

    fn all_orthogonal(core: &EditorCore, sheet: &SheetId) -> bool {
        core.document().sheets[sheet]
            .wire_paths
            .values()
            .flat_map(|path| path.edges.values())
            .all(|edge| {
                edge.start.position.x == edge.end.position.x
                    || edge.start.position.y == edge.end.position.y
            })
    }

    fn junction_count(core: &EditorCore, sheet: &SheetId) -> usize {
        core.document().sheets[sheet]
            .nodes
            .values()
            .filter(|node| node.kind == tokito_schematic_core::NodeKind::Junction)
            .count()
    }

    fn middle_y(core: &EditorCore, sheet: &SheetId, path: WirePathId, edge: WireEdgeId) -> i64 {
        core.document().sheets[sheet].wire_paths[&path].edges[&edge]
            .start
            .position
            .y
    }

    #[test]
    fn segment_nudge_moves_one_edge_orthogonally_and_reverses() {
        // A valid single multi-edge path (the shape MoveWireEdge is defined for,
        // plan §4.4): nudge the middle horizontal edge; the move is orthogonal,
        // terminals are preserved, and it undoes/redoes byte-for-byte.
        let mut core = EditorCore::default();
        let sheet = core.document().sheets.keys().next().unwrap().clone();
        let (path, edges) = staircase_path(
            &mut core,
            &sheet,
            900,
            [
                Point::new(0, 0),
                Point::new(0, 40),
                Point::new(80, 40),
                Point::new(80, 80),
            ],
        );
        core.clear_history();
        let mid = edges[1];
        assert_eq!(middle_y(&core, &sheet, path, mid), 40);

        core.commit_wire_edge_move(&sheet, path, mid, Point::new(0, 200))
            .unwrap();
        assert!(all_orthogonal(&core, &sheet), "nudge stays orthogonal");
        assert_eq!(middle_y(&core, &sheet, path, mid), 200);

        core.undo().unwrap();
        assert_eq!(middle_y(&core, &sheet, path, mid), 40);
        core.redo().unwrap();
        assert_eq!(middle_y(&core, &sheet, path, mid), 200);
    }

    #[test]
    fn segment_nudge_across_foreign_copper_does_not_auto_connect() {
        // Binding ruling: nudging a segment so it crosses another net's copper is
        // a pure crossing — no junction, no connect (infer_junctions only bonds a
        // wire *endpoint* landing on an interior, never an edge crossing an edge).
        let mut core = EditorCore::default();
        let sheet = core.document().sheets.keys().next().unwrap().clone();
        let (path, edges) = staircase_path(
            &mut core,
            &sheet,
            1000,
            [
                Point::new(0, 0),
                Point::new(0, 40),
                Point::new(80, 40),
                Point::new(80, 80),
            ],
        );
        // A foreign VERTICAL wire at x=40; the nudged horizontal edge will pass
        // straight through it (a pure `+` crossing, no shared endpoint).
        let _foreign = staircase_path(
            &mut core,
            &sheet,
            2000,
            [
                Point::new(40, 100),
                Point::new(40, 160),
                Point::new(40, 240),
                Point::new(40, 300),
            ],
        );
        core.clear_history();
        assert_eq!(junction_count(&core, &sheet), 0);

        core.commit_wire_edge_move(&sheet, path, edges[1], Point::new(0, 200))
            .unwrap();
        assert!(all_orthogonal(&core, &sheet));
        assert_eq!(
            junction_count(&core, &sheet),
            0,
            "an edge crossing foreign copper must never auto-connect"
        );
    }

    #[test]
    fn commit_undo_redo_owns_canonical_document() {
        let mut runtime = EditorCore::default();
        let mut staged = SchematicDocument::empty();
        staged.sheets[0].name = "Changed".into();

        runtime.commit_v2(&staged).unwrap();
        assert_eq!(runtime.export_v2().unwrap().sheets[0].name, "Changed");
        runtime.undo().unwrap();
        assert_ne!(runtime.export_v2().unwrap().sheets[0].name, "Changed");
        runtime.redo().unwrap();
        assert_eq!(runtime.export_v2().unwrap().sheets[0].name, "Changed");
    }
}
