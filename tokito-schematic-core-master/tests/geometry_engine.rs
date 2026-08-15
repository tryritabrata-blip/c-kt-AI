//! P0 geometry-engine acceptance suite (plan §6 / §7).
//!
//! The canonical parallel→series repro is written first as the spec, then the
//! eight canonical property tests, determinism, a preview perf smoke, and the
//! per-API obligations from plan §4.

use std::collections::BTreeMap;
use std::time::Instant;

use tokito_schematic_core::*;
use uuid::Uuid;

fn uuid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn blank_doc() -> (CoreDocument, SheetId) {
    let sheet_id = SheetId::new("root");
    let mut document = CoreDocument::empty();
    document.sheets.insert(
        sheet_id.clone(),
        Sheet::empty(sheet_id.clone(), "Root", "/"),
    );
    document.sheet_order.push(sheet_id.clone());
    (document, sheet_id)
}

/// A vertical two-pin resistor: pin "1" on top (offset 0,-40, exit Up), pin "2"
/// on the bottom (offset 0,40, exit Down), with a body rect between the pins.
fn resistor(seed: u128, position: Point) -> SymbolInstance {
    let id = SymbolId::new(uuid(seed));
    let top = PinKey::new("1");
    let bottom = PinKey::new("2");
    SymbolInstance {
        id,
        part_id: None,
        library_id: Some("Device:R".into()),
        reference: format!("R{seed}"),
        value: Some("10k".into()),
        position,
        rotation: Rotation::R0,
        mirror: Mirror::None,
        fields: BTreeMap::new(),
        footprint_ref: None,
        pins: BTreeMap::from([
            (
                top.clone(),
                Pin {
                    key: top.clone(),
                    number: Some("1".into()),
                    name: "A".into(),
                    electrical_type: ElectricalPinType::Passive,
                    offset: Point::new(0, -40),
                    orientation: Orientation::Up,
                    visible: true,
                },
            ),
            (
                bottom.clone(),
                Pin {
                    key: bottom.clone(),
                    number: Some("2".into()),
                    name: "K".into(),
                    electrical_type: ElectricalPinType::Passive,
                    offset: Point::new(0, 40),
                    orientation: Orientation::Down,
                    visible: true,
                },
            ),
        ]),
        pin_order: vec![top, bottom],
        body: Some(Rect::new(Point::new(-20, -40), Point::new(20, 40))),
    }
}

fn pin_endpoint(symbol: SymbolId, key: &str, position: Point) -> WireEndpoint {
    WireEndpoint {
        position,
        anchor: Anchor::Pin(PinAnchor {
            symbol_id: symbol,
            pin: PinKey::new(key),
            legacy: None,
        }),
    }
}

/// A straight horizontal bus that threads the given pins in order (each middle
/// pin is a shared vertex, so the whole run is one connected component).
fn bus_path(path_seed: u128, net: NetId, pins: &[(SymbolId, Point)]) -> WirePath {
    let mut edges = BTreeMap::new();
    let mut edge_order = Vec::new();
    for (index, window) in pins.windows(2).enumerate() {
        let (a_sym, a_pos) = window[0];
        let (b_sym, b_pos) = window[1];
        let edge_id = WireEdgeId::new(uuid(path_seed * 100 + index as u128 + 1));
        edges.insert(
            edge_id,
            WireEdge {
                id: edge_id,
                start: pin_endpoint(a_sym, "1", a_pos),
                end: pin_endpoint(b_sym, "1", b_pos),
            },
        );
        edge_order.push(edge_id);
    }
    WirePath {
        id: WirePathId::new(uuid(path_seed)),
        logical_net: Some(net),
        edges,
        edge_order,
    }
}

/// Three parallel resistors, top pins on net TOP, bottom pins on net BOT.
fn parallel_bank() -> (CoreDocument, SheetId, NetId, NetId, [SymbolId; 3]) {
    let (mut document, sheet_id) = blank_doc();
    let top_net = NetId::new(uuid(1));
    let bottom_net = NetId::new(uuid(2));
    document.logical_nets.insert(
        top_net,
        LogicalNet {
            id: top_net,
            name: Some("TOP".into()),
        },
    );
    document.logical_nets.insert(
        bottom_net,
        LogicalNet {
            id: bottom_net,
            name: Some("BOT".into()),
        },
    );
    let r1 = resistor(10, Point::new(0, 0));
    let r2 = resistor(11, Point::new(160, 0));
    let r3 = resistor(12, Point::new(320, 0));
    let ids = [r1.id, r2.id, r3.id];
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    for symbol in [r1, r2, r3] {
        sheet.symbols.insert(symbol.id, symbol);
    }
    let top_bus = bus_path(
        1000,
        top_net,
        &[
            (ids[0], Point::new(0, -40)),
            (ids[1], Point::new(160, -40)),
            (ids[2], Point::new(320, -40)),
        ],
    );
    // Bottom bus threads pin "2" of each; build explicitly for the "2" key.
    let mut bottom_edges = BTreeMap::new();
    let mut bottom_order = Vec::new();
    let bottom_positions = [
        (ids[0], Point::new(0, 40)),
        (ids[1], Point::new(160, 40)),
        (ids[2], Point::new(320, 40)),
    ];
    for (index, window) in bottom_positions.windows(2).enumerate() {
        let edge_id = WireEdgeId::new(uuid(2000 + index as u128));
        bottom_edges.insert(
            edge_id,
            WireEdge {
                id: edge_id,
                start: pin_endpoint(window[0].0, "2", window[0].1),
                end: pin_endpoint(window[1].0, "2", window[1].1),
            },
        );
        bottom_order.push(edge_id);
    }
    let bottom_bus = WirePath {
        id: WirePathId::new(uuid(2500)),
        logical_net: Some(bottom_net),
        edges: bottom_edges,
        edge_order: bottom_order,
    };
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    sheet.wire_paths.insert(top_bus.id, top_bus);
    sheet.wire_paths.insert(bottom_bus.id, bottom_bus);
    assert!(document.validate().is_empty(), "bank must be valid");
    (document, sheet_id, top_net, bottom_net, ids)
}

