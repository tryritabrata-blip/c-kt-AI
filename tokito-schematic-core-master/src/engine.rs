//! Geometry-authority orchestration built on the stateless [`route`] core.
//!
//! Everything here is pure and read-only over a borrowed [`CoreDocument`]:
//! the preview projection ([`preview_move`]) never mutates, and the commit
//! helpers ([`reroute_net`], [`simplify_wire_paths`], [`infer_junctions`])
//! only *emit* [`Command`]s for the caller to run through the validating
//! command engine. Connectivity is derived from anchors, never from where
//! copper currently overlaps (plan §2.4).

use std::collections::{BTreeMap, BTreeSet};

use uuid::Uuid;

use crate::{
    route, Anchor, Command, Coord, CoreDocument, NetId, NodeId, NodeKind, Orientation, PinAnchor,
    PinIdentity, Point, PreviewState, Rect, RouteEndpoint, RouteRequest, Sheet, SheetId,
    SpatialIndex, SymbolId, SymbolInstance, TopologyNode, Vector, WireEdge, WireEdgeId,
    WireEndpoint, WirePath, WirePathId,
};

/// Deterministic namespace for engine-generated topology ids.
const ENGINE_NS: Uuid = Uuid::from_u128(0x6b2f_1d84_9c3a_4e57_8f10_2a6b_5c4d_3e2f);

fn v5(parts: &str) -> Uuid {
    Uuid::new_v5(&ENGINE_NS, parts.as_bytes())
}

/// Stable obstacle id for a symbol body, so index sync is per-symbol (§4.9).
pub fn symbol_obstacle_id(id: SymbolId) -> crate::ObstacleId {
    crate::ObstacleId(id.0)
}

/// Builds the routing obstacle set for a sheet from symbol body rects (§4.1).
/// The core derives its own obstacles; native never has to supply them.
pub fn build_obstacle_index(
    sheet: &Sheet,
    bucket_size: Coord,
) -> Result<SpatialIndex, crate::RouteError> {
    let mut index = SpatialIndex::new(bucket_size)?;
    for symbol in sheet.symbols.values() {
        if let Some(rect) = symbol.absolute_body_rect() {
            index.insert(symbol_obstacle_id(symbol.id), rect)?;
        }
    }
    Ok(index)
}

/// Incrementally syncs one symbol's obstacle rect (insert/remove that symbol's
/// rect only, never a full rebuild — plan §4.9). O(covered buckets), not O(n).
pub fn sync_symbol_obstacle(
    index: &mut SpatialIndex,
    symbol: &SymbolInstance,
) -> Result<(), crate::RouteError> {
    match symbol.absolute_body_rect() {
        Some(rect) => index.insert(symbol_obstacle_id(symbol.id), rect),
        None => {
            index.remove(symbol_obstacle_id(symbol.id));
            Ok(())
        }
    }
}

/// The exact wire paths a symbol move touches (plan §4.8): every path with an
/// endpoint anchored to one of the symbol's pins. Keeps reroute/simplify scoped
/// so a move never reaches a whole net wholesale (plan §2.3).
pub fn affected_wire_paths(document: &CoreDocument, symbol: SymbolId) -> Vec<WirePathId> {
    let mut result = Vec::new();
    for sheet in document.sheets.values() {
        for (path_id, path) in &sheet.wire_paths {
            let touches = path.edges.values().any(|edge| {
                endpoint_on_symbol(&edge.start, symbol) || endpoint_on_symbol(&edge.end, symbol)
            });
            if touches {
                result.push(*path_id);
            }
        }
    }
    result
}

fn endpoint_on_symbol(endpoint: &WireEndpoint, symbol: SymbolId) -> bool {
    matches!(&endpoint.anchor, Anchor::Pin(pin) if pin.symbol_id == symbol)
}

/// Ordered polyline endpoints of a continuous path, following `edge_order`.
fn path_endpoints(path: &WirePath) -> Vec<WireEndpoint> {
    let mut points = Vec::new();
    for (index, edge_id) in path.edge_order.iter().enumerate() {
        let Some(edge) = path.edges.get(edge_id) else {
            continue;
        };
        if index == 0 {
            points.push(edge.start.clone());
        }
        points.push(edge.end.clone());
    }
    points
}