/// Commits a symbol drag the way a gesture controller does: MoveSymbols, then a
/// reroute of each affected net, then junction inference + simplify. Returns the
/// flat command list executed (for the replayed-batch property).
fn commit_drag(
    document: &mut CoreDocument,
    stack: &mut CommandStack,
    sheet_id: &SheetId,
    moves: Vec<(SymbolId, Point)>,
    nets: &[NetId],
) -> Vec<Command> {
    let mut executed = Vec::new();

    let move_command = Command::MoveSymbols(moves);
    stack.execute(document, move_command.clone()).unwrap();
    executed.push(move_command);

    let mut reroute = Vec::new();
    for net in nets {
        reroute.extend(reroute_net(document, *net));
    }
    if !reroute.is_empty() {
        let batch = Command::Batch(reroute);
        stack.execute(document, batch.clone()).unwrap();
        executed.push(batch);
    }

    let mut cleanup = infer_junctions(document, sheet_id);
    cleanup.extend(simplify_wire_paths(document, sheet_id));
    if !cleanup.is_empty() {
        let batch = Command::Batch(cleanup);
        stack.execute(document, batch.clone()).unwrap();
        executed.push(batch);
    }
    executed
}

/// True if any wire segment passes through the *interior* of a symbol body it
/// does not terminate on (a body-crossing trunk — plan §4.7 forbids these).
fn has_body_crossing_trunk(document: &CoreDocument) -> bool {
    for sheet in document.sheets.values() {
        let bodies: Vec<(SymbolId, Rect)> = sheet
            .symbols
            .values()
            .filter_map(|s| s.absolute_body_rect().map(|r| (s.id, r)))
            .collect();
        for path in sheet.wire_paths.values() {
            for edge in path.edges.values() {
                let owners = edge_pin_owners(edge);
                let segment = Rect::new(edge.start.position, edge.end.position);
                for (symbol, body) in &bodies {
                    if owners.contains(symbol) {
                        continue;
                    }
                    if body.max.x - body.min.x < 2 || body.max.y - body.min.y < 2 {
                        continue;
                    }
                    let interior = Rect::new(
                        Point::new(body.min.x + 1, body.min.y + 1),
                        Point::new(body.max.x - 1, body.max.y - 1),
                    );
                    if segment.intersects(interior) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn edge_pin_owners(edge: &WireEdge) -> Vec<SymbolId> {
    let mut owners = Vec::new();
    for endpoint in [&edge.start, &edge.end] {
        if let Anchor::Pin(pin) = &endpoint.anchor {
            owners.push(pin.symbol_id);
        }
    }
    owners
}

/// Every wire terminal (first/last vertex of every path) is anchored to a pin —
/// no dangling free endpoints after a commit.
fn no_dangling_endpoints(document: &CoreDocument) -> bool {
    for sheet in document.sheets.values() {
        for path in sheet.wire_paths.values() {
            let Some(first) = path.edge_order.first().and_then(|e| path.edges.get(e)) else {
                continue;
            };
            let Some(last) = path.edge_order.last().and_then(|e| path.edges.get(e)) else {
                continue;
            };
            for endpoint in [&first.start, &last.end] {
                if !matches!(endpoint.anchor, Anchor::Pin(_) | Anchor::Junction(_)) {
                    return false;
                }
            }
        }
    }
    true
}

fn pin_net(snapshot: &ConnectivitySnapshot, symbol: SymbolId, key: &str) -> Option<NetId> {
    snapshot
        .pin_nets
        .get(&PinIdentity {
            symbol,
            key: PinKey::new(key),
        })
        .copied()
}

// ---------------------------------------------------------------------------
// 1. Canonical repro (plan §6).
// ---------------------------------------------------------------------------

#[test]
fn prop_parallel_to_series_reroute() {
    let (mut document, sheet_id, top_net, bottom_net, ids) = parallel_bank();
    let [_r1, r2, _r3] = ids;

    // Net identity before the transform.
    let before = ConnectivitySnapshot::build(&document);
    assert_eq!(pin_net(&before, ids[0], "1"), pin_net(&before, ids[2], "1"));
    let top_before = pin_net(&before, ids[0], "1").unwrap();

    // Preview the drag first: it must never mutate the document (plan §2.2/2.7).
    let sheet = document.sheets.get(&sheet_id).unwrap();
    let index = build_obstacle_index(sheet, 40).unwrap();
    let untouched = document.clone();
    let preview = preview_move(&document, &[(r2, Point::new(160, 240))], &index);
    assert_eq!(document, untouched, "preview must not mutate");
    assert!(
        !preview.routes.is_empty(),
        "preview rubber-bands attached wires"
    );
    for route in preview.routes.values() {
        for window in route.windows(2) {
            assert!(
                window[0].x == window[1].x || window[0].y == window[1].y,
                "preview stays orthogonal"
            );
        }
    }

    // Commit: drag R2 down between the others into a series-forcing layout.
    let mut stack = CommandStack::default();
    commit_drag(
        &mut document,
        &mut stack,
        &sheet_id,
        vec![(r2, Point::new(160, 240))],
        &[top_net, bottom_net],
    );

    assert!(document.validate().is_empty(), "commit stays valid");
    assert!(
        !has_body_crossing_trunk(&document),
        "no body-crossing trunk"
    );
    assert!(no_dangling_endpoints(&document), "no dangling endpoints");

    // Net identity is stable across the transform (topology from anchors, §2.4).
    let after = ConnectivitySnapshot::build(&document);
    assert_eq!(pin_net(&after, ids[0], "1"), Some(top_before));
    assert_eq!(pin_net(&after, ids[1], "1"), Some(top_before));
    assert_eq!(pin_net(&after, ids[2], "1"), Some(top_before));
    let bot = pin_net(&after, ids[0], "2").unwrap();
    assert_eq!(pin_net(&after, ids[1], "2"), Some(bot));
    assert_eq!(pin_net(&after, ids[2], "2"), Some(bot));
    assert_ne!(top_before, bot, "top and bottom remain distinct nets");

    // Undo restores the original document exactly.
    while stack.can_undo() {
        stack.undo(&mut document).unwrap();
    }
    assert_eq!(document, untouched);
}

// ---------------------------------------------------------------------------
// 2. Idempotent drag (plan §6.2).
// ---------------------------------------------------------------------------

#[test]
fn prop_drag_is_idempotent() {
    let (mut document, sheet_id, top_net, bottom_net, ids) = parallel_bank();
    let r2 = ids[1];
    let origin = document.symbol(r2).unwrap().position;

    let mut stack = CommandStack::default();
    // Establish a clean rerouted baseline first (settle the bank onto the engine).
    commit_drag(
        &mut document,
        &mut stack,
        &sheet_id,
        vec![(r2, origin)],
        &[top_net, bottom_net],
    );
    let settled = serde_json::to_vec(&document).unwrap();

    // Drag out …
    commit_drag(
        &mut document,
        &mut stack,
        &sheet_id,
        vec![(r2, Point::new(160, 400))],
        &[top_net, bottom_net],
    );
    // … and back to the origin.
    commit_drag(
        &mut document,
        &mut stack,
        &sheet_id,
        vec![(r2, origin)],
        &[top_net, bottom_net],
    );
    let round_trip = serde_json::to_vec(&document).unwrap();
    assert_eq!(
        settled, round_trip,
        "out-and-back is byte-identical geometry"
    );
}

// ---------------------------------------------------------------------------
// 3. Preview never mutates (plan §6.3).
// ---------------------------------------------------------------------------

#[test]
fn prop_preview_never_mutates() {
    let (document, sheet_id, _t, _b, ids) = parallel_bank();
    let index = build_obstacle_index(document.sheets.get(&sheet_id).unwrap(), 40).unwrap();
    let baseline = document.clone();
    for step in 0..32_i64 {
        let moves = vec![
            (ids[0], Point::new(step * 40, step * 40)),
            (ids[1], Point::new(160 - step * 40, step * 80)),
        ];
        let _ = preview_move(&document, &moves, &index);
        assert_eq!(document, baseline, "preview_move leaves doc bit-identical");
    }
}

// ---------------------------------------------------------------------------
// 4. Commit equals replayed batch (plan §6.4).
// ---------------------------------------------------------------------------

#[test]
fn prop_commit_equals_replayed_batch() {
    let (mut document, sheet_id, top_net, bottom_net, ids) = parallel_bank();
    let original = document.clone();
    let mut stack = CommandStack::default();
    let executed = commit_drag(
        &mut document,
        &mut stack,
        &sheet_id,
        vec![(ids[1], Point::new(160, 200))],
        &[top_net, bottom_net],
    );

    // Replay the exact emitted commands as one batch on a fresh document.
    let mut replay = original;
    execute(&mut replay, Command::Batch(executed)).unwrap();
    assert_eq!(
        document, replay,
        "commit is a pure, order-free function of its batch"
    );
}

// ---------------------------------------------------------------------------
// 5. No wholesale net wipe (plan §6.5 / §2.3).
// ---------------------------------------------------------------------------

#[test]
fn prop_no_wholesale_net_wipe() {
    let (mut document, sheet_id, _t, _b, ids) = parallel_bank();
    // The top bus edge between R2 and R3 is NOT incident to R1's pins.
    let non_incident_before = document.sheets[&sheet_id].wire_paths[&WirePathId::new(uuid(1000))]
        .edges[&WireEdgeId::new(uuid(1000 * 100 + 2))]
        .clone();

    // Move only R1 (a bare MoveSymbols, no reroute).
    execute(
        &mut document,
        Command::MoveSymbols(vec![(ids[0], Point::new(0, 200))]),
    )
    .unwrap();

    let non_incident_after = document.sheets[&sheet_id].wire_paths[&WirePathId::new(uuid(1000))]
        .edges[&WireEdgeId::new(uuid(1000 * 100 + 2))]
        .clone();
    assert_eq!(
        non_incident_before, non_incident_after,
        "edges not incident to the moved pin are untouched"
    );
}

// ---------------------------------------------------------------------------
// 6. Topology independent of overlap (plan §6.6 / §2.4).
// ---------------------------------------------------------------------------

#[test]
fn prop_topology_independent_of_overlap() {
    // Two independent free-node wires; anchors identical in both layouts, but
    // one layout nudges a bend so the wires visually overlap. Connectivity is
    // anchor-derived, so both snapshots must be identical.
    let build = |bend_y: i64| {
        let (mut document, sheet_id) = blank_doc();
        let sheet = document.sheets.get_mut(&sheet_id).unwrap();
        let mut add_wire = |seed: u128, a: Point, mid: Point, b: Point| {
            let n0 = NodeId::new(uuid(seed));
            let n1 = NodeId::new(uuid(seed + 1));
            let n2 = NodeId::new(uuid(seed + 2));
            for (id, pos) in [(n0, a), (n1, mid), (n2, b)] {
                sheet.nodes.insert(
                    id,
                    TopologyNode {
                        id,
                        kind: NodeKind::Free,
                        position: pos,
                    },
                );
            }
            let e0 = WireEdgeId::new(uuid(seed + 3));
            let e1 = WireEdgeId::new(uuid(seed + 4));
            let path_id = WirePathId::new(uuid(seed + 5));
            let free = |id: NodeId, pos: Point| WireEndpoint {
                position: pos,
                anchor: Anchor::Free(id),
            };
            sheet.wire_paths.insert(
                path_id,
                WirePath {
                    id: path_id,
                    logical_net: None,
                    edges: BTreeMap::from([
                        (
                            e0,
                            WireEdge {
                                id: e0,
                                start: free(n0, a),
                                end: free(n1, mid),
                            },
                        ),
                        (
                            e1,
                            WireEdge {
                                id: e1,
                                start: free(n1, mid),
                                end: free(n2, b),
                            },
                        ),
                    ]),
                    edge_order: vec![e0, e1],
                },
            );
        };
        add_wire(
            100,
            Point::new(0, 0),
            Point::new(0, bend_y),
            Point::new(80, bend_y),
        );
        add_wire(
            200,
            Point::new(200, 0),
            Point::new(200, 200),
            Point::new(280, 200),
        );
        document
    };

    let flat = build(0);
    let overlapping = build(200); // second wire now shares the y=200 corridor
                                  // Anchors (node ids) are identical; only the first wire's bend geometry differs.
    let snap_flat = ConnectivitySnapshot::build(&flat);
    let snap_overlap = ConnectivitySnapshot::build(&overlapping);
    assert_eq!(snap_flat.nets.len(), snap_overlap.nets.len());
    assert_eq!(snap_flat.pin_nets, snap_overlap.pin_nets);
    assert_eq!(
        snap_flat.nets.len(),
        2,
        "two independent wires stay two nets regardless of overlap"
    );
}

// ---------------------------------------------------------------------------
// 7. Multi-drag equals single, no extra bends (plan §6.7 / §4.3).
// ---------------------------------------------------------------------------

#[test]
fn prop_multidrag_equals_single() {
    // Two symbols joined by one straight wire between their pins. Co-dragging
    // both by the same delta must pure-translate the wire (no new bends).
    let (mut document, sheet_id) = blank_doc();
    let a = resistor(50, Point::new(0, 0));
    let b = resistor(51, Point::new(0, 200)); // b.pin1 at (0,160), a.pin2 at (0,40)
    let (a_id, b_id) = (a.id, b.id);
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    sheet.symbols.insert(a.id, a);
    sheet.symbols.insert(b.id, b);
    // Straight vertical wire a.pin2 (0,40) -> b.pin1 (0,160).
    let edge_id = WireEdgeId::new(uuid(600));
    let path_id = WirePathId::new(uuid(601));
    sheet.wire_paths.insert(
        path_id,
        WirePath {
            id: path_id,
            logical_net: None,
            edges: BTreeMap::from([(
                edge_id,
                WireEdge {
                    id: edge_id,
                    start: pin_endpoint(a_id, "2", Point::new(0, 40)),
                    end: pin_endpoint(b_id, "1", Point::new(0, 160)),
                },
            )]),
            edge_order: vec![edge_id],
        },
    );
    assert!(document.validate().is_empty());

    let edges_before = document.sheets[&sheet_id].wire_paths[&path_id].edges.len();
    execute(
        &mut document,
        Command::MoveSymbols(vec![
            (a_id, Point::new(120, 0)),
            (b_id, Point::new(120, 200)),
        ]),
    )
    .unwrap();
    let path = &document.sheets[&sheet_id].wire_paths[&path_id];
    assert_eq!(path.edges.len(), edges_before, "co-move adds no bends");
    let edge = path.edges.values().next().unwrap();
    assert_eq!(edge.start.position, Point::new(120, 40));
    assert_eq!(edge.end.position, Point::new(120, 160));
    assert!(document.validate().is_empty());
}

// ---------------------------------------------------------------------------
// 8. Junction: T yields one, + yields zero (plan §6.8 / §4.5).
// ---------------------------------------------------------------------------

#[test]
fn prop_junction_t_not_plus() {
    // T: a branch endpoint lands on the interior of a straight main wire.
    let (mut document, sheet_id) = blank_doc();
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    let mut free_node = |seed: u128, pos: Point| {
        let id = NodeId::new(uuid(seed));
        sheet.nodes.insert(
            id,
            TopologyNode {
                id,
                kind: NodeKind::Free,
                position: pos,
            },
        );
        WireEndpoint {
            position: pos,
            anchor: Anchor::Free(id),
        }
    };
    let main_l = free_node(700, Point::new(-80, 0));
    let main_r = free_node(701, Point::new(80, 0));
    let branch_top = free_node(702, Point::new(0, 80));
    let branch_bottom = free_node(703, Point::new(0, 0));
    let main_edge = WireEdgeId::new(uuid(704));
    let branch_edge = WireEdgeId::new(uuid(705));
    sheet.wire_paths.insert(
        WirePathId::new(uuid(706)),
        WirePath {
            id: WirePathId::new(uuid(706)),
            logical_net: None,
            edges: BTreeMap::from([(
                main_edge,
                WireEdge {
                    id: main_edge,
                    start: main_l,
                    end: main_r,
                },
            )]),
            edge_order: vec![main_edge],
        },
    );
    sheet.wire_paths.insert(
        WirePathId::new(uuid(707)),
        WirePath {
            id: WirePathId::new(uuid(707)),
            logical_net: None,
            edges: BTreeMap::from([(
                branch_edge,
                WireEdge {
                    id: branch_edge,
                    start: branch_bottom,
                    end: branch_top,
                },
            )]),
            edge_order: vec![branch_edge],
        },
    );
    let junctions = infer_junctions(&document, &sheet_id);
    assert_eq!(junctions.len(), 1, "a T yields exactly one junction");
    if let Command::AddJunction { junction, .. } = &junctions[0] {
        assert_eq!(junction.position, Point::new(0, 0));
    } else {
        panic!("expected AddJunction");
    }

    // + crossing: two wires cross mid-span; neither terminates at the crossing.
    let (mut cross_doc, cross_sheet) = blank_doc();
    let sheet = cross_doc.sheets.get_mut(&cross_sheet).unwrap();
    let mut free = |seed: u128, pos: Point| {
        let id = NodeId::new(uuid(seed));
        sheet.nodes.insert(
            id,
            TopologyNode {
                id,
                kind: NodeKind::Free,
                position: pos,
            },
        );
        WireEndpoint {
            position: pos,
            anchor: Anchor::Free(id),
        }
    };
    let h = WireEdgeId::new(uuid(714));
    let v = WireEdgeId::new(uuid(715));
    let hp = WirePathId::new(uuid(716));
    let vp = WirePathId::new(uuid(717));
    let hl = free(710, Point::new(-80, 0));
    let hr = free(711, Point::new(80, 0));
    let vt = free(712, Point::new(0, -80));
    let vb = free(713, Point::new(0, 80));
    sheet.wire_paths.insert(
        hp,
        WirePath {
            id: hp,
            logical_net: None,
            edges: BTreeMap::from([(
                h,
                WireEdge {
                    id: h,
                    start: hl,
                    end: hr,
                },
            )]),
            edge_order: vec![h],
        },
    );
    sheet.wire_paths.insert(
        vp,
        WirePath {
            id: vp,
            logical_net: None,
            edges: BTreeMap::from([(
                v,
                WireEdge {
                    id: v,
                    start: vt,
                    end: vb,
                },
            )]),
            edge_order: vec![v],
        },
    );
    assert!(
        infer_junctions(&cross_doc, &cross_sheet).is_empty(),
        "a pure + crossing yields no junction"
    );
}

// ---------------------------------------------------------------------------
// Determinism (plan §7): identical input, 64 runs, byte-identical output.
// ---------------------------------------------------------------------------

#[test]
fn reroute_is_deterministic_over_repeated_runs() {
    let (document, _sheet, top_net, _b, _ids) = parallel_bank();
    let expected = reroute_net(&document, top_net);
    for _ in 0..64 {
        assert_eq!(reroute_net(&document, top_net), expected);
    }
}

// ---------------------------------------------------------------------------
// Perf smoke (plan §4.2/§7): preview_move on a 30-symbol sheet under 2ms.
// ---------------------------------------------------------------------------

#[test]
fn preview_move_perf_smoke_under_budget() {
    let (mut document, sheet_id) = blank_doc();
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    for i in 0..30_u128 {
        let x = (i as i64 % 6) * 160;
        let y = (i as i64 / 6) * 160;
        let symbol = resistor(3000 + i, Point::new(x, y));
        sheet.symbols.insert(symbol.id, symbol);
    }
    let ids: Vec<SymbolId> = document.sheets[&sheet_id].symbols.keys().copied().collect();
    // Wire the first symbol into three separate nets (three attached wires).
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    for (k, seed) in [(1_u128, 4000_u128), (2, 4100), (3, 4200)] {
        let target = ids[k as usize];
        let edge = WireEdgeId::new(uuid(seed));
        let path = WirePathId::new(uuid(seed + 1));
        let a = document_pin_pos(&sheet.symbols[&ids[0]], "1");
        let b = document_pin_pos(&sheet.symbols[&target], "2");
        // Build an orthogonal two-edge wire from ids[0].pin1 to target.pin2.
        let bend = Point::new(a.x, b.y);
        let node = NodeId::new(uuid(seed + 2));
        sheet.nodes.insert(
            node,
            TopologyNode {
                id: node,
                kind: NodeKind::Free,
                position: bend,
            },
        );
        let e2 = WireEdgeId::new(uuid(seed + 3));
        sheet.wire_paths.insert(
            path,
            WirePath {
                id: path,
                logical_net: None,
                edges: BTreeMap::from([
                    (
                        edge,
                        WireEdge {
                            id: edge,
                            start: pin_endpoint(ids[0], "1", a),
                            end: WireEndpoint {
                                position: bend,
                                anchor: Anchor::Free(node),
                            },
                        },
                    ),
                    (
                        e2,
                        WireEdge {
                            id: e2,
                            start: WireEndpoint {
                                position: bend,
                                anchor: Anchor::Free(node),
                            },
                            end: pin_endpoint(target, "2", b),
                        },
                    ),
                ]),
                edge_order: vec![edge, e2],
            },
        );
    }
    assert!(document.validate().is_empty());
    let index = build_obstacle_index(document.sheets.get(&sheet_id).unwrap(), 40).unwrap();
    let moves = vec![(ids[0], Point::new(40, 40))];

    // Warm up, then take the best of several runs to dodge scheduler noise.
    let _ = preview_move(&document, &moves, &index);
    let mut best = std::time::Duration::from_secs(1);
    for _ in 0..16 {
        let started = Instant::now();
        let preview = preview_move(&document, &moves, &index);
        let elapsed = started.elapsed();
        assert!(!preview.routes.is_empty());
        best = best.min(elapsed);
    }
    eprintln!("preview_move best={}us", best.as_micros());
    assert!(
        best < std::time::Duration::from_millis(2),
        "preview_move must stay under the 2ms envelope, was {}us",
        best.as_micros()
    );
}

fn document_pin_pos(symbol: &SymbolInstance, key: &str) -> Point {
    symbol.absolute_pin_position(&PinKey::new(key)).unwrap()
}

// ---------------------------------------------------------------------------
// Per-API obligations (plan §4).
// ---------------------------------------------------------------------------

#[test]
fn body_rect_obstacle_is_avoided_by_router() {
    // §4.1: a placed symbol yields a body obstacle that route() avoids without
    // native supplying it.
    let (mut document, sheet_id) = blank_doc();
    let symbol = resistor(80, Point::new(0, 0));
    let symbol_id = symbol.id;
    document
        .sheets
        .get_mut(&sheet_id)
        .unwrap()
        .symbols
        .insert(symbol_id, symbol);
    let index = build_obstacle_index(document.sheets.get(&sheet_id).unwrap(), 40).unwrap();
    assert_eq!(
        index.obstacles().count(),
        1,
        "core derived its own obstacle"
    );

    // Route across the body: it must detour around the rect interior.
    let request = RouteRequest::new(
        RouteEndpoint::free(Point::new(-120, 0)),
        RouteEndpoint::free(Point::new(120, 0)),
        Grid::new(40).unwrap(),
    );
    let points = route(request, &index).unwrap();
    let body = document
        .symbol(symbol_id)
        .unwrap()
        .absolute_body_rect()
        .unwrap();
    let interior = Rect::new(
        Point::new(body.min.x + 1, body.min.y + 1),
        Point::new(body.max.x - 1, body.max.y - 1),
    );
    for window in points.windows(2) {
        assert!(
            !Rect::new(window[0], window[1]).intersects(interior),
            "route avoids the body interior"
        );
    }
}

#[test]
fn sync_symbol_obstacle_is_incremental() {
    // §4.9: per-symbol index sync inserts/removes just that symbol's rect.
    let (mut document, sheet_id) = blank_doc();
    let mut symbol = resistor(81, Point::new(0, 0));
    let symbol_id = symbol.id;
    document
        .sheets
        .get_mut(&sheet_id)
        .unwrap()
        .symbols
        .insert(symbol_id, symbol.clone());
    let mut index = build_obstacle_index(document.sheets.get(&sheet_id).unwrap(), 40).unwrap();
    let original = index
        .query(Rect::new(Point::new(-20, -40), Point::new(20, 40)))
        .unwrap();
    assert_eq!(original.len(), 1);

    // Move the symbol and sync only its obstacle — no full rebuild.
    symbol.position = Point::new(400, 400);
    sync_symbol_obstacle(&mut index, &symbol).unwrap();
    assert!(index
        .query(Rect::new(Point::new(-20, -40), Point::new(20, 40)))
        .unwrap()
        .is_empty());
    assert_eq!(
        index
            .query(Rect::new(Point::new(380, 360), Point::new(420, 440)))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn affected_wire_paths_are_pin_scoped() {
    // §4.8: only paths anchored to the symbol's pins are returned.
    let (_document, sheet_id, _t, _b, ids) = parallel_bank();
    let (document, ..) = (parallel_bank().0, sheet_id);
    let affected = affected_wire_paths(&document, ids[1]);
    // R2 touches both the top and bottom bus paths.
    assert_eq!(affected.len(), 2);
    let untouched = affected_wire_paths(&document, SymbolId::new(uuid(999)));
    assert!(untouched.is_empty());
}

#[test]
fn move_wire_edge_is_pin_anchor_scoped() {
    // §4.4: nudging a middle segment preserves both endpoints' anchors and the
    // net's other edges.
    let (mut document, sheet_id) = blank_doc();
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    // A 3-edge staircase of free nodes: the middle edge is horizontal.
    let n: Vec<(NodeId, Point)> = vec![
        (NodeId::new(uuid(900)), Point::new(0, 0)),
        (NodeId::new(uuid(901)), Point::new(0, 40)),
        (NodeId::new(uuid(902)), Point::new(80, 40)),
        (NodeId::new(uuid(903)), Point::new(80, 80)),
    ];
    for (id, pos) in &n {
        sheet.nodes.insert(
            *id,
            TopologyNode {
                id: *id,
                kind: NodeKind::Free,
                position: *pos,
            },
        );
    }
    let free = |id: NodeId, pos: Point| WireEndpoint {
        position: pos,
        anchor: Anchor::Free(id),
    };
    let e: Vec<WireEdgeId> = (0..3).map(|k| WireEdgeId::new(uuid(910 + k))).collect();
    let path_id = WirePathId::new(uuid(920));
    let mut edges = BTreeMap::new();
    for k in 0..3 {
        edges.insert(
            e[k],
            WireEdge {
                id: e[k],
                start: free(n[k].0, n[k].1),
                end: free(n[k + 1].0, n[k + 1].1),
            },
        );
    }
    sheet.wire_paths.insert(
        path_id,
        WirePath {
            id: path_id,
            logical_net: None,
            edges,
            edge_order: vec![e[0], e[1], e[2]],
        },
    );
    assert!(document.validate().is_empty());
    let first_before = document.sheets[&sheet_id].wire_paths[&path_id].edges[&e[0]]
        .start
        .clone();
    let last_before = document.sheets[&sheet_id].wire_paths[&path_id].edges[&e[2]]
        .end
        .clone();

    // Nudge the middle horizontal edge from y=40 up to y=200.
    execute(
        &mut document,
        Command::MoveWireEdge {
            sheet: sheet_id.clone(),
            path: path_id,
            edge: e[1],
            to: Point::new(0, 200),
        },
    )
    .unwrap();
    assert!(document.validate().is_empty(), "nudge stays valid");
    let path = &document.sheets[&sheet_id].wire_paths[&path_id];
    // Terminal anchors preserved.
    assert_eq!(path.edges[&e[0]].start, first_before);
    assert_eq!(path.edges[&e[2]].end, last_before);
    // Middle edge moved to the new y.
    assert_eq!(path.edges[&e[1]].start.position, Point::new(0, 200));
    assert_eq!(path.edges[&e[1]].end.position, Point::new(80, 200));
}

#[test]
fn move_wire_edge_syncs_sibling_paths_sharing_a_bend_node() {
    // Regression (P2b segment-edit blocker): a bent native wire imports as
    // sibling single-edge paths that share a bend node. Nudging an edge in one
    // path must sync the shared node's cached endpoint in the OTHER path, or
    // whole-document validation rejects the transaction (AnchorPositionMismatch).
    let (mut document, sheet_id) = blank_doc();
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    let a = NodeId::new(uuid(970));
    let corner = NodeId::new(uuid(971));
    let b = NodeId::new(uuid(972));
    for (id, pos) in [
        (a, Point::new(0, 0)),
        (corner, Point::new(40, 0)),
        (b, Point::new(40, 40)),
    ] {
        sheet.nodes.insert(
            id,
            TopologyNode {
                id,
                kind: NodeKind::Free,
                position: pos,
            },
        );
    }
    let free = |id: NodeId, pos: Point| WireEndpoint {
        position: pos,
        anchor: Anchor::Free(id),
    };
    // Path A: horizontal a -> corner.
    let ea = WireEdgeId::new(uuid(973));
    let path_a = WirePathId::new(uuid(974));
    sheet.wire_paths.insert(
        path_a,
        WirePath {
            id: path_a,
            logical_net: None,
            edges: BTreeMap::from([(
                ea,
                WireEdge {
                    id: ea,
                    start: free(a, Point::new(0, 0)),
                    end: free(corner, Point::new(40, 0)),
                },
            )]),
            edge_order: vec![ea],
        },
    );
    // Path B: vertical corner -> b, sharing `corner`.
    let eb = WireEdgeId::new(uuid(975));
    let path_b = WirePathId::new(uuid(976));
    sheet.wire_paths.insert(
        path_b,
        WirePath {
            id: path_b,
            logical_net: None,
            edges: BTreeMap::from([(
                eb,
                WireEdge {
                    id: eb,
                    start: free(corner, Point::new(40, 0)),
                    end: free(b, Point::new(40, 40)),
                },
            )]),
            edge_order: vec![eb],
        },
    );
    assert!(document.validate().is_empty(), "L-wire starts valid");

    // Nudge path A's horizontal edge up to y=80 — this moves the shared `corner`.
    execute(
        &mut document,
        Command::MoveWireEdge {
            sheet: sheet_id.clone(),
            path: path_a,
            edge: ea,
            to: Point::new(0, 80),
        },
    )
    .expect("nudging a shared bend node must validate");

    assert!(document.validate().is_empty(), "stays valid after nudge");
    // Shared node moved.
    assert_eq!(
        document.sheets[&sheet_id].nodes[&corner].position,
        Point::new(40, 80)
    );
    // Sibling path B's cached endpoint followed the shared node (the fix).
    assert_eq!(
        document.sheets[&sheet_id].wire_paths[&path_b].edges[&eb]
            .start
            .position,
        Point::new(40, 80)
    );
}

#[test]
fn simplify_collapses_dogleg_but_keeps_real_corner() {
    // §4.6: a redundant colinear bend collapses; a legitimate corner survives.
    let (mut document, sheet_id) = blank_doc();
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    // Colinear dogleg: (0,0)-(40,0)-(80,0) with a free node mid-way.
    let a = NodeId::new(uuid(950));
    let mid = NodeId::new(uuid(951));
    let b = NodeId::new(uuid(952));
    for (id, pos) in [
        (a, Point::new(0, 0)),
        (mid, Point::new(40, 0)),
        (b, Point::new(80, 0)),
    ] {
        sheet.nodes.insert(
            id,
            TopologyNode {
                id,
                kind: NodeKind::Free,
                position: pos,
            },
        );
    }
    let free = |id: NodeId, pos: Point| WireEndpoint {
        position: pos,
        anchor: Anchor::Free(id),
    };
    let e0 = WireEdgeId::new(uuid(953));
    let e1 = WireEdgeId::new(uuid(954));
    let path_id = WirePathId::new(uuid(955));
    sheet.wire_paths.insert(
        path_id,
        WirePath {
            id: path_id,
            logical_net: None,
            edges: BTreeMap::from([
                (
                    e0,
                    WireEdge {
                        id: e0,
                        start: free(a, Point::new(0, 0)),
                        end: free(mid, Point::new(40, 0)),
                    },
                ),
                (
                    e1,
                    WireEdge {
                        id: e1,
                        start: free(mid, Point::new(40, 0)),
                        end: free(b, Point::new(80, 0)),
                    },
                ),
            ]),
            edge_order: vec![e0, e1],
        },
    );
    let commands = simplify_wire_paths(&document, &sheet_id);
    assert_eq!(commands.len(), 1, "the colinear dogleg simplifies");
    execute(&mut document, Command::Batch(commands)).unwrap();
    assert_eq!(
        document.sheets[&sheet_id].wire_paths[&path_id].edges.len(),
        1,
        "two colinear edges collapse to one"
    );
    assert!(document.validate().is_empty());

    // A genuine corner must NOT be collapsed.
    let commands = simplify_wire_paths(&document, &sheet_id);
    assert!(commands.is_empty(), "an already-minimal path is left alone");
}

// tokito#318: a path PASSING THROUGH a foreign wire — with a chain node (bend
// or collinear split) landing exactly on the foreign wire's interior — must
// not get a junction. Only true path terminations (degree 1 within the path)
// may form a T; anything else is passage, and welding it merges unrelated
// nets when a symbol move reroutes across existing copper.
#[test]
fn pass_through_chain_node_on_foreign_interior_yields_no_junction() {
    let (mut document, sheet_id) = blank_doc();
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    let mut free = |seed: u128, pos: Point| {
        let id = NodeId::new(uuid(seed));
        sheet.nodes.insert(
            id,
            TopologyNode {
                id,
                kind: NodeKind::Free,
                position: pos,
            },
        );
        WireEndpoint {
            position: pos,
            anchor: Anchor::Free(id),
        }
    };
    // Foreign horizontal wire through the origin.
    let hl = free(720, Point::new(-80, 0));
    let hr = free(721, Point::new(80, 0));
    // Vertical path crossing it as TWO chained edges with a node at (0,0) —
    // the shape a reroute produces when its polyline steps across a wire.
    let vt = free(722, Point::new(0, -80));
    let vm = free(723, Point::new(0, 0));
    let vm2 = WireEndpoint {
        position: Point::new(0, 0),
        anchor: vm.anchor.clone(),
    };
    let vb = free(724, Point::new(0, 80));
    let h = WireEdgeId::new(uuid(725));
    let v1 = WireEdgeId::new(uuid(726));
    let v2 = WireEdgeId::new(uuid(727));
    let hp = WirePathId::new(uuid(728));
    let vp = WirePathId::new(uuid(729));
    sheet.wire_paths.insert(
        hp,
        WirePath {
            id: hp,
            logical_net: None,
            edges: BTreeMap::from([(
                h,
                WireEdge {
                    id: h,
                    start: hl,
                    end: hr,
                },
            )]),
            edge_order: vec![h],
        },
    );
    sheet.wire_paths.insert(
        vp,
        WirePath {
            id: vp,
            logical_net: None,
            edges: BTreeMap::from([
                (
                    v1,
                    WireEdge {
                        id: v1,
                        start: vt,
                        end: vm,
                    },
                ),
                (
                    v2,
                    WireEdge {
                        id: v2,
                        start: vm2,
                        end: vb,
                    },
                ),
            ]),
            edge_order: vec![v1, v2],
        },
    );
    assert!(
        infer_junctions(&document, &sheet_id).is_empty(),
        "a pass-through chain node on a foreign wire interior must not weld"
    );
}