// ---------------------------------------------------------------------------
// Preview (plan §4.2) — cheap, borrowing, zero mutation.
// ---------------------------------------------------------------------------

/// Rubber-bands attached wire endpoints for the duration of a gesture. Cheap,
/// borrows `document`, clones nothing, validates nothing, mutates nothing
/// (plan §2.2, §2.7). Fidelity target is "orthogonal and legible" per the
/// decision gateway, not the final committed route (the settle-jump is by
/// design, plan §8).
pub fn preview_move(
    document: &CoreDocument,
    moves: &[(SymbolId, Point)],
    index: &SpatialIndex,
) -> PreviewState {
    let mut state = PreviewState::default();
    let mut deltas: BTreeMap<SymbolId, Vector> = BTreeMap::new();
    for (symbol, to) in moves {
        if let Some(instance) = document.symbol(*symbol) {
            deltas.insert(
                *symbol,
                Vector::new(to.x - instance.position.x, to.y - instance.position.y),
            );
            state.symbol_positions.insert(*symbol, *to);
        }
    }

    for sheet in document.sheets.values() {
        for (path_id, path) in &sheet.wire_paths {
            let endpoints = path_endpoints(path);
            if endpoints.len() < 2 {
                continue;
            }
            // Per-vertex translation: only pin endpoints on a moved symbol move.
            let vertex_delta = |endpoint: &WireEndpoint| -> Option<Vector> {
                if let Anchor::Pin(pin) = &endpoint.anchor {
                    deltas.get(&pin.symbol_id).copied()
                } else {
                    None
                }
            };
            let first_delta = vertex_delta(&endpoints[0]);
            let last_delta = vertex_delta(&endpoints[endpoints.len() - 1]);
            let interior_moves = endpoints[1..endpoints.len() - 1]
                .iter()
                .any(|endpoint| vertex_delta(endpoint).is_some());
            if first_delta.is_none() && last_delta.is_none() && !interior_moves {
                continue; // path untouched by this move
            }

            let points: Vec<Point> = endpoints.iter().map(|e| e.position).collect();
            // Pure-translate when both ends co-move by the same delta (§4.3).
            let preview = match (first_delta, last_delta) {
                (Some(a), Some(b)) if a == b => {
                    points.iter().map(|p| translate(*p, a)).collect::<Vec<_>>()
                }
                _ => {
                    let moved: Vec<Point> = endpoints
                        .iter()
                        .map(|endpoint| match vertex_delta(endpoint) {
                            Some(delta) => translate(endpoint.position, delta),
                            None => endpoint.position,
                        })
                        .collect();
                    orthogonal_rubber_band(&moved, index)
                }
            };
            state.routes.insert(*path_id, crate::normalize(preview));
        }
    }
    state
}

fn translate(point: Point, delta: Vector) -> Point {
    Point::new(
        point.x.saturating_add(delta.dx),
        point.y.saturating_add(delta.dy),
    )
}

/// Reconnects a moved polyline with orthogonal L-bends, choosing a bend that
/// avoids obstacles when possible (keeps the preview legible).
fn orthogonal_rubber_band(points: &[Point], index: &SpatialIndex) -> Vec<Point> {
    let mut result: Vec<Point> = Vec::new();
    for (i, &point) in points.iter().enumerate() {
        if i == 0 {
            result.push(point);
            continue;
        }
        let previous = *result.last().expect("non-empty");
        if previous.x == point.x || previous.y == point.y {
            result.push(point);
            continue;
        }
        let bend_h = Point::new(point.x, previous.y);
        let bend_v = Point::new(previous.x, point.y);
        let bend = if segment_clear(index, previous, bend_h) && segment_clear(index, bend_h, point)
        {
            bend_h
        } else if segment_clear(index, previous, bend_v) && segment_clear(index, bend_v, point) {
            bend_v
        } else {
            bend_h
        };
        result.push(bend);
        result.push(point);
    }
    result
}

fn segment_clear(index: &SpatialIndex, a: Point, b: Point) -> bool {
    match index.query(Rect::new(a, b)) {
        Ok(hits) => hits.is_empty(),
        Err(_) => true,
    }
}

// ---------------------------------------------------------------------------
// Junction inference (plan §4.5).
// ---------------------------------------------------------------------------

/// Reconciles junction dots against current geometry (plan §4.5). Emits
/// `AddJunction` exactly where a wire endpoint lands on another wire's interior
/// (a T), and `RemoveJunction` for any stale inferred dot that is no longer a T
/// and is not structurally wired in (so a changed layout never accumulates dead
/// dots — this is what keeps repeated drags idempotent). A pure `+` crossing,
/// where neither wire terminates at the crossing, yields nothing. Junctions
/// referenced by a wire endpoint anchor are structural and never removed here.
pub fn infer_junctions(document: &CoreDocument, sheet_id: &SheetId) -> Vec<Command> {
    let Some(sheet) = document.sheets.get(sheet_id) else {
        return Vec::new();
    };
    let mut segments: Vec<(Point, Point)> = Vec::new();
    let mut terminals: BTreeSet<Point> = BTreeSet::new();
    let mut anchored_nodes: BTreeSet<NodeId> = BTreeSet::new();
    for path in sheet.wire_paths.values() {
        // Endpoint degree within the path: bend corners and collinear chain
        // nodes are shared by two edges (degree 2) and are passage, not wire
        // termination. Only a path's true ends (degree 1) may form a T —
        // a rerouted path stepping ACROSS foreign copper must never weld the
        // nets just because a chain node landed on it (§2.4, tokito#318).
        let mut degree: BTreeMap<Point, usize> = BTreeMap::new();
        for edge in path.edges.values() {
            segments.push((edge.start.position, edge.end.position));
            *degree.entry(edge.start.position).or_default() += 1;
            *degree.entry(edge.end.position).or_default() += 1;
            for endpoint in [&edge.start, &edge.end] {
                if let Anchor::Junction(id) | Anchor::Free(id) = &endpoint.anchor {
                    anchored_nodes.insert(*id);
                }
            }
        }
        terminals.extend(
            degree
                .into_iter()
                .filter(|(_, count)| *count == 1)
                .map(|(point, _)| point),
        );
    }

    let is_tee = |point: Point| {
        segments.iter().any(|&(start, end)| {
            point != start && point != end && point.is_on_orthogonal_segment(start, end)
        })
    };

    let existing: BTreeSet<Point> = sheet
        .nodes
        .values()
        .filter(|node| node.kind == NodeKind::Junction)
        .map(|node| node.position)
        .collect();

    let mut commands = Vec::new();
    // Cull stale inferred dots: junctions that no wire anchors to and that are
    // no longer sitting on a T.
    for node in sheet.nodes.values() {
        if node.kind != NodeKind::Junction {
            continue;
        }
        if anchored_nodes.contains(&node.id) {
            continue; // structural junction — leave it alone
        }
        if !is_tee(node.position) {
            commands.push(Command::RemoveJunction {
                sheet: sheet_id.clone(),
                junction: node.id,
            });
        }
    }
    // Add dots for freshly formed Ts.
    for point in terminals {
        if existing.contains(&point) {
            continue;
        }
        if is_tee(point) {
            let id = NodeId::new(v5(&format!("junction:{sheet_id}:{}:{}", point.x, point.y)));
            commands.push(Command::AddJunction {
                sheet: sheet_id.clone(),
                junction: TopologyNode {
                    id,
                    kind: NodeKind::Junction,
                    position: point,
                },
            });
        }
    }
    commands
}

// ---------------------------------------------------------------------------
// Simplify (plan §4.6) — reuses the router's `normalize` rule.
// ---------------------------------------------------------------------------

/// Collapses redundant colinear bends left behind by a commit, preserving pin
/// and junction anchors (only plain Free bend vertices are removed). Emits a
/// `PutWirePath` per changed path. Runs only at commit, never mid-gesture
/// (plan §2.2, §4.6).
pub fn simplify_wire_paths(document: &CoreDocument, sheet_id: &SheetId) -> Vec<Command> {
    let Some(sheet) = document.sheets.get(sheet_id) else {
        return Vec::new();
    };
    let mut commands = Vec::new();
    for (path_id, path) in &sheet.wire_paths {
        let endpoints = path_endpoints(path);
        if endpoints.len() < 3 {
            continue;
        }
        let mut kept: Vec<WireEndpoint> = Vec::with_capacity(endpoints.len());
        kept.push(endpoints[0].clone());
        for i in 1..endpoints.len() - 1 {
            let previous = kept.last().expect("non-empty").position;
            let current = &endpoints[i];
            let next = endpoints[i + 1].position;
            let colinear = (previous.x == current.position.x && current.position.x == next.x)
                || (previous.y == current.position.y && current.position.y == next.y);
            let removable = colinear && matches!(current.anchor, Anchor::Free(_));
            if !removable {
                kept.push(current.clone());
            }
        }
        kept.push(endpoints[endpoints.len() - 1].clone());
        if kept.len() == endpoints.len() {
            continue;
        }
        commands.push(Command::PutWirePath {
            sheet: sheet_id.clone(),
            path: rebuild_path(*path_id, path.logical_net, &kept),
        });
    }
    commands
}

/// Rebuilds a path from an ordered endpoint list with deterministic edge ids.
fn rebuild_path(path_id: WirePathId, net: Option<NetId>, endpoints: &[WireEndpoint]) -> WirePath {
    let mut edges = BTreeMap::new();
    let mut edge_order = Vec::new();
    for window in endpoints.windows(2) {
        let start = window[0].clone();
        let end = window[1].clone();
        let edge_id = WireEdgeId::new(v5(&format!(
            "edge:{path_id}:{}:{}:{}:{}",
            start.position.x, start.position.y, end.position.x, end.position.y
        )));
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

// ---------------------------------------------------------------------------
// Net reroute (plan §4.7) — MST hops over the stateless router.
// ---------------------------------------------------------------------------

/// Re-routes a whole net as pairwise MST hops over the stateless [`route`],
/// never a median trunk through symbol bodies (plan §4.7). Emits the removals
/// of the net's old paths followed by fresh `PutWirePath`s. Deterministic:
/// identical input yields byte-identical commands.
pub fn reroute_net(document: &CoreDocument, net: NetId) -> Vec<Command> {
    let snapshot = crate::ConnectivitySnapshot::build(document);
    let Some(resolved) = snapshot
        .nets
        .values()
        .find(|candidate| candidate.id == net || candidate.logical_members.contains(&net))
    else {
        return Vec::new();
    };

    // Resolve pins to (identity, position, exit) on a single sheet.
    let mut pins: Vec<(PinIdentity, Point, Orientation)> = Vec::new();
    let mut sheet_id: Option<SheetId> = resolved.paths.iter().next().map(|(s, _)| s.clone());
    for identity in &resolved.pins {
        let Some(instance) = document.symbol(identity.symbol) else {
            continue;
        };
        let Some(position) = instance.absolute_pin_position(&identity.key) else {
            continue;
        };
        let Some(pin) = instance.pins.get(&identity.key) else {
            continue;
        };
        let exit = pin
            .orientation
            .transformed(instance.mirror, instance.rotation);
        if sheet_id.is_none() {
            sheet_id = document.sheet_id_of_symbol(identity.symbol).cloned();
        }
        pins.push((identity.clone(), position, exit));
    }
    let Some(sheet_id) = sheet_id else {
        return Vec::new();
    };
    let Some(sheet) = document.sheets.get(&sheet_id) else {
        return Vec::new();
    };

    let mut commands = Vec::new();
    // Remove the net's existing paths, pin-anchor-scoped to this net only.
    for (path_sheet, path_id) in &resolved.paths {
        commands.push(Command::RemoveWirePath {
            sheet: path_sheet.clone(),
            path: *path_id,
        });
    }
    if pins.len() < 2 {
        return commands;
    }
    // Stable pin order for deterministic MST + ids.
    pins.sort_by(|a, b| a.0.cmp(&b.0));

    let spacing = sheet.grid.spacing();
    let base_index = build_obstacle_index(sheet, spacing.max(1))
        .unwrap_or_else(|_| SpatialIndex::new(spacing.max(1)).expect("positive bucket size"));

    let net_field = document.logical_nets.contains_key(&net).then_some(net);
    for (a, b) in minimum_spanning_hops(&pins) {
        let (id_a, pos_a, exit_a) = &pins[a];
        let (id_b, pos_b, exit_b) = &pins[b];
        // Exclude the two endpoint bodies so the wire may leave/enter them.
        let mut index = base_index.clone();
        index.remove(symbol_obstacle_id(id_a.symbol));
        index.remove(symbol_obstacle_id(id_b.symbol));

        let request = RouteRequest::new(
            RouteEndpoint::pin(*pos_a, *exit_a),
            RouteEndpoint::pin(*pos_b, *exit_b),
            sheet.grid,
        );
        let points = route(request, &index).unwrap_or_else(|_| manual_l(*pos_a, *pos_b));

        let path_id = WirePathId::new(v5(&format!(
            "path:{net}:{}:{}:{}:{}",
            id_a.symbol, id_a.key, id_b.symbol, id_b.key
        )));
        let start_anchor = Anchor::Pin(PinAnchor {
            symbol_id: id_a.symbol,
            pin: id_a.key.clone(),
            legacy: None,
        });
        let end_anchor = Anchor::Pin(PinAnchor {
            symbol_id: id_b.symbol,
            pin: id_b.key.clone(),
            legacy: None,
        });
        let path = routed_path(path_id, net_field, &points, start_anchor, end_anchor);
        commands.push(Command::PutWirePath {
            sheet: sheet_id.clone(),
            path,
        });
    }
    commands
}

fn manual_l(a: Point, b: Point) -> Vec<Point> {
    if a.x == b.x || a.y == b.y {
        crate::normalize(vec![a, b])
    } else {
        vec![a, Point::new(b.x, a.y), b]
    }
}

/// Builds a wire path from routed points. Terminal anchors are the two pins;
/// interior bend vertices become Free anchors that `PutWirePath` vivifies.
fn routed_path(
    path_id: WirePathId,
    net: Option<NetId>,
    points: &[Point],
    start_anchor: Anchor,
    end_anchor: Anchor,
) -> WirePath {
    let normalized = crate::normalize(points.to_vec());
    let last = normalized.len().saturating_sub(1);
    let mut endpoints: Vec<WireEndpoint> = Vec::with_capacity(normalized.len());
    for (i, point) in normalized.iter().enumerate() {
        let anchor = if i == 0 {
            start_anchor.clone()
        } else if i == last {
            end_anchor.clone()
        } else {
            Anchor::Free(NodeId::new(v5(&format!(
                "bend:{path_id}:{i}:{}:{}",
                point.x, point.y
            ))))
        };
        endpoints.push(WireEndpoint {
            position: *point,
            anchor,
        });
    }
    if endpoints.len() < 2 {
        // Degenerate (coincident pins): keep a valid one-edge path anyway.
        endpoints = vec![
            WireEndpoint {
                position: normalized.first().copied().unwrap_or(Point::ORIGIN),
                anchor: start_anchor,
            },
            WireEndpoint {
                position: normalized.last().copied().unwrap_or(Point::ORIGIN),
                anchor: end_anchor,
            },
        ];
    }
    rebuild_path(path_id, net, &endpoints)
}

/// Prim's MST over pin positions using Manhattan distance; returns index pairs.
fn minimum_spanning_hops(pins: &[(PinIdentity, Point, Orientation)]) -> Vec<(usize, usize)> {
    let count = pins.len();
    if count < 2 {
        return Vec::new();
    }
    let mut in_tree = vec![false; count];
    let mut hops = Vec::with_capacity(count - 1);
    in_tree[0] = true;
    for _ in 1..count {
        let mut best: Option<(u64, usize, usize)> = None;
        for i in 0..count {
            if !in_tree[i] {
                continue;
            }
            for j in 0..count {
                if in_tree[j] {
                    continue;
                }
                let distance = manhattan(pins[i].1, pins[j].1);
                let candidate = (distance, i.min(j), i.max(j));
                if best.is_none_or(|current| candidate < current) {
                    best = Some(candidate);
                }
            }
        }
        let Some((_, from, to)) = best else { break };
        let outside = if in_tree[from] { to } else { from };
        in_tree[outside] = true;
        hops.push((from, to));
    }
    hops
}

fn manhattan(a: Point, b: Point) -> u64 {
    a.x.abs_diff(b.x).saturating_add(a.y.abs_diff(b.y))
}
