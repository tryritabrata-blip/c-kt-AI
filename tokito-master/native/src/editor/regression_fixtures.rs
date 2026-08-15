//! Executable legacy-editor fixtures for the schematic-core migration.
//!
//! These tests intentionally exercise behavior below egui. They are the
//! compatibility baseline for replacing the mutable editor state with the new
//! transactional core tracked by #213.

use std::collections::{BTreeMap, HashMap, HashSet};

use egui::{Pos2, Vec2};
use tokito::models::{MirrorMode, NetLabelKind, SchematicDocument};
use uuid::Uuid;

use super::sheets::{flush_active_sheet, hydrate_active_sheet};
use super::state::SchematicEditor;
use super::tools::CanvasTool;
use crate::canvas::{
    find_endpoint_symbol, segment_is_orthogonal, symbol_pin_world, Junction, NetLabel, NoConnect,
    PinEndpoint, PowerSymbol, Sym, TextItem, WireSegment, GRID_PX, VERTEX_JOIN_EPS,
};

fn symbol(ref_des: &str, pos: Pos2) -> Sym {
    symbol_with_uid(ref_des, pos, Uuid::new_v4())
}

fn symbol_with_uid(ref_des: &str, pos: Pos2, uid: Uuid) -> Sym {
    Sym {
        uid,
        ref_des: ref_des.into(),
        part_id: None,
        pos,
        rotation_deg: 0.0,
        mirror: MirrorMode::None,
        pins: vec!["L".into(), "R".into(), "T".into(), "B".into()],
        footprint_ref: None,
        symbol_id: Some("Fixture:FourSide".into()),
        pin_layout: vec![
            ("L".into(), -GRID_PX, 0.0),
            ("R".into(), GRID_PX, 0.0),
            ("T".into(), 0.0, -GRID_PX),
            ("B".into(), 0.0, GRID_PX),
        ],
        pin_electrical: HashMap::new(),
        value: "fixture".into(),
        fields: BTreeMap::new(),
    }
}

fn pkey(point: Pos2) -> (i32, i32) {
    (point.x.round() as i32, point.y.round() as i32)
}

fn endpoint_key(endpoint: Option<&PinEndpoint>) -> String {
    endpoint
        .map(|p| format!("{}:{}:{}", p.sym_uid, p.ref_des, p.pin_name))
        .unwrap_or_default()
}

/// Stronger than `CanvasSnapshot::content_eq`: includes topology IDs, all
/// endpoint anchors, and every stable canvas-object ID.
fn exact_scene_signature(editor: &SchematicEditor) -> Vec<String> {
    let mut signature = Vec::new();
    signature.extend(editor.symbols.iter().map(|s| {
        format!(
            "S:{}:{}:{:?}:{:?}:{:?}",
            s.uid,
            s.ref_des,
            pkey(s.pos),
            s.rotation_deg,
            s.mirror
        )
    }));
    signature.extend(editor.wire_segments.iter().map(|s| {
        format!(
            "W:{}:{}:{:?}:{:?}:{}:{}:{}",
            s.id,
            s.net_id,
            pkey(s.start),
            pkey(s.end),
            s.net,
            endpoint_key(s.start_pin.as_ref()),
            endpoint_key(s.end_pin.as_ref())
        )
    }));
    signature.extend(
        editor
            .junctions
            .iter()
            .map(|j| format!("J:{}:{:?}", j.id, pkey(j.pos))),
    );
    signature.extend(
        editor
            .net_labels
            .iter()
            .map(|l| format!("L:{}:{}:{:?}:{:?}", l.id, l.name, pkey(l.pos), l.kind)),
    );
    signature.extend(
        editor
            .no_connects
            .iter()
            .map(|n| format!("N:{}:{:?}", n.id, pkey(n.pos))),
    );
    signature.extend(
        editor
            .power_symbols
            .iter()
            .map(|p| format!("P:{}:{}:{:?}", p.id, p.name, pkey(p.pos))),
    );
    signature.extend(
        editor
            .text_items
            .iter()
            .map(|t| format!("T:{}:{}:{:?}", t.id, t.text, pkey(t.pos))),
    );
    signature.extend(editor.bus_paths.iter().map(|b| {
        let edges: Vec<String> = b
            .edges
            .iter()
            .map(|e| format!("{}:{:?}:{:?}", e.id, pkey(e.start), pkey(e.end)))
            .collect();
        format!("B:{}:{}:{}", b.id, b.name, edges.join(","))
    }));
    signature.sort();
    signature
}

/// Temporary invariant checker for legacy fixtures. It makes silent identity,
/// anchor, selection-index, and non-orthogonal-route corruption fail loudly.
fn assert_legacy_invariants(editor: &SchematicEditor) {
    let mut ids = HashSet::new();
    for sym in &editor.symbols {
        assert!(ids.insert(sym.uid), "duplicate symbol id {}", sym.uid);
    }
    for segment in &editor.wire_segments {
        assert!(ids.insert(segment.id), "duplicate wire id {}", segment.id);
        assert!(
            segment_is_orthogonal(segment),
            "non-orthogonal segment {:?} -> {:?}",
            segment.start,
            segment.end
        );
        for (point, endpoint) in [
            (segment.start, segment.start_pin.as_ref()),
            (segment.end, segment.end_pin.as_ref()),
        ] {
            if let Some(endpoint) = endpoint {
                let sym = find_endpoint_symbol(&editor.symbols, endpoint)
                    .expect("wire anchor references a missing symbol");
                assert_eq!(
                    pkey(point),
                    pkey(symbol_pin_world(sym, &endpoint.pin_name)),
                    "anchored endpoint drifted from its pin"
                );
            }
        }
    }
    for id in editor
        .junctions
        .iter()
        .map(|x| x.id)
        .chain(editor.net_labels.iter().map(|x| x.id))
        .chain(editor.no_connects.iter().map(|x| x.id))
        .chain(editor.power_symbols.iter().map(|x| x.id))
        .chain(editor.text_items.iter().map(|x| x.id))
        .chain(editor.bus_paths.iter().map(|x| x.id))
    {
        assert!(ids.insert(id), "duplicate canvas object id {id}");
    }
    for id in editor
        .selected_segments
        .iter()
        .copied()
        .chain(editor.selected_segment)
    {
        assert!(
            editor.wire_segments.iter().any(|segment| segment.id == id),
            "selected wire id {id} is stale"
        );
    }
}

fn points_connected(editor: &SchematicEditor, a: Pos2, b: Pos2) -> bool {
    points_connected_filtered(editor, a, b, |_| true)
}

fn points_connected_on_net(editor: &SchematicEditor, net: &str, a: Pos2, b: Pos2) -> bool {
    points_connected_filtered(editor, a, b, |seg| seg.net == net)
}

fn points_connected_filtered(
    editor: &SchematicEditor,
    a: Pos2,
    b: Pos2,
    mut allow: impl FnMut(&WireSegment) -> bool,
) -> bool {
    let segments = &editor.wire_segments;
    let mut stack: Vec<usize> = segments
        .iter()
        .enumerate()
        .filter_map(|(index, segment)| {
            (allow(segment)
                && (segment.start.distance(a) <= VERTEX_JOIN_EPS
                    || segment.end.distance(a) <= VERTEX_JOIN_EPS))
                .then_some(index)
        })
        .collect();
    let mut visited = vec![false; segments.len()];
    while let Some(index) = stack.pop() {
        if visited[index] {
            continue;
        }
        visited[index] = true;
        let segment = &segments[index];
        if segment.start.distance(b) <= VERTEX_JOIN_EPS
            || segment.end.distance(b) <= VERTEX_JOIN_EPS
        {
            return true;
        }
        for (other_index, other) in segments.iter().enumerate() {
            if !visited[other_index]
                && allow(other)
                && [segment.start, segment.end].iter().any(|point| {
                    point.distance(other.start) <= VERTEX_JOIN_EPS
                        || point.distance(other.end) <= VERTEX_JOIN_EPS
                })
            {
                stack.push(other_index);
            }
        }
    }
    false
}

fn component_connects(editor: &SchematicEditor, net_id: Uuid, a: Pos2, b: Pos2) -> bool {
    let segments: Vec<_> = editor
        .wire_segments
        .iter()
        .filter(|segment| segment.net_id == net_id)
        .collect();
    let mut stack: Vec<usize> = segments
        .iter()
        .enumerate()
        .filter_map(|(index, segment)| {
            (segment.start.distance(a) <= VERTEX_JOIN_EPS
                || segment.end.distance(a) <= VERTEX_JOIN_EPS)
                .then_some(index)
        })
        .collect();
    let mut visited = vec![false; segments.len()];
    while let Some(index) = stack.pop() {
        if visited[index] {
            continue;
        }
        visited[index] = true;
        let segment = segments[index];
        if segment.start.distance(b) <= VERTEX_JOIN_EPS
            || segment.end.distance(b) <= VERTEX_JOIN_EPS
        {
            return true;
        }
        for (other_index, other) in segments.iter().enumerate() {
            if !visited[other_index]
                && [segment.start, segment.end].iter().any(|point| {
                    point.distance(other.start) <= VERTEX_JOIN_EPS
                        || point.distance(other.end) <= VERTEX_JOIN_EPS
                })
            {
                stack.push(other_index);
            }
        }
    }
    false
}

fn route_between(
    editor: &mut SchematicEditor,
    from_symbol: usize,
    from_pin: &str,
    to_symbol: usize,
    to_pin: &str,
    net: &str,
) -> Uuid {
    let from = PinEndpoint::of(&editor.symbols[from_symbol], from_pin);
    let to = PinEndpoint::of(&editor.symbols[to_symbol], to_pin);
    editor.push_wire_between(from.clone(), to, net.into());
    editor
        .wire_segments
        .iter()
        .find(|segment| {
            segment.start_pin.as_ref() == Some(&from) || segment.end_pin.as_ref() == Some(&from)
        })
        .expect("fixture route")
        .net_id
}

#[test]
fn stable_symbol_identity_and_cancel_leave_committed_scene_unchanged() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 8.0, 0.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "DATA");
    editor.selected_syms.insert("U1".into());
    editor.selected_sym = Some("U1".into());
    let uid = editor.symbols[0].uid;

    assert!(editor.rename_symbol_in_place("U1", "U7"));
    assert_eq!(editor.symbols[0].uid, uid);
    assert!(editor.selected_syms.contains("U7"));
    assert!(editor.wire_segments.iter().any(|segment| {
        [segment.start_pin.as_ref(), segment.end_pin.as_ref()]
            .into_iter()
            .flatten()
            .any(|endpoint| endpoint.sym_uid == uid && endpoint.ref_des == "U7")
    }));

    let committed = exact_scene_signature(&editor);
    editor.before_edit();
    editor.start_wire_from_point(Pos2::new(0.0, GRID_PX * 4.0));
    assert!(editor.append_wire_point(Pos2::new(GRID_PX * 3.0, GRID_PX * 4.0), "TEMP".into()));
    editor.cancel_wire_tool();

    assert_eq!(exact_scene_signature(&editor), committed);
    assert_legacy_invariants(&editor);
}

#[test]
fn wire_chain_cancel_after_split_preserves_the_preexisting_route() {
    let net_id = Uuid::new_v4();
    let mut existing = WireSegment::new(Pos2::ZERO, Pos2::new(GRID_PX * 4.0, 0.0), "BASE");
    existing.net_id = net_id;
    let mut editor = SchematicEditor::default();
    editor.wire_segments = vec![existing];

    editor.start_wire_from_point(Pos2::new(0.0, GRID_PX * 3.0));
    assert!(editor.append_wire_point(Pos2::new(GRID_PX * 2.0, GRID_PX * 3.0), "TEMP".into()));
    assert_eq!(editor.wire_chain_segment_start, Some(1));

    let split = Pos2::new(GRID_PX * 2.0, 0.0);
    editor.ensure_wire_attachment_point(0, split);
    assert_eq!(editor.wire_chain_segment_start, Some(2));
    editor.cancel_wire_tool();

    assert_eq!(editor.wire_segments.len(), 2);
    assert!(editor
        .wire_segments
        .iter()
        .all(|segment| segment.net_id == net_id && segment.net == "BASE"));
    assert!(component_connects(
        &editor,
        net_id,
        Pos2::ZERO,
        Pos2::new(GRID_PX * 4.0, 0.0)
    ));
    assert!(editor.junctions.iter().any(|j| pkey(j.pos) == pkey(split)));
    assert_legacy_invariants(&editor);
}

// P3c (#301): placing a sidebar terminal on a wire interior splits the wire into
// two arms meeting at the terminal via the core router (the same path
// annotation-MOVE uses), and the split + junction round-trip through
// `commit_projection` to canonical core geometry (SplitEdge/AddJunction) — no
// native materialize/normalize helpers involved.
#[test]
fn placing_annotation_on_wire_splits_and_reroutes_via_core() {
    let net_id = Uuid::new_v4();
    let mut wire = WireSegment::new(Pos2::ZERO, Pos2::new(GRID_PX * 4.0, 0.0), "N");
    wire.net_id = net_id;
    let mut editor = SchematicEditor::default();
    editor.wire_segments = vec![wire];

    let terminal = Pos2::new(GRID_PX * 2.0, 0.0);
    assert!(editor.place_sidebar_annotation(CanvasTool::Junction, terminal + Vec2::new(2.0, 3.0)));

    // The projection split the wire into two orthogonal arms that both meet at
    // the placed terminal, and a junction now sits there.
    assert_eq!(editor.wire_segments.len(), 2, "wire split into two arms");
    assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
    assert!(editor
        .wire_segments
        .iter()
        .all(|seg| seg.net_id == net_id && seg.net == "N"));
    assert!(
        editor
            .wire_segments
            .iter()
            .filter(|seg| seg.start.distance(terminal) <= VERTEX_JOIN_EPS
                || seg.end.distance(terminal) <= VERTEX_JOIN_EPS)
            .count()
            == 2,
        "both arms terminate at the placed terminal"
    );
    assert!(editor
        .junctions
        .iter()
        .any(|j| pkey(j.pos) == pkey(terminal)));
    assert!(component_connects(
        &editor,
        net_id,
        Pos2::ZERO,
        Pos2::new(GRID_PX * 4.0, 0.0)
    ));

    // The split + junction round-trip through the adapter to canonical core
    // geometry: after commit the re-projection still shows the split wire and
    // junction (core owns a SplitEdge/AddJunction, not one straight edge).
    assert!(editor.commit_projection());
    assert!(editor.wire_segments.len() >= 2, "core kept the split");
    assert!(editor
        .junctions
        .iter()
        .any(|j| pkey(j.pos) == pkey(terminal)));
    assert!(points_connected(
        &editor,
        Pos2::ZERO,
        Pos2::new(GRID_PX * 4.0, 0.0)
    ));
    assert_legacy_invariants(&editor);
}

#[test]
fn dense_symbol_drag_preserves_each_independent_topology() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U0", Pos2::new(GRID_PX * 10.0, GRID_PX * 10.0)),
        symbol("UL", Pos2::new(GRID_PX * 2.0, GRID_PX * 10.0)),
        symbol("UR", Pos2::new(GRID_PX * 18.0, GRID_PX * 10.0)),
        symbol("UT", Pos2::new(GRID_PX * 10.0, GRID_PX * 2.0)),
        symbol("UB", Pos2::new(GRID_PX * 10.0, GRID_PX * 18.0)),
    ];
    let routes = [
        ("L", 1, "R", "LEFT"),
        ("R", 2, "L", "RIGHT"),
        ("T", 3, "B", "TOP"),
        ("B", 4, "T", "BOTTOM"),
    ]
    .map(|(center_pin, remote, remote_pin, net)| {
        (
            center_pin,
            editor.symbols[remote].uid,
            remote_pin,
            route_between(&mut editor, 0, center_pin, remote, remote_pin, net),
        )
    });
    let center_uid = editor.symbols[0].uid;
    assert!(editor.commit_projection());
    editor.clear_history();

    assert!(editor.move_symbol_by_delta("U0", Vec2::new(GRID_PX * 2.0, GRID_PX * 2.0)));

    for (center_pin, remote_uid, remote_pin, net_id) in routes {
        let center = editor.symbols.iter().find(|s| s.uid == center_uid).unwrap();
        let remote = editor.symbols.iter().find(|s| s.uid == remote_uid).unwrap();
        assert!(
            component_connects(
                &editor,
                net_id,
                symbol_pin_world(center, center_pin),
                symbol_pin_world(remote, remote_pin)
            ),
            "route {center_pin}->{remote_pin} on {net_id} disconnected from {:?} to {:?} after rotate/mirror: {:?}",
            symbol_pin_world(center, center_pin),
            symbol_pin_world(remote, remote_pin),
            editor
                .wire_segments
                .iter()
                .filter(|segment| segment.net_id == net_id)
                .map(|segment| (segment.start, segment.end))
                .collect::<Vec<_>>()
        );
    }
    assert_legacy_invariants(&editor);
}

#[test]
fn t_connection_gets_a_junction_but_pure_crossing_does_not() {
    let mut trunk = WireSegment::new(Pos2::ZERO, Pos2::new(GRID_PX * 4.0, 0.0), "TRUNK");
    let trunk_id = Uuid::new_v4();
    trunk.net_id = trunk_id;
    let mut branch = WireSegment::new(
        Pos2::new(GRID_PX, 0.0),
        Pos2::new(GRID_PX, GRID_PX * 2.0),
        "TRUNK",
    );
    branch.net_id = trunk_id;
    let crossing_id = Uuid::new_v4();
    let mut crossing = WireSegment::new(
        Pos2::new(GRID_PX * 3.0, -GRID_PX),
        Pos2::new(GRID_PX * 3.0, GRID_PX),
        "CROSSING",
    );
    crossing.net_id = crossing_id;
    let mut editor = SchematicEditor::default();
    editor.wire_segments = vec![trunk, branch, crossing];

    editor.refresh_wire_connectivity();

    assert!(editor
        .junctions
        .iter()
        .any(|j| pkey(j.pos) == pkey(Pos2::new(GRID_PX, 0.0))));
    assert!(!editor
        .junctions
        .iter()
        .any(|j| pkey(j.pos) == pkey(Pos2::new(GRID_PX * 3.0, 0.0))));
    assert_ne!(
        editor.wire_segments[0].net_id,
        editor.wire_segments[2].net_id
    );
    assert_legacy_invariants(&editor);
}

#[test]
fn rotate_and_mirror_keep_all_attached_wires_on_stable_pin_ids() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U0", Pos2::new(GRID_PX * 10.0, GRID_PX * 10.0)),
        symbol("UL", Pos2::new(GRID_PX * 2.0, GRID_PX * 10.0)),
        symbol("UR", Pos2::new(GRID_PX * 18.0, GRID_PX * 10.0)),
        symbol("UT", Pos2::new(GRID_PX * 10.0, GRID_PX * 2.0)),
        symbol("UB", Pos2::new(GRID_PX * 10.0, GRID_PX * 18.0)),
    ];
    let routes = [
        ("L", 1, "R", "LEFT"),
        ("R", 2, "L", "RIGHT"),
        ("T", 3, "B", "TOP"),
        ("B", 4, "T", "BOTTOM"),
    ]
    .map(|(center_pin, remote, remote_pin, net)| {
        (
            center_pin,
            editor.symbols[remote].uid,
            remote_pin,
            route_between(&mut editor, 0, center_pin, remote, remote_pin, net),
        )
    });
    assert!(editor.commit_projection());
    editor.clear_history();
    let center_uid = editor
        .symbols
        .iter()
        .find(|symbol| symbol.ref_des == "U0")
        .expect("center symbol")
        .uid;
    editor.selected_syms.insert("U0".into());

    editor.rotate_selected_symbols(90.0);
    editor.mirror_selected_symbols_x();

    for (center_pin, remote_uid, remote_pin, net_id) in routes {
        let center = editor.symbols.iter().find(|s| s.uid == center_uid).unwrap();
        let remote = editor.symbols.iter().find(|s| s.uid == remote_uid).unwrap();
        assert!(
            component_connects(
                &editor,
                net_id,
                symbol_pin_world(center, center_pin),
                symbol_pin_world(remote, remote_pin)
            ),
            "route {center_pin}->{remote_pin} on {net_id} disconnected from {:?} to {:?} after rotate/mirror: {:?}",
            symbol_pin_world(center, center_pin),
            symbol_pin_world(remote, remote_pin),
            editor
                .wire_segments
                .iter()
                .filter(|segment| segment.net_id == net_id)
                .map(|segment| (segment.start, segment.end))
                .collect::<Vec<_>>()
        );
        assert!(editor.wire_segments.iter().any(|segment| {
            [segment.start_pin.as_ref(), segment.end_pin.as_ref()]
                .into_iter()
                .flatten()
                .any(|endpoint| endpoint.sym_uid == center_uid && endpoint.pin_name == center_pin)
        }));
    }
    assert_legacy_invariants(&editor);
}

#[test]
fn partial_delete_preserves_unselected_objects_and_ids() {
    let mut editor = SchematicEditor::default();
    let keep_a = WireSegment::new(Pos2::ZERO, Pos2::new(GRID_PX, 0.0), "KEEP_A");
    let delete = WireSegment::new(
        Pos2::new(0.0, GRID_PX),
        Pos2::new(GRID_PX, GRID_PX),
        "DELETE",
    );
    let keep_b = WireSegment::new(
        Pos2::new(0.0, GRID_PX * 2.0),
        Pos2::new(GRID_PX, GRID_PX * 2.0),
        "KEEP_B",
    );
    let kept_ids = [keep_a.id, keep_b.id];
    editor.wire_segments = vec![keep_a, delete, keep_b];
    let delete_id = editor.wire_segments[1].id;
    editor.selected_segments.insert(delete_id);
    editor.selected_segment = Some(delete_id);

    assert!(editor.delete_selected());

    let remaining: HashSet<_> = editor
        .wire_segments
        .iter()
        .map(|segment| segment.id)
        .collect();
    assert_eq!(remaining, HashSet::from(kept_ids));
    assert_eq!(editor.wire_segments.len(), 2);
    assert_legacy_invariants(&editor);
}

#[test]
fn segment_nudge_stays_orthogonal_and_reverses() {
    // Bent open wire => (per adapter) three single-edge paths sharing the bend
    // nodes. Nudging the middle (vertical) segment via core MoveWireEdge moves
    // it perpendicular, the neighbour segments stretch, everything stays
    // orthogonal and connected, and the transaction undoes/redoes exactly
    // (plan §4.4).
    let mut editor = SchematicEditor::default();
    let net = Uuid::new_v4();
    for (a, b) in [
        (Pos2::ZERO, Pos2::new(GRID_PX * 2.0, 0.0)),
        (
            Pos2::new(GRID_PX * 2.0, 0.0),
            Pos2::new(GRID_PX * 2.0, GRID_PX * 2.0),
        ),
        (
            Pos2::new(GRID_PX * 2.0, GRID_PX * 2.0),
            Pos2::new(GRID_PX * 4.0, GRID_PX * 2.0),
        ),
    ] {
        let mut seg = WireSegment::new(a, b, "DATA");
        seg.net_id = net;
        editor.wire_segments.push(seg);
    }
    assert!(editor.commit_projection());
    editor.clear_history();
    let before = exact_scene_signature(&editor);

    let mid = editor
        .wire_segments
        .iter()
        .find(|s| (s.start.x - s.end.x).abs() < 0.5 && (s.start.y - s.end.y).abs() > 0.5)
        .expect("a vertical middle segment")
        .id;

    editor.before_edit();
    assert!(editor.nudge_wire_segment(mid, Pos2::new(GRID_PX * 3.0, GRID_PX)));
    assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
    assert!(points_connected(
        &editor,
        Pos2::ZERO,
        Pos2::new(GRID_PX * 4.0, GRID_PX * 2.0)
    ));
    let after = exact_scene_signature(&editor);
    assert_ne!(after, before);

    editor.undo();
    assert_eq!(exact_scene_signature(&editor), before);
    editor.redo();
    assert_eq!(exact_scene_signature(&editor), after);
    assert_legacy_invariants(&editor);
}

#[test]
fn segment_nudge_onto_foreign_copper_does_not_connect() {
    // Binding ruling: nudging a segment so it crosses a foreign net's copper is
    // a pure crossing — no junction, no merge. A bent DATA wire's middle
    // (horizontal) segment is nudged down across a vertical GND wire.
    let mut editor = SchematicEditor::default();
    let data = Uuid::new_v4();
    for (a, b) in [
        (Pos2::ZERO, Pos2::new(0.0, GRID_PX * 4.0)),
        (
            Pos2::new(0.0, GRID_PX * 4.0),
            Pos2::new(GRID_PX * 4.0, GRID_PX * 4.0),
        ),
        (
            Pos2::new(GRID_PX * 4.0, GRID_PX * 4.0),
            Pos2::new(GRID_PX * 4.0, GRID_PX * 8.0),
        ),
    ] {
        let mut seg = WireSegment::new(a, b, "DATA");
        seg.net_id = data;
        editor.wire_segments.push(seg);
    }
    // A foreign vertical GND wire at x=2*GRID spanning the nudge landing band.
    let gnd = Uuid::new_v4();
    let mut foreign = WireSegment::new(
        Pos2::new(GRID_PX * 2.0, 0.0),
        Pos2::new(GRID_PX * 2.0, GRID_PX * 8.0),
        "GND",
    );
    foreign.net_id = gnd;
    editor.wire_segments.push(foreign);
    assert!(editor.commit_projection());
    editor.clear_history();
    let junctions_before = editor.junctions.len();

    let mid = editor
        .wire_segments
        .iter()
        .find(|s| {
            s.net == "DATA"
                && (s.start.y - s.end.y).abs() < 0.5
                && (s.start.x - s.end.x).abs() > 0.5
        })
        .expect("a horizontal DATA middle segment")
        .id;
    editor.before_edit();
    // Nudge the horizontal DATA segment down to y=2*GRID, straight across the GND
    // wire (a pure `+` crossing, no shared endpoint).
    assert!(editor.nudge_wire_segment(mid, Pos2::new(GRID_PX * 2.0, GRID_PX * 2.0)));
    assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
    assert_eq!(
        editor.junctions.len(),
        junctions_before,
        "an edge crossing foreign copper must never auto-connect"
    );
    // DATA and GND remain electrically distinct.
    let data_pin = Pos2::ZERO;
    let gnd_pin = Pos2::new(GRID_PX * 2.0, 0.0);
    assert!(!points_connected(&editor, data_pin, gnd_pin));
    assert_legacy_invariants(&editor);
}

#[test]
fn undo_redo_restores_exact_identity_and_topology() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 8.0, 0.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "DATA");
    assert!(editor.commit_projection());
    editor.clear_history();
    let before = exact_scene_signature(&editor);

    editor.before_edit();
    assert!(editor.move_symbol_by_delta("U2", Vec2::new(0.0, GRID_PX * 3.0)));
    assert!(editor.commit_projection());
    let after = exact_scene_signature(&editor);
    assert_ne!(after, before);

    editor.undo();
    assert_eq!(exact_scene_signature(&editor), before);
    editor.redo();
    assert_eq!(exact_scene_signature(&editor), after);
    assert_legacy_invariants(&editor);
}

#[test]
fn non_empty_document_json_save_load_preserves_compatibility_contract() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 8.0, 0.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "DATA");
    editor
        .junctions
        .push(Junction::at(Pos2::new(GRID_PX * 4.0, 0.0)));
    editor.net_labels.push(NetLabel {
        id: Uuid::new_v4(),
        name: "DATA".into(),
        pos: Pos2::new(GRID_PX * 4.0, 0.0),
        kind: NetLabelKind::Global,
        rotation_deg: 0.0,
    });
    editor.no_connects.push(NoConnect {
        id: Uuid::new_v4(),
        pos: symbol_pin_world(&editor.symbols[0], "L"),
    });
    editor.power_symbols.push(PowerSymbol {
        id: Uuid::new_v4(),
        name: "GND".into(),
        pos: Pos2::new(0.0, GRID_PX * 4.0),
    });
    editor.text_items.push(TextItem {
        id: Uuid::new_v4(),
        text: "fixture".into(),
        pos: Pos2::new(GRID_PX, GRID_PX * 5.0),
    });
    editor.bus_paths.push(crate::canvas::BusPathProj {
        id: Uuid::new_v4(),
        name: "ADDR[0..3]".into(),
        edges: vec![crate::canvas::BusEdgeProj {
            id: Uuid::new_v4(),
            start: Pos2::new(0.0, GRID_PX * 6.0),
            end: Pos2::new(GRID_PX * 4.0, GRID_PX * 6.0),
        }],
    });
    assert!(editor.commit_projection());

    let mut canonical = editor.core.export_v2().unwrap();
    canonical
        .lib_symbols
        .insert("Fixture:FourSide".into(), "(kicad_symbol_lib)".into());
    editor.core.publish_derived_v2(&canonical).unwrap();
    editor.restore_projection_from_core();
    let expected = exact_scene_signature(&editor);
    let mut document = SchematicDocument::empty();
    flush_active_sheet(&editor, &mut document, &HashMap::new());
    let json = serde_json::to_string_pretty(&document).expect("serialize non-empty document");
    let decoded: SchematicDocument =
        serde_json::from_str(&json).expect("deserialize non-empty document");
    assert_eq!(
        decoded.schema_version,
        tokito::models::SCHEMATIC_DOCUMENT_SCHEMA_VERSION
    );
    assert_eq!(
        decoded.lib_symbols.get("Fixture:FourSide"),
        Some(&"(kicad_symbol_lib)".to_string())
    );

    let mut loaded = SchematicEditor::default();
    hydrate_active_sheet(&mut loaded, &decoded, &editor.active_sheet_id).expect("loads");
    assert_eq!(exact_scene_signature(&loaded), expected);
    assert_legacy_invariants(&loaded);
}

#[test]
fn single_pin_terminal_wire_reroutes_orthogonally_on_symbol_drag() {
    // A wire from a symbol pin to a bare power terminal is a single-pin net:
    // `reroute_net` cannot rebuild it, so P2 reroutes+orthogonalizes it over the
    // core `route()` at commit (plan P2 single-pin-terminal deferral).
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![symbol("D1", Pos2::new(GRID_PX * 4.0, GRID_PX * 4.0))];
    let pin = symbol_pin_world(&editor.symbols[0], "R");
    let terminal = Pos2::new(GRID_PX * 9.0, GRID_PX * 4.0);
    let mut wire = WireSegment::new(pin, terminal, "GND");
    wire.start_pin = Some(PinEndpoint::of(&editor.symbols[0], "R"));
    editor.wire_segments = vec![wire];
    editor.power_symbols.push(PowerSymbol {
        id: Uuid::new_v4(),
        name: "GND".into(),
        pos: terminal,
    });
    assert!(editor.commit_projection());
    assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
    assert!(points_connected(
        &editor,
        symbol_pin_world(&editor.symbols[0], "R"),
        terminal
    ));

    // Drag the symbol down so its pin is no longer colinear with the terminal.
    assert!(editor.move_symbol_by_delta("D1", Vec2::new(0.0, GRID_PX * 3.0)));
    let moved_pin = symbol_pin_world(&editor.symbols[0], "R");
    assert!((moved_pin.y - GRID_PX * 7.0).abs() < 0.01);

    // The single-pin wire reroutes to the unmoved terminal, stays orthogonal and
    // connected, and keeps its pin anchor.
    assert!(!editor.wire_segments.is_empty());
    assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
    assert!(points_connected(&editor, moved_pin, terminal));
    assert!(
        editor.wire_segments.iter().any(|seg| {
            [seg.start_pin.as_ref(), seg.end_pin.as_ref()]
                .into_iter()
                .flatten()
                .any(|ep| ep.ref_des == "D1" && ep.pin_name == "R")
        }),
        "reroute must preserve the moved pin anchor"
    );

    // Dragging back to the origin restores a clean straight run — the reroute is
    // route-quality, not an accreting dogleg.
    assert!(editor.move_symbol_by_delta("D1", Vec2::new(0.0, -GRID_PX * 3.0)));
    let restored_pin = symbol_pin_world(&editor.symbols[0], "R");
    assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
    assert!(points_connected(&editor, restored_pin, terminal));
    assert_legacy_invariants(&editor);
}

#[test]
fn pin_to_pin_wires_do_not_auto_chain_through_third_pin() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("R1", Pos2::ZERO),
        symbol("R2", Pos2::new(0.0, GRID_PX * 8.0)),
        symbol("R3", Pos2::new(GRID_PX * 8.0, GRID_PX * 4.0)),
    ];
    let r1 = PinEndpoint::of(&editor.symbols[0], "R");
    let r2 = PinEndpoint::of(&editor.symbols[1], "R");
    let r3 = PinEndpoint::of(&editor.symbols[2], "R");

    editor.start_wire_from_pin(r1.clone());
    editor.finish_wire_at_pin(r2.clone(), "N1".into());
    let wires_after_first = editor.wire_segments.len();
    assert!(
        editor
            .wire_segments
            .iter()
            .any(|seg| seg.start_pin.as_ref() == Some(&r1) || seg.end_pin.as_ref() == Some(&r1)),
        "first pin pair should be wired"
    );
    assert!(!editor.wire_chain_active());
    assert!(editor.wire_drag_from.is_none());

    editor.finish_wire_at_pin(r3.clone(), "N2".into());
    assert_eq!(
        editor.wire_segments.len(),
        wires_after_first,
        "third pin click must start a fresh route, not extend the first"
    );
    assert_eq!(editor.wire_drag_from.as_ref(), Some(&r3));
    assert!(
        !editor.wire_segments.iter().any(|seg| {
            (seg.start_pin.as_ref() == Some(&r2) && seg.end_pin.as_ref() == Some(&r3))
                || (seg.start_pin.as_ref() == Some(&r3) && seg.end_pin.as_ref() == Some(&r2))
        }),
        "R2 and R3 must not be wired until a fourth pin completes the second pair"
    );
}

#[test]
fn pin_to_pin_route_commit_preserves_orthogonal_core_topology() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 8.0, GRID_PX * 4.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "ROUTE");
    assert!(editor.wire_segments.iter().all(segment_is_orthogonal));
    assert!(editor.commit_projection());
    let path_count: usize = editor
        .core
        .document()
        .sheets
        .values()
        .map(|sheet| sheet.wire_paths.len())
        .sum();
    assert!(
        path_count > 0,
        "core should materialize at least one wire path"
    );
    assert_legacy_invariants(&editor);
}

#[test]
fn human_and_ai_batches_publish_identical_core_transactions() {
    let mut source = SchematicEditor::default();
    source.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 8.0, 0.0)),
    ];
    route_between(&mut source, 0, "R", 1, "L", "DATA");
    assert!(source.commit_projection());
    let document = source.core.export_v2().unwrap();

    let mut human = SchematicEditor::default();
    hydrate_active_sheet(&mut human, &document, "root").expect("loads");
    human.before_edit();
    assert!(human.move_symbol_by_delta("U2", Vec2::new(0.0, GRID_PX * 2.0)));
    assert!(human.rotate_symbol_by_delta("U2", 90.0));
    assert!(human.commit_projection());

    let mut ai = SchematicEditor::default();
    hydrate_active_sheet(&mut ai, &document, "root").expect("loads");
    ai.before_edit();
    assert!(ai.move_symbol_by_delta("U2", Vec2::new(0.0, GRID_PX * 2.0)));
    assert!(ai.rotate_symbol_by_delta("U2", 90.0));
    assert!(ai.commit_projection());

    assert_eq!(
        serde_json::to_value(human.core.export_v2().unwrap()).unwrap(),
        serde_json::to_value(ai.core.export_v2().unwrap()).unwrap()
    );
    assert!(human.core.can_undo());
    assert!(ai.core.can_undo());
}

fn endpoint_has_pin(seg: &WireSegment, point: Pos2, is_start: bool) -> bool {
    if is_start {
        seg.start_pin.is_some() && seg.start.distance(point) <= VERTEX_JOIN_EPS
    } else {
        seg.end_pin.is_some() && seg.end.distance(point) <= VERTEX_JOIN_EPS
    }
}

fn endpoint_degree(editor: &SchematicEditor, point: Pos2) -> usize {
    editor
        .wire_segments
        .iter()
        .filter(|seg| {
            seg.start.distance(point) <= VERTEX_JOIN_EPS
                || seg.end.distance(point) <= VERTEX_JOIN_EPS
        })
        .count()
}

fn terminal_net_matches(segment_net: &str, terminal_net: &str) -> bool {
    let segment_net = segment_net.trim();
    let terminal_net = terminal_net.trim();
    segment_net.is_empty()
        || terminal_net.is_empty()
        || segment_net.eq_ignore_ascii_case(terminal_net)
}

fn is_named_terminal_for_net(editor: &SchematicEditor, point: Pos2, net: &str) -> bool {
    editor.power_symbols.iter().any(|power| {
        terminal_net_matches(net, &power.name) && power.pos.distance(point) <= VERTEX_JOIN_EPS
    }) || editor.net_labels.iter().any(|label| {
        terminal_net_matches(net, &label.name) && label.pos.distance(point) <= VERTEX_JOIN_EPS
    })
}

fn net_has_junction(editor: &SchematicEditor, net_id: Uuid) -> bool {
    editor.junctions.iter().any(|junction| {
        editor.wire_segments.iter().any(|seg| {
            seg.net_id == net_id
                && (junction.pos.distance(seg.start) <= VERTEX_JOIN_EPS
                    || junction.pos.distance(seg.end) <= VERTEX_JOIN_EPS)
        })
    })
}

/// Every wire endpoint must anchor to a pin, join another segment, or land on a
/// named terminal — never a dead end in open space.
fn assert_no_dangling_wire_endpoints(editor: &SchematicEditor) {
    for seg in &editor.wire_segments {
        for (point, is_start) in [(seg.start, true), (seg.end, false)] {
            if endpoint_has_pin(seg, point, is_start) {
                continue;
            }
            if is_named_terminal_for_net(editor, point, &seg.net) {
                continue;
            }
            if net_has_junction(editor, seg.net_id) {
                continue;
            }
            let degree = endpoint_degree(editor, point);
            assert!(
                degree > 1,
                "dangling wire endpoint at {:?} on net {} (degree {degree})",
                point,
                seg.net
            );
        }
    }
}

/// Mirrors `interaction.rs` select-tool drag: prepare once, many small deltas,
/// snap on release, then `commit_symbol_transforms`.
fn simulate_interaction_symbol_drag(
    editor: &mut SchematicEditor,
    ref_des: &str,
    total_delta: Vec2,
    steps: usize,
) {
    let moved_refs = HashSet::from([ref_des.to_string()]);
    editor.before_edit();
    editor.cancel_wire_tool();
    editor.prepare_wires_for_symbol_move(&moved_refs);
    let Some(idx) = editor.symbols.iter().position(|s| s.ref_des == ref_des) else {
        return;
    };
    let step = total_delta / steps.max(1) as f32;
    for _ in 0..steps.max(1) {
        editor.symbols[idx].pos += step;
        editor.sync_wires_after_symbol_move();
    }
    editor.symbols[idx].pos = editor.snap_world(editor.symbols[idx].pos);
    // Match interaction.rs: re-sync after the release snap before commit.
    editor.sync_wires_after_symbol_move();
    editor.dragging_sym = None;
    assert!(
        editor.commit_symbol_transforms(),
        "commit failed: {:?}",
        editor.last_core_error()
    );
}

// ---------------------------------------------------------------------------
// Canonical drag scenarios on the P1 core geometry engine (plan §6).
//
// These replace the 13 over-specific pre-engine drag repros and the 4 legacy
// pipeline-ordering fixtures (agent_live_r1_drag, merged_signal_nets,
// second_force_rebuild, through_wire/sw_r_only_loop). Connectivity now derives
// only from stable anchors, and the whole commit (transform -> reroute ->
// junctions -> simplify) runs once inside the core, so the corrupted mid-gesture
// states those fixtures pinned are structurally unreachable (plan §2.4, §6).
// ---------------------------------------------------------------------------

/// World position of a symbol pin, looked up by refdes.
fn ref_pin(editor: &SchematicEditor, ref_des: &str, pin: &str) -> Pos2 {
    let sym = editor
        .symbols
        .iter()
        .find(|s| s.ref_des == ref_des)
        .expect("symbol present");
    symbol_pin_world(sym, pin)
}

/// Mirrors `interaction.rs` marquee multi-select drag: co-move every selected
/// symbol by the same delta and commit once as a batched `MoveSymbols`.
fn simulate_multi_symbol_drag(editor: &mut SchematicEditor, refs: &[&str], delta: Vec2) {
    let moved_refs: HashSet<String> = refs.iter().map(|r| r.to_string()).collect();
    editor.selected_syms = moved_refs.clone();
    editor.selected_sym = refs.first().map(|r| r.to_string());
    editor.before_edit();
    editor.cancel_wire_tool();
    editor.prepare_wires_for_symbol_move(&moved_refs);
    for r in refs {
        if let Some(idx) = editor.symbols.iter().position(|s| &s.ref_des == r) {
            editor.symbols[idx].pos = editor.snap_world(editor.symbols[idx].pos + delta);
        }
    }
    editor.sync_wires_after_symbol_move();
    assert!(
        editor.commit_symbol_transforms(),
        "multi-drag commit failed: {:?}",
        editor.last_core_error()
    );
}

/// Three "resistors" (T = top terminal, B = bottom terminal) wired into a top
/// bus (net TOP) and a bottom bus (net BOT), committed and history-cleared.
fn parallel_bank() -> SchematicEditor {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("R1", Pos2::new(0.0, GRID_PX * 8.0)),
        symbol("R2", Pos2::new(GRID_PX * 8.0, GRID_PX * 8.0)),
        symbol("R3", Pos2::new(GRID_PX * 16.0, GRID_PX * 8.0)),
    ];
    route_between(&mut editor, 0, "T", 1, "T", "TOP");
    route_between(&mut editor, 1, "T", 2, "T", "TOP");
    route_between(&mut editor, 0, "B", 1, "B", "BOT");
    route_between(&mut editor, 1, "B", 2, "B", "BOT");
    assert!(editor.commit_projection());
    editor.clear_history();
    editor
}

#[test]
fn canonical_parallel_bank_drag_keeps_nets_connected_and_distinct() {
    let mut editor = parallel_bank();

    // Drag the middle resistor down between the others (parallel -> series-ish).
    simulate_interaction_symbol_drag(&mut editor, "R2", Vec2::new(0.0, GRID_PX * 6.0), 6);

    // Both buses still thread all three parts, from anchors, after the reroute.
    assert!(
        points_connected(
            &editor,
            ref_pin(&editor, "R1", "T"),
            ref_pin(&editor, "R3", "T")
        ),
        "TOP bus stays connected across the moved R2"
    );
    assert!(
        points_connected(
            &editor,
            ref_pin(&editor, "R1", "B"),
            ref_pin(&editor, "R3", "B")
        ),
        "BOT bus stays connected across the moved R2"
    );
    // TOP and BOT remain electrically distinct (no accidental merge/short).
    assert!(
        !points_connected(
            &editor,
            ref_pin(&editor, "R1", "T"),
            ref_pin(&editor, "R1", "B")
        ),
        "TOP and BOT must not merge"
    );
    assert_legacy_invariants(&editor);
    assert_no_dangling_wire_endpoints(&editor);
}

#[test]
fn canonical_drag_out_and_back_is_idempotent() {
    let mut editor = parallel_bank();
    // Settle onto the engine by dragging R2 into place; capture that route.
    simulate_interaction_symbol_drag(&mut editor, "R2", Vec2::new(0.0, GRID_PX * 4.0), 4);
    let settled = exact_scene_signature(&editor);

    // Drag away and back to the same spot: the reroute must be idempotent, so
    // the geometry is byte-identical to the first settled route.
    simulate_interaction_symbol_drag(&mut editor, "R2", Vec2::new(0.0, GRID_PX * 6.0), 6);
    simulate_interaction_symbol_drag(&mut editor, "R2", Vec2::new(0.0, -GRID_PX * 6.0), 6);

    assert_eq!(
        exact_scene_signature(&editor),
        settled,
        "dragging out and back is byte-identical geometry (idempotent reroute)"
    );
    assert_legacy_invariants(&editor);
}

#[test]
fn canonical_move_does_not_disturb_non_incident_net() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::new(0.0, 0.0)),
        symbol("U2", Pos2::new(GRID_PX * 6.0, 0.0)),
        symbol("U3", Pos2::new(0.0, GRID_PX * 10.0)),
        symbol("U4", Pos2::new(GRID_PX * 6.0, GRID_PX * 10.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "A");
    let net_b = route_between(&mut editor, 2, "R", 3, "L", "B");
    assert!(editor.commit_projection());
    editor.clear_history();

    let b_start = ref_pin(&editor, "U3", "R");
    let b_end = ref_pin(&editor, "U4", "L");

    // Move a symbol on net A only.
    simulate_interaction_symbol_drag(&mut editor, "U1", Vec2::new(0.0, -GRID_PX * 4.0), 4);

    // Net A followed the move; net B is completely untouched.
    assert!(
        points_connected(
            &editor,
            ref_pin(&editor, "U1", "R"),
            ref_pin(&editor, "U2", "L")
        ),
        "net A stays connected through the move"
    );
    assert!(
        points_connected_on_net(&editor, "B", b_start, b_end),
        "non-incident net B is preserved verbatim"
    );
    assert!(
        !points_connected(&editor, ref_pin(&editor, "U1", "R"), b_start),
        "the move must not merge net A into net B"
    );
    let _ = net_b;
    assert_legacy_invariants(&editor);
    assert_no_dangling_wire_endpoints(&editor);
}

#[test]
fn canonical_far_drag_series_chain_keeps_hops_distinct() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("R1", Pos2::new(0.0, 0.0)),
        symbol("R2", Pos2::new(GRID_PX * 6.0, 0.0)),
        symbol("R3", Pos2::new(GRID_PX * 12.0, 0.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "N1");
    route_between(&mut editor, 1, "R", 2, "L", "N2");
    assert!(editor.commit_projection());
    editor.clear_history();

    simulate_interaction_symbol_drag(&mut editor, "R2", Vec2::new(0.0, GRID_PX * 10.0), 10);

    assert!(
        points_connected(
            &editor,
            ref_pin(&editor, "R1", "R"),
            ref_pin(&editor, "R2", "L")
        ),
        "R1-R2 hop survives the far drag"
    );
    assert!(
        points_connected(
            &editor,
            ref_pin(&editor, "R2", "R"),
            ref_pin(&editor, "R3", "L")
        ),
        "R2-R3 hop survives the far drag"
    );
    assert!(
        !points_connected(
            &editor,
            ref_pin(&editor, "R1", "R"),
            ref_pin(&editor, "R3", "L")
        ),
        "the two hops stay on distinct nets (no collapse into one loop)"
    );
    assert_legacy_invariants(&editor);
    assert_no_dangling_wire_endpoints(&editor);
}

#[test]
fn canonical_multidrag_pure_translates_interconnect() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::new(0.0, 0.0)),
        symbol("U2", Pos2::new(GRID_PX * 6.0, 0.0)),
    ];
    // A single straight horizontal interconnect between the two co-moved parts.
    route_between(&mut editor, 0, "R", 1, "L", "LINK");
    assert!(editor.commit_projection());
    editor.clear_history();

    simulate_multi_symbol_drag(&mut editor, &["U1", "U2"], Vec2::new(0.0, GRID_PX * 4.0));

    // Co-moving both endpoints by the same delta translates the interconnect:
    // both pins land at the new row, the wire stays connected, and (being a
    // straight run) it never picks up a dogleg.
    let u1_r = ref_pin(&editor, "U1", "R");
    let u2_l = ref_pin(&editor, "U2", "L");
    assert_eq!(u1_r.y, GRID_PX * 4.0, "U1 pin translated to the new row");
    assert_eq!(u2_l.y, GRID_PX * 4.0, "U2 pin translated to the new row");
    assert!(
        points_connected(&editor, u1_r, u2_l),
        "co-moved interconnect stays connected"
    );
    assert!(
        editor
            .wire_segments
            .iter()
            .all(|seg| (seg.start.y - GRID_PX * 4.0).abs() < 0.5
                && (seg.end.y - GRID_PX * 4.0).abs() < 0.5),
        "the interconnect stays a straight translated run (no dogleg)"
    );
    assert_legacy_invariants(&editor);
    assert_no_dangling_wire_endpoints(&editor);
}

#[test]
fn canonical_rotate_and_mirror_reroute_attached_wires() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U0", Pos2::new(GRID_PX * 8.0, GRID_PX * 8.0)),
        symbol("UL", Pos2::new(0.0, GRID_PX * 8.0)),
        symbol("UT", Pos2::new(GRID_PX * 8.0, 0.0)),
    ];
    route_between(&mut editor, 0, "L", 1, "R", "WL");
    route_between(&mut editor, 0, "T", 2, "B", "WT");
    assert!(editor.commit_projection());
    editor.clear_history();

    editor.clear_selection();
    editor.selected_syms.insert("U0".into());
    editor.selected_sym = Some("U0".into());
    editor.rotate_selected_symbols(90.0);
    editor.mirror_selected_symbols_x();

    // Both attached nets survive the rotate+mirror, rebuilt from the pin anchors.
    assert!(
        points_connected(
            &editor,
            ref_pin(&editor, "U0", "L"),
            ref_pin(&editor, "UL", "R")
        ),
        "left net stays connected after rotate+mirror"
    );
    assert!(
        points_connected(
            &editor,
            ref_pin(&editor, "U0", "T"),
            ref_pin(&editor, "UT", "B")
        ),
        "top net stays connected after rotate+mirror"
    );
    assert_legacy_invariants(&editor);
    assert_no_dangling_wire_endpoints(&editor);
}

// --- P3 clipboard fixtures (#301): the CanvasClipboard must round-trip every
// object kind, mint fresh ids, and leave the copy independent of the original.

#[test]
fn copy_a_labeled_net_and_paste_preserves_the_label() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 8.0, 0.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "DATA");
    editor.net_labels.push(NetLabel {
        id: Uuid::new_v4(),
        name: "DATA".into(),
        pos: Pos2::new(GRID_PX * 4.0, 0.0),
        kind: NetLabelKind::Global,
        rotation_deg: 0.0,
    });
    assert!(editor.commit_projection());

    // Select the whole labeled net (both symbols, the wire, the label).
    editor.selected_syms.insert("U1".into());
    editor.selected_syms.insert("U2".into());
    for seg in &editor.wire_segments {
        editor.selected_segments.insert(seg.id);
    }
    editor.selected_net_labels.insert(0);

    assert!(editor.copy_selection());
    let pasted = editor.paste_clipboard();
    assert!(pasted > 0, "paste inserted objects");
    assert!(
        editor.commit_projection(),
        "paste commits as one core transaction"
    );

    // The label survived the round-trip: both the original and the pasted copy
    // are present and carry the same net name (the pre-P3 clipboard dropped it).
    assert_eq!(editor.net_labels.len(), 2, "label was copied, not dropped");
    assert!(editor.net_labels.iter().all(|label| label.name == "DATA"));
    assert_legacy_invariants(&editor);
}

#[test]
fn duplicate_preserves_annotations() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![symbol("U1", Pos2::ZERO)];
    editor.net_labels.push(NetLabel {
        id: Uuid::new_v4(),
        name: "CLK".into(),
        pos: Pos2::new(GRID_PX * 2.0, 0.0),
        kind: NetLabelKind::Local,
        rotation_deg: 0.0,
    });
    editor.power_symbols.push(PowerSymbol {
        id: Uuid::new_v4(),
        name: "GND".into(),
        pos: Pos2::new(0.0, GRID_PX * 4.0),
    });
    editor
        .junctions
        .push(Junction::at(Pos2::new(GRID_PX * 2.0, 0.0)));
    editor.no_connects.push(NoConnect {
        id: Uuid::new_v4(),
        pos: Pos2::new(GRID_PX, GRID_PX),
    });
    editor.text_items.push(TextItem {
        id: Uuid::new_v4(),
        text: "note".into(),
        pos: Pos2::new(GRID_PX, GRID_PX * 5.0),
    });
    // P5 buses: a real routed bus plus a ripper tapping one of its members —
    // both must duplicate like every other annotation kind (P3a guarantee).
    editor.bus_paths.push(crate::canvas::BusPathProj {
        id: Uuid::new_v4(),
        name: "ADDR[0..3]".into(),
        edges: vec![crate::canvas::BusEdgeProj {
            id: Uuid::new_v4(),
            start: Pos2::new(0.0, GRID_PX * 6.0),
            end: Pos2::new(GRID_PX * 4.0, GRID_PX * 6.0),
        }],
    });
    editor.open_ripper_picker(0, Pos2::new(GRID_PX * 2.0, GRID_PX * 6.0));
    assert!(editor.place_ripper("ADDR1"));
    assert!(editor.commit_projection());

    // Select everything, then duplicate (+2 grid, the Cmd+D offset).
    editor.selected_syms.insert("U1".into());
    editor.selected_net_labels.insert(0);
    editor.selected_power_symbols.insert(0);
    editor.selected_junctions.insert(0);
    editor.selected_no_connects.insert(0);
    editor.selected_text_items.insert(0);
    editor.selected_bus_paths.insert(0);
    editor.selected_bus_entries.insert(0);

    let n = editor.duplicate_selected_symbols(Vec2::new(GRID_PX * 2.0, 0.0));
    assert_eq!(n, 8, "every selected object kind is duplicated");
    assert!(
        editor.commit_projection(),
        "duplicate commits as one core transaction"
    );

    // Every annotation kind doubled — not just the symbol.
    assert_eq!(editor.symbols.len(), 2);
    assert_eq!(editor.net_labels.len(), 2);
    assert_eq!(editor.power_symbols.len(), 2);
    assert_eq!(editor.junctions.len(), 2);
    assert_eq!(editor.no_connects.len(), 2);
    assert_eq!(editor.text_items.len(), 2);
    assert_eq!(editor.bus_paths.len(), 2, "the bus duplicated");
    assert_eq!(editor.bus_entries.len(), 2, "the ripper duplicated");
    // The duplicated ripper taps the DUPLICATED bus, not the original.
    let (bus_a, bus_b) = (editor.bus_paths[0].id, editor.bus_paths[1].id);
    let (tap_a, tap_b) = (editor.bus_entries[0].bus, editor.bus_entries[1].bus);
    assert_ne!(bus_a, bus_b, "the copy is an independent bus");
    assert!(
        (tap_a == bus_a && tap_b == bus_b) || (tap_a == bus_b && tap_b == bus_a),
        "each ripper taps its own bus copy"
    );
    assert_legacy_invariants(&editor);
}

// A ripper copied WITHOUT its bus cannot be pasted (the core rejects a
// dangling `BusEntry.bus` reference), so it is dropped — but the drop must be
// counted for the app to toast, never silent. Reachable via marquee, which
// selects a ripper by its wire point without needing the whole bus enclosed.
#[test]
fn duplicate_ripper_without_bus_records_skip() {
    let mut editor = SchematicEditor::default();
    editor.bus_paths.push(crate::canvas::BusPathProj {
        id: Uuid::new_v4(),
        name: "ADDR[0..3]".into(),
        edges: vec![crate::canvas::BusEdgeProj {
            id: Uuid::new_v4(),
            start: Pos2::new(0.0, GRID_PX * 6.0),
            end: Pos2::new(GRID_PX * 4.0, GRID_PX * 6.0),
        }],
    });
    editor.open_ripper_picker(0, Pos2::new(GRID_PX * 2.0, GRID_PX * 6.0));
    assert!(editor.place_ripper("ADDR1"));
    assert!(editor.commit_projection());

    // The marquee asymmetry: ripper selected, its bus not.
    editor.selected_bus_entries.insert(0);

    let n = editor.duplicate_selected_symbols(Vec2::new(GRID_PX * 2.0, 0.0));
    assert_eq!(n, 0, "a bus-less ripper pastes nothing");
    assert_eq!(editor.bus_entries.len(), 1, "the dangling copy was dropped");
    assert_eq!(
        editor.take_paste_ripper_skips(),
        1,
        "the drop is recorded for the toast"
    );
    assert_eq!(editor.take_paste_ripper_skips(), 0, "taken once");
    assert_legacy_invariants(&editor);
}

#[test]
fn paste_mints_fresh_ids() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![symbol("U1", Pos2::ZERO)];
    editor.net_labels.push(NetLabel {
        id: Uuid::new_v4(),
        name: "CLK".into(),
        pos: Pos2::new(GRID_PX * 2.0, 0.0),
        kind: NetLabelKind::Local,
        rotation_deg: 0.0,
    });
    editor.power_symbols.push(PowerSymbol {
        id: Uuid::new_v4(),
        name: "GND".into(),
        pos: Pos2::new(0.0, GRID_PX * 4.0),
    });
    assert!(editor.commit_projection());

    let orig_sym_uid = editor.symbols[0].uid;
    let orig_label_id = editor.net_labels[0].id;
    let orig_power_id = editor.power_symbols[0].id;

    editor.selected_syms.insert("U1".into());
    editor.selected_net_labels.insert(0);
    editor.selected_power_symbols.insert(0);

    assert!(editor.copy_selection());
    assert!(editor.paste_clipboard() > 0);
    assert!(editor.commit_projection());

    // Fresh ids everywhere — no id collides with its original.
    assert_eq!(editor.symbols.len(), 2);
    assert_ne!(editor.symbols[0].uid, editor.symbols[1].uid);
    assert!(
        editor
            .symbols
            .iter()
            .filter(|s| s.uid == orig_sym_uid)
            .count()
            <= 1
    );
    assert_eq!(editor.net_labels.len(), 2);
    assert_ne!(editor.net_labels[0].id, editor.net_labels[1].id);
    assert_eq!(editor.power_symbols.len(), 2);
    assert_ne!(editor.power_symbols[0].id, editor.power_symbols[1].id);

    // The pasted refdes is distinct, so deleting the original leaves the copy.
    let pasted_ref = editor
        .symbols
        .iter()
        .find(|s| s.uid != orig_sym_uid)
        .map(|s| s.ref_des.clone())
        .expect("pasted symbol");
    assert_ne!(pasted_ref, "U1");
    let _ = (orig_label_id, orig_power_id);

    editor.clear_selection();
    editor.selected_syms.insert("U1".into());
    editor.selected_net_labels.insert(0);
    editor.selected_power_symbols.insert(0);
    assert!(editor.delete_selected());
    assert!(editor.commit_projection());

    // The copy is untouched by deleting the original.
    assert!(editor.symbols.iter().any(|s| s.ref_des == pasted_ref));
    assert_eq!(editor.net_labels.len(), 1);
    assert_eq!(editor.power_symbols.len(), 1);
    assert_legacy_invariants(&editor);
}

// P4 hierarchy: sheet symbols and hierarchical ports survive the native
// commit_projection round-trip (flush -> v2 -> core -> reproject).
#[test]
fn p4_sheet_symbol_and_port_round_trip_through_commit_projection() {
    use crate::canvas::{HierPortProj, SheetPinProj, SheetSymbolProj};
    use tokito::models::{PageSize, PortDirection, SheetPinSide};

    let mut editor = SchematicEditor::default();
    // A child sheet must exist in the canonical core before a sheet symbol can
    // reference it, so add it and publish first.
    editor.sheets.push(super::state::SheetInfo::new_named(
        "child".to_string(),
        "Child".to_string(),
        PageSize::a4_landscape(),
    ));
    assert!(editor.commit_projection());
    assert!(editor
        .core
        .document()
        .sheets
        .contains_key(&tokito_schematic_core::SheetId::new("child")));

    // Place a sheet symbol on the active (root) sheet referencing "child", plus a
    // hierarchical port.
    editor.sheet_symbols.push(SheetSymbolProj {
        id: Uuid::new_v4(),
        child_sheet_id: "child".to_string(),
        child_name: "Child".to_string(),
        pos: Pos2::new(400.0, 400.0),
        body_min: Vec2::new(0.0, 0.0),
        body_max: Vec2::new(240.0, 160.0),
        pins: vec![SheetPinProj {
            id: Uuid::new_v4(),
            name: "DATA".to_string(),
            direction: PortDirection::Bidirectional,
            side: SheetPinSide::Left,
            offset: Vec2::new(0.0, 80.0),
        }],
    });
    editor.hier_ports.push(HierPortProj {
        id: Uuid::new_v4(),
        name: "CLK".to_string(),
        direction: PortDirection::Input,
        pos: Pos2::new(200.0, 200.0),
        orientation: tokito::models::PinOrientation::Right,
    });
    assert!(editor.commit_projection());

    // After the reproject the objects survive with their fields intact.
    assert_eq!(editor.sheet_symbols.len(), 1);
    let ss = &editor.sheet_symbols[0];
    assert_eq!(ss.child_sheet_id, "child");
    assert_eq!(ss.pins.len(), 1);
    assert_eq!(ss.pins[0].name, "DATA");
    assert_eq!(ss.pos, Pos2::new(400.0, 400.0));
    assert_eq!(editor.hier_ports.len(), 1);
    assert_eq!(editor.hier_ports[0].name, "CLK");
    assert_eq!(editor.hier_ports[0].pos, Pos2::new(200.0, 200.0));

    // The canonical core carries the real objects (not fake labels).
    let root = &editor.core.document().sheets[&tokito_schematic_core::SheetId::new("root")];
    assert_eq!(root.sheet_symbols.len(), 1);
    assert_eq!(root.hierarchical_ports.len(), 1);
}

// P4 hierarchy: a wire drawn from a component pin onto a sheet-symbol pin
// carries the SheetPin anchor through the commit_projection round-trip and
// unifies the component pin with the sheet pin in the canonical core.
#[test]
fn p4_wire_onto_sheet_pin_carries_anchor_and_unifies() {
    use crate::canvas::{HierAnchorRef, SheetPinProj, SheetSymbolProj};
    use tokito::models::{PageSize, PortDirection, SheetPinSide};

    let mut editor = SchematicEditor::default();
    editor.sheets.push(super::state::SheetInfo::new_named(
        "child".to_string(),
        "Child".to_string(),
        PageSize::a4_landscape(),
    ));
    assert!(editor.commit_projection());

    // Component R1 with pin "R" at (300, 480).
    editor.symbols.push(symbol("R1", Pos2::new(260.0, 480.0)));
    let r1_r = crate::canvas::symbol_pin_world(&editor.symbols[0], "R");
    assert_eq!(r1_r, Pos2::new(300.0, 480.0));

    // Sheet symbol at (400, 400); pin "DATA" (Left) at abs (400, 480).
    let ss_id = Uuid::new_v4();
    let pin_id = Uuid::new_v4();
    editor.sheet_symbols.push(SheetSymbolProj {
        id: ss_id,
        child_sheet_id: "child".to_string(),
        child_name: "Child".to_string(),
        pos: Pos2::new(400.0, 400.0),
        body_min: Vec2::new(0.0, 0.0),
        body_max: Vec2::new(240.0, 160.0),
        pins: vec![SheetPinProj {
            id: pin_id,
            name: "DATA".to_string(),
            direction: PortDirection::Bidirectional,
            side: SheetPinSide::Left,
            offset: Vec2::new(0.0, 80.0),
        }],
    });

    // Wire R1.R -> sheet pin, end anchored to the sheet pin.
    let mut wire = WireSegment::new(r1_r, Pos2::new(400.0, 480.0), "DATA");
    wire.start_pin = Some(PinEndpoint::of(&editor.symbols[0], "R"));
    wire.end_hier = Some(HierAnchorRef::SheetPin {
        sheet_symbol: ss_id,
        pin: pin_id,
    });
    editor.wire_segments.push(wire);
    assert!(editor.commit_projection());

    // The anchor survives the reproject.
    assert!(editor.wire_segments.iter().any(|w| w.end_hier
        == Some(HierAnchorRef::SheetPin {
            sheet_symbol: ss_id,
            pin: pin_id,
        })));

    // The component pin and the sheet pin resolve to ONE net (unify), and the
    // sheet pin bound with no unbound diagnostic for it.
    let snapshot = editor.core.connectivity();
    let net = snapshot.sheet_pin_nets.get(&(
        tokito_schematic_core::SheetSymbolId::new(ss_id),
        tokito_schematic_core::SheetPinId::new(pin_id),
    ));
    assert!(net.is_some(), "sheet pin must land on a net");
    let resolved = &snapshot.nets[net.unwrap()];
    assert!(
        !resolved.pins.is_empty(),
        "the wired component pin shares the sheet pin's net"
    );
}

// P4 hierarchy: dragging a sheet symbol keeps its anchored wire attached — the
// wire endpoint follows the moved pin and settles at the single commit.
#[test]
fn p4_sheet_symbol_drag_keeps_anchored_wire_attached() {
    use crate::canvas::{HierAnchorRef, SheetPinProj, SheetSymbolProj};
    use tokito::models::{PageSize, PortDirection, SheetPinSide};

    let mut editor = SchematicEditor::default();
    editor.sheets.push(super::state::SheetInfo::new_named(
        "child".to_string(),
        "Child".to_string(),
        PageSize::a4_landscape(),
    ));
    assert!(editor.commit_projection());

    let ss_id = Uuid::new_v4();
    let pin_id = Uuid::new_v4();
    editor.sheet_symbols.push(SheetSymbolProj {
        id: ss_id,
        child_sheet_id: "child".to_string(),
        child_name: "Child".to_string(),
        pos: Pos2::new(400.0, 400.0),
        body_min: Vec2::new(0.0, 0.0),
        body_max: Vec2::new(240.0, 160.0),
        pins: vec![SheetPinProj {
            id: pin_id,
            name: "DATA".to_string(),
            direction: PortDirection::Bidirectional,
            side: SheetPinSide::Left,
            offset: Vec2::new(0.0, 80.0),
        }],
    });
    let mut wire = WireSegment::new(Pos2::new(200.0, 480.0), Pos2::new(400.0, 480.0), "DATA");
    wire.end_hier = Some(HierAnchorRef::SheetPin {
        sheet_symbol: ss_id,
        pin: pin_id,
    });
    editor.wire_segments.push(wire);
    assert!(editor.commit_projection());

    // Drag the sheet symbol right by 40 and settle.
    editor.drag_sheet_symbol_by_delta(0, Vec2::new(40.0, 0.0));
    editor.finish_sheet_symbol_drag(0);
    assert!(editor.commit_projection());

    // The sheet pin moved to (440, 480); the anchored wire end followed it.
    let ss = &editor.sheet_symbols[0];
    assert_eq!(ss.pos, Pos2::new(440.0, 400.0));
    let pin_world = ss.pin_pos(&ss.pins[0]);
    assert_eq!(pin_world, Pos2::new(440.0, 480.0));
    assert!(
        editor
            .wire_segments
            .iter()
            .any(|w| w.end_hier.is_some() && w.end.distance(pin_world) < 0.5),
        "the anchored wire endpoint stayed attached to the moved sheet pin"
    );
}

// P4 hierarchy: a sheet pin whose name has no matching child port surfaces an
// UnboundSheetPin diagnostic in the connectivity snapshot.
#[test]
fn p4_unbound_sheet_pin_surfaces_diagnostic() {
    use crate::canvas::{SheetPinProj, SheetSymbolProj};
    use tokito::models::{PageSize, PortDirection, SheetPinSide};

    let mut editor = SchematicEditor::default();
    editor.sheets.push(super::state::SheetInfo::new_named(
        "child".to_string(),
        "Child".to_string(),
        PageSize::a4_landscape(),
    ));
    assert!(editor.commit_projection());

    let ss_id = Uuid::new_v4();
    let pin_id = Uuid::new_v4();
    editor.sheet_symbols.push(SheetSymbolProj {
        id: ss_id,
        child_sheet_id: "child".to_string(),
        child_name: "Child".to_string(),
        pos: Pos2::new(400.0, 400.0),
        body_min: Vec2::new(0.0, 0.0),
        body_max: Vec2::new(240.0, 160.0),
        pins: vec![SheetPinProj {
            id: pin_id,
            name: "NOPE".to_string(),
            direction: PortDirection::Bidirectional,
            side: SheetPinSide::Left,
            offset: Vec2::new(0.0, 80.0),
        }],
    });
    assert!(editor.commit_projection());

    let snapshot = editor.core.connectivity();
    assert!(
        snapshot.diagnostics.iter().any(|d| matches!(
            d,
            tokito_schematic_core::ConnectivityDiagnostic::UnboundSheetPin { name, .. }
                if name == "NOPE"
        )),
        "an unbound sheet pin must surface UnboundSheetPin: {:?}",
        snapshot.diagnostics
    );
}

// P4 (M2): deleting a sheet symbol with an anchored wire drops the wire's
// hier-anchor (endpoint becomes loose geometry) instead of orphaning it, and
// the projection still commits cleanly (no dangling reference in the core).
#[test]
fn p4_deleting_sheet_symbol_drops_anchor_not_the_wire() {
    use crate::canvas::{HierAnchorRef, SheetPinProj, SheetSymbolProj};
    use tokito::models::{PageSize, PortDirection, SheetPinSide};

    let mut editor = SchematicEditor::default();
    editor.sheets.push(super::state::SheetInfo::new_named(
        "child".to_string(),
        "Child".to_string(),
        PageSize::a4_landscape(),
    ));
    assert!(editor.commit_projection());

    let ss_id = Uuid::new_v4();
    let pin_id = Uuid::new_v4();
    editor.sheet_symbols.push(SheetSymbolProj {
        id: ss_id,
        child_sheet_id: "child".to_string(),
        child_name: "Child".to_string(),
        pos: Pos2::new(400.0, 400.0),
        body_min: Vec2::new(0.0, 0.0),
        body_max: Vec2::new(240.0, 160.0),
        pins: vec![SheetPinProj {
            id: pin_id,
            name: "DATA".to_string(),
            direction: PortDirection::Bidirectional,
            side: SheetPinSide::Left,
            offset: Vec2::new(0.0, 80.0),
        }],
    });
    let mut wire = WireSegment::new(Pos2::new(200.0, 480.0), Pos2::new(400.0, 480.0), "DATA");
    wire.end_hier = Some(HierAnchorRef::SheetPin {
        sheet_symbol: ss_id,
        pin: pin_id,
    });
    let wire_id = wire.id;
    editor.wire_segments.push(wire);
    assert!(editor.commit_projection());

    // Select and delete the sheet symbol.
    editor.clear_selection();
    editor.selected_sheet_symbols.insert(0);
    editor.selected_sheet_symbol = Some(0);
    assert!(editor.delete_selected());
    assert!(editor.commit_projection(), "projection must still be valid");

    // The sheet symbol is gone; the wire survives with its anchor cleared.
    assert!(editor.sheet_symbols.is_empty());
    let survivor = editor.wire_segments.iter().find(|w| w.id == wire_id);
    assert!(
        survivor.is_some(),
        "the wire is not deleted with the symbol"
    );
    assert!(
        survivor.unwrap().end_hier.is_none(),
        "the dangling hier-anchor was dropped to loose geometry"
    );
    // No sheet symbols or dangling sheet-pin nets remain in the core.
    assert!(editor.core.connectivity().sheet_pin_nets.is_empty());
}

// P4 (M2): deleting a hierarchical port drops any wire Port anchor to it.
#[test]
fn p4_deleting_hier_port_drops_port_anchor() {
    use crate::canvas::HierAnchorRef;
    use tokito::models::PortDirection;

    let mut editor = SchematicEditor::default();
    let port_id = Uuid::new_v4();
    editor.hier_ports.push(crate::canvas::HierPortProj {
        id: port_id,
        name: "CLK".to_string(),
        direction: PortDirection::Input,
        pos: Pos2::new(200.0, 200.0),
        orientation: tokito::models::PinOrientation::Right,
    });
    let mut wire = WireSegment::new(Pos2::new(200.0, 200.0), Pos2::new(360.0, 200.0), "CLK");
    wire.start_hier = Some(HierAnchorRef::Port(port_id));
    let wire_id = wire.id;
    editor.wire_segments.push(wire);
    assert!(editor.commit_projection());

    editor.clear_selection();
    editor.selected_hier_ports.insert(0);
    editor.selected_hier_port = Some(0);
    assert!(editor.delete_selected());
    assert!(editor.commit_projection());

    assert!(editor.hier_ports.is_empty());
    let survivor = editor
        .wire_segments
        .iter()
        .find(|w| w.id == wire_id)
        .unwrap();
    assert!(survivor.start_hier.is_none());
    assert!(editor.core.connectivity().port_nets.is_empty());
}

// P5 (bus): a routed bus, a ripper tapping one member, and a wire on the ripper
// round-trip through the native projection (flush -> commit -> core -> re-project)
// and the wire joins the tapped member's net through the core Anchor::BusEntry.
#[test]
fn p5_bus_ripper_wire_round_trips_through_projection() {
    use crate::canvas::{BusEdgeProj, BusEntryProj, BusPathProj, HierAnchorRef};

    let mut editor = SchematicEditor::default();
    let bus_id = Uuid::new_v4();
    let edge_id = Uuid::new_v4();
    editor.bus_paths.push(BusPathProj {
        id: bus_id,
        name: "DATA[0..3]".to_string(),
        edges: vec![BusEdgeProj {
            id: edge_id,
            start: Pos2::new(200.0, 200.0),
            end: Pos2::new(600.0, 200.0),
        }],
    });
    let ripper_id = Uuid::new_v4();
    editor.bus_entries.push(BusEntryProj {
        id: ripper_id,
        bus: bus_id,
        member: "DATA3".to_string(),
        bus_point: Pos2::new(280.0, 200.0),
        wire_point: Pos2::new(280.0, 240.0),
    });
    let mut wire = WireSegment::new(Pos2::new(280.0, 240.0), Pos2::new(280.0, 320.0), "DATA3");
    wire.start_hier = Some(HierAnchorRef::BusEntry(ripper_id));
    editor.wire_segments.push(wire);
    assert!(editor.commit_projection());

    // Core holds the migrated-shape bus path + ripper after commit.
    let doc = editor.core.document();
    let sheet = doc.sheets.values().next().expect("root sheet");
    assert_eq!(sheet.bus_paths.len(), 1, "bus path published to core");
    assert_eq!(sheet.bus_entries.len(), 1, "ripper published to core");

    // Connectivity: the ripper's wire joins the DATA3 member net.
    let conn = editor.core.connectivity();
    assert_eq!(conn.bus_entry_nets.len(), 1);
    let net = *conn.bus_entry_nets.values().next().unwrap();
    assert_eq!(
        conn.nets[&net].name.as_deref(),
        Some("DATA3"),
        "the wire is named for the tapped member"
    );

    // Re-projected: the bus + ripper survive the commit round-trip.
    assert_eq!(editor.bus_paths.len(), 1, "bus path survives re-projection");
    assert_eq!(editor.bus_entries.len(), 1, "ripper survives re-projection");
    assert_eq!(
        editor.bus_paths[0].edges[0].id, edge_id,
        "edge id preserved"
    );
}

// P5 (bus): the ripper tool (open picker -> place_ripper) plus a wire snapped to
// the ripper's wire point (Anchor::BusEntry) makes the member net end-to-end
// through the real gesture entry points; a wired ripper refuses deletion.
#[test]
fn p5_ripper_tool_places_entry_wire_snaps_and_delete_refuses() {
    use crate::canvas::{BusEdgeProj, BusPathProj, HierAnchorRef};

    let mut editor = SchematicEditor::default();
    let bus_id = Uuid::new_v4();
    editor.bus_paths.push(BusPathProj {
        id: bus_id,
        name: "DATA[0..3]".into(),
        edges: vec![BusEdgeProj {
            id: Uuid::new_v4(),
            start: Pos2::new(80.0, 80.0),
            end: Pos2::new(400.0, 80.0),
        }],
    });

    // Open the picker on the bus edge and rip out member DATA2 through the tool.
    editor.open_ripper_picker(0, Pos2::new(160.0, 80.0));
    let pending = editor.pending_ripper.as_ref().expect("picker opened");
    assert!(pending.members.contains(&"DATA2".to_string()));
    assert!(editor.place_ripper("DATA2"));
    assert_eq!(editor.bus_entries.len(), 1);
    let ripper_id = editor.bus_entries[0].id;
    let wire_point = editor.bus_entries[0].wire_point;
    assert_eq!(
        wire_point,
        Pos2::new(160.0, 80.0 + GRID_PX),
        "wire point is one grid off the bus"
    );

    // A wire off the ripper's wire point, anchored via Anchor::BusEntry.
    let mut wire = WireSegment::new(
        wire_point,
        wire_point + Vec2::new(0.0, GRID_PX * 2.0),
        "DATA2",
    );
    wire.start_hier = Some(HierAnchorRef::BusEntry(ripper_id));
    editor.wire_segments.push(wire);
    assert!(editor.commit_projection());

    // The wire joins the DATA2 member net through the ripper.
    let conn = editor.core.connectivity();
    assert_eq!(conn.bus_entry_nets.len(), 1);
    let net = *conn.bus_entry_nets.values().next().unwrap();
    assert_eq!(conn.nets[&net].name.as_deref(), Some("DATA2"));

    // Deleting the wired ripper is refused (BusEntryInUse) and it stays put.
    editor.clear_selection();
    editor.selected_bus_entries.insert(0);
    editor.selected_bus_entry = Some(0);
    assert!(!editor.delete_selected(), "wired ripper delete is refused");
    assert!(
        editor.take_bus_delete_refusal().is_some(),
        "refusal surfaced"
    );
    assert_eq!(editor.bus_entries.len(), 1, "ripper stays in place");
}

/// Shared setup: a horizontal DATA[0..3] bus with one ripper tapping DATA2 and a
/// wire off the ripper, committed. Returns (editor, ripper anchor).
fn bus_ripper_wired() -> (SchematicEditor, crate::canvas::HierAnchorRef) {
    use crate::canvas::{BusEdgeProj, BusPathProj, HierAnchorRef};
    let mut editor = SchematicEditor::default();
    editor.bus_paths.push(BusPathProj {
        id: Uuid::new_v4(),
        name: "DATA[0..3]".into(),
        edges: vec![BusEdgeProj {
            id: Uuid::new_v4(),
            start: Pos2::new(80.0, 80.0),
            end: Pos2::new(400.0, 80.0),
        }],
    });
    editor.open_ripper_picker(0, Pos2::new(160.0, 80.0));
    editor.place_ripper("DATA2");
    let ripper_id = editor.bus_entries[0].id;
    let wp = editor.bus_entries[0].wire_point;
    let mut wire = WireSegment::new(wp, wp + Vec2::new(0.0, GRID_PX * 2.0), "DATA2");
    wire.start_hier = Some(HierAnchorRef::BusEntry(ripper_id));
    editor.wire_segments.push(wire);
    assert!(editor.commit_projection());
    (editor, HierAnchorRef::BusEntry(ripper_id))
}

// P5 (bus): dragging a ripper slides it along its bus (MoveBusEntry) and the
// anchored wire endpoint follows the new wire point.
#[test]
fn p5_ripper_drag_slides_along_bus_and_wire_follows() {
    let (mut editor, anchor) = bus_ripper_wired();

    // Drag the ripper to x=240 (still on the bus edge).
    assert!(editor.move_ripper(0, Pos2::new(240.0, 84.0)));
    let entry = &editor.bus_entries[0];
    assert_eq!(
        entry.bus_point,
        Pos2::new(240.0, 80.0),
        "ripper slid along the bus"
    );
    assert_eq!(entry.wire_point, Pos2::new(240.0, 80.0 + GRID_PX));

    // The bus-entry-anchored wire endpoint followed the wire point.
    let seg = editor
        .wire_segments
        .iter()
        .find(|s| s.start_hier.as_ref() == Some(&anchor) || s.end_hier.as_ref() == Some(&anchor))
        .expect("anchored wire survives the move");
    let followed = if seg.start_hier.as_ref() == Some(&anchor) {
        seg.start
    } else {
        seg.end
    };
    assert_eq!(
        followed,
        Pos2::new(240.0, 80.0 + GRID_PX),
        "wire follows the ripper"
    );

    // Still on the DATA2 member net.
    let conn = editor.core.connectivity();
    let net = *conn.bus_entry_nets.values().next().unwrap();
    assert_eq!(conn.nets[&net].name.as_deref(), Some("DATA2"));
}

// P5 (bus): renaming a bus so a tapped member falls out of range strands the
// ripper — it keeps its member (never cascaded) and is flagged
// BusEntryMemberNotInBus. An invalid new name is rejected.
#[test]
fn p5_bus_rename_strands_member_and_flags_it() {
    use tokito_schematic_core::ConnectivityDiagnostic;
    let (mut editor, _anchor) = bus_ripper_wired();

    // Rename DATA[0..3] -> DATA[0..1]; DATA2 is now out of range.
    assert!(editor.rename_bus(0, "DATA[0..1]"));
    assert_eq!(editor.bus_paths[0].name, "DATA[0..1]");
    assert_eq!(
        editor.bus_entries[0].member, "DATA2",
        "the ripper keeps its member; rename never cascades"
    );
    let conn = editor.core.connectivity();
    assert!(
        conn.diagnostics
            .iter()
            .any(|d| matches!(d, ConnectivityDiagnostic::BusEntryMemberNotInBus { .. })),
        "the stranded ripper is flagged: {:?}",
        conn.diagnostics
    );

    // An invalid new name is refused and leaves the bus name unchanged.
    assert!(!editor.rename_bus(0, "not a bus"));
    assert_eq!(editor.bus_paths[0].name, "DATA[0..1]");
}

// P5 (bus, minor): Escape during a ripper drag reverts the uncommitted preview
// to the pre-drag projection and leaves the committed document untouched.
#[test]
fn p5_escape_cancels_an_in_progress_ripper_drag() {
    let (mut editor, _anchor) = bus_ripper_wired();
    let original = editor.bus_entries[0].bus_point;

    // Start a drag and preview it somewhere else (as the pointer would).
    editor.before_edit();
    editor.dragging_ripper = Some(0);
    editor.preview_ripper_drag(0, Pos2::new(320.0, 84.0));
    assert_ne!(
        editor.bus_entries[0].bus_point, original,
        "the preview moved the ripper"
    );

    // Escape reverts the projection and ends the drag.
    assert!(editor.cancel_ripper_drag(), "a drag was cancelled");
    assert_eq!(
        editor.bus_entries[0].bus_point, original,
        "the ripper snapped back to its pre-drag position"
    );
    assert!(editor.dragging_ripper.is_none());
    // Cancelling again is a no-op.
    assert!(!editor.cancel_ripper_drag());

    // The committed document never saw the abandoned move.
    let conn = editor.core.connectivity();
    assert_eq!(conn.bus_entry_nets.len(), 1);
}

// P5 (bus, F3): CanvasSnapshot::content_eq compares buses and rippers per item,
// not by count — a same-count rename, reroute or ripper move is a REAL change
// and must never be mistaken for a no-op gesture (which would drop it from undo).
#[test]
fn p5_content_eq_detects_same_count_bus_changes() {
    let (editor, _anchor) = bus_ripper_wired();
    let base = editor.snapshot();

    // Same counts, different bus name.
    let mut renamed = editor.snapshot();
    renamed.bus_paths[0].name = "ADDR[0..3]".into();
    assert!(
        !base.content_eq(&renamed),
        "a bus rename is a real change, not a no-op"
    );

    // Same counts, moved bus edge.
    let mut rerouted = editor.snapshot();
    rerouted.bus_paths[0].edges[0].end = Pos2::new(999.0, 80.0);
    assert!(
        !base.content_eq(&rerouted),
        "a bus reroute is a real change"
    );

    // Same counts, moved ripper.
    let mut moved = editor.snapshot();
    moved.bus_entries[0].wire_point = Pos2::new(999.0, 999.0);
    assert!(!base.content_eq(&moved), "a ripper move is a real change");

    // Same counts, retapped member.
    let mut retapped = editor.snapshot();
    retapped.bus_entries[0].member = "DATA0".into();
    assert!(
        !base.content_eq(&retapped),
        "retapping a different member is a real change"
    );

    // Sanity: an untouched snapshot still compares equal.
    assert!(base.content_eq(&editor.snapshot()));
}

// P5 (bus, F2): copying a bus + its ripper + the ripper's wire re-anchors the
// PASTED wire onto the PASTED ripper — the copy is electrically independent of
// the original, and no stale anchor reaches the core.
#[test]
fn p5_paste_remaps_wire_bus_entry_anchor_to_the_pasted_ripper() {
    use crate::canvas::HierAnchorRef;
    let (mut editor, anchor) = bus_ripper_wired();
    let HierAnchorRef::BusEntry(original_ripper) = anchor else {
        panic!("expected a bus-entry anchor");
    };
    let original_bus = editor.bus_paths[0].id;
    let wire_id = editor.wire_segments[0].id;

    // Copy the whole tap (bus + ripper + wire) and paste it.
    editor.clear_selection();
    editor.selected_bus_paths.insert(0);
    editor.selected_bus_entries.insert(0);
    editor.selected_segments.insert(wire_id);
    assert!(editor.copy_selection());
    assert!(editor.paste_clipboard() > 0);
    assert!(editor.commit_projection(), "the pasted copy is valid");

    assert_eq!(editor.bus_paths.len(), 2);
    assert_eq!(editor.bus_entries.len(), 2);
    let new_ripper = editor
        .bus_entries
        .iter()
        .find(|e| e.id != original_ripper)
        .expect("a fresh ripper was pasted");
    assert_ne!(new_ripper.bus, original_bus, "it taps the pasted bus");

    // The pasted wire points at the PASTED ripper, not the original.
    let pasted_wire = editor
        .wire_segments
        .iter()
        .find(|s| s.id != wire_id)
        .expect("a fresh wire was pasted");
    assert_eq!(
        pasted_wire.start_hier,
        Some(HierAnchorRef::BusEntry(new_ripper.id)),
        "the pasted wire re-anchored onto the pasted ripper"
    );

    // Both taps still resolve to a member net (two independent DATA2 taps).
    let conn = editor.core.connectivity();
    assert_eq!(conn.bus_entry_nets.len(), 2, "both rippers conduct");
}

// P5 (bus, F2): a wire copied WITHOUT its ripper has its BusEntry anchor cleared
// explicitly at paste — it must never reach the core as a stale reference that
// silently degrades to a Free node on commit.
#[test]
fn p5_paste_wire_without_its_ripper_clears_the_bus_anchor() {
    let (mut editor, _anchor) = bus_ripper_wired();
    let wire_id = editor.wire_segments[0].id;

    // Copy ONLY the wire — no bus, no ripper.
    editor.clear_selection();
    editor.selected_segments.insert(wire_id);
    assert!(editor.copy_selection());
    assert!(editor.paste_clipboard() > 0);

    let pasted_wire = editor
        .wire_segments
        .iter()
        .find(|s| s.id != wire_id)
        .expect("a fresh wire was pasted");
    assert!(
        pasted_wire.start_hier.is_none() && pasted_wire.end_hier.is_none(),
        "the orphaned bus anchor was cleared at paste, not silently on commit"
    );
    assert!(editor.commit_projection(), "the pasted wire is valid");

    // The original tap is untouched: still exactly one conducting ripper.
    let conn = editor.core.connectivity();
    assert_eq!(conn.bus_entry_nets.len(), 1);
}

// tokito#327: opening a second design must leave NOTHING of the first behind.
// The legacy open path (design with no stored document) used to clear only the
// native vectors, so the previous design's canonical `core` survived — and
// `commit_projection` exports the core, flushes the new sheet onto it, and
// commits, writing the old design's sheets/buses/hierarchy into the design
// that replaced it.
#[test]
fn opening_another_design_leaves_nothing_of_the_previous_one() {
    // Design A: symbols, a wire, a bus with a ripper, and an extra sheet.
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 8.0, 0.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "DATA");
    editor.bus_paths.push(crate::canvas::BusPathProj {
        id: Uuid::new_v4(),
        name: "ADDR[0..3]".into(),
        edges: vec![crate::canvas::BusEdgeProj {
            id: Uuid::new_v4(),
            start: Pos2::new(0.0, GRID_PX * 6.0),
            end: Pos2::new(GRID_PX * 4.0, GRID_PX * 6.0),
        }],
    });
    editor.open_ripper_picker(0, Pos2::new(GRID_PX * 2.0, GRID_PX * 6.0));
    assert!(editor.place_ripper("ADDR1"));
    assert!(editor.commit_projection());

    let design_a = editor.core.export_v2().unwrap();
    assert!(!design_a.symbols.is_empty(), "design A has content");

    // Open design B — the legacy path: no stored document, so the caller only
    // resets and then populates from normalized rows.
    editor.reset_for_design_open();

    assert!(editor.symbols.is_empty(), "projection symbols cleared");
    assert!(editor.wire_segments.is_empty(), "wires cleared");
    assert!(editor.bus_paths.is_empty(), "buses cleared");
    assert!(editor.bus_entries.is_empty(), "rippers cleared");
    assert!(editor.sheet_symbols.is_empty(), "sheet symbols cleared");
    assert!(editor.hier_ports.is_empty(), "hier ports cleared");
    assert_eq!(editor.selection_count(), 0, "selection cleared");
    assert!(!editor.core.can_undo(), "undo history cleared");

    // The canonical core — the field the old code forgot — must be empty too.
    let after_reset = editor.core.export_v2().unwrap();
    assert!(
        after_reset.symbols.is_empty(),
        "core still holds the previous design's symbols"
    );
    assert!(
        after_reset.bus_paths.is_empty() && after_reset.bus_entries.is_empty(),
        "core still holds the previous design's buses"
    );

    // Now place design B's own content and publish: the committed document
    // must contain B only, with no trace of A.
    editor.symbols = vec![symbol("R9", Pos2::new(GRID_PX * 2.0, GRID_PX * 2.0))];
    assert!(editor.commit_projection());
    let design_b = editor.core.export_v2().unwrap();

    let refs: Vec<&str> = design_b
        .symbols
        .iter()
        .map(|s| s.ref_des.as_str())
        .collect();
    assert_eq!(refs, vec!["R9"], "design B contains only its own symbols");
    assert!(
        design_b.bus_paths.is_empty(),
        "design A's bus leaked into B"
    );
    assert!(
        design_b.bus_entries.is_empty(),
        "design A's ripper leaked into B"
    );
    assert!(
        design_b.wire_segments.is_empty(),
        "design A's wire leaked into B"
    );
}

// tokito#327, vector 2: when a document cannot be made canonical, the load
// must leave the editor EMPTY and report the failure — never leave the
// previously opened design on screen, where it reads as a successful open and
// the next commit writes the wrong design's geometry back.
#[test]
fn failed_document_load_empties_the_editor_and_reports() {
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 8.0, 0.0)),
    ];
    route_between(&mut editor, 0, "R", 1, "L", "DATA");
    assert!(editor.commit_projection());
    assert!(!editor.symbols.is_empty(), "previous design is loaded");

    // A document the adapter must reject: a wire segment with a non-finite
    // coordinate (the v2 adapter rejects non-finite/out-of-range points).
    let mut bad = tokito::models::SchematicDocument::empty();
    bad.wire_segments.push(tokito::models::DocumentWireSegment {
        id: Uuid::new_v4(),
        sheet_id: bad.sheets[0].id.clone(),
        start: tokito::models::DocumentPoint { x: 0.0, y: 0.0 },
        end: tokito::models::DocumentPoint {
            x: f64::INFINITY,
            y: 0.0,
        },
        net_name: Some("BAD".into()),
        net_id: Some(Uuid::new_v4()),
        start_pin: None,
        end_pin: None,
        start_hier: None,
        end_hier: None,
    });

    let result = crate::editor::document::load_document(&mut editor, bad);

    assert!(
        result.is_err(),
        "an unconvertible document must report failure"
    );
    assert!(
        editor.symbols.is_empty() && editor.wire_segments.is_empty(),
        "the previous design must not survive a failed load"
    );
    let after = editor.core.export_v2().unwrap();
    assert!(
        after.symbols.is_empty() && after.wire_segments.is_empty(),
        "core must not still hold the previous design after a failed load"
    );
}

// tokito#329: a design containing a placeholder must still export and back up.
// Placeholders have no catalog symbol by definition, and `tokito:generic` is
// synthetic — looking either up guaranteed a "missing symbols" failure that
// blocked KiCad export, netlist export and Backup entirely.
#[test]
fn placeholder_symbols_are_not_reported_as_missing_export_symbols() {
    use crate::editor::sheets::SYNTHETIC_GENERIC_SYMBOL_ID;

    let mut editor = SchematicEditor::default();
    let mut sym = symbol("J1", Pos2::ZERO);
    sym.symbol_id = None;
    sym.fields.insert(
        crate::app::MISSING_SYMBOL_FIELD.to_string(),
        "Connector:USB_C_Receptacle_USB2.0_16P".to_string(),
    );
    editor.symbols = vec![sym];
    assert!(editor.commit_projection());

    let doc = editor.core.export_v2().unwrap();
    let placed = doc
        .symbols
        .iter()
        .find(|s| s.ref_des == "J1")
        .expect("placeholder persisted");
    assert!(
        placed.fields.contains_key(crate::app::MISSING_SYMBOL_FIELD),
        "the placeholder marker must survive the core round-trip"
    );
    assert_eq!(
        placed.symbol_id.as_deref(),
        Some(SYNTHETIC_GENERIC_SYMBOL_ID),
        "a placeholder persists under the synthetic id"
    );
}

// The AI's auto-layout places connected parts one column apart, and the
// far-net threshold decides wire-vs-label. When the threshold was smaller than
// a single column step (plus the symbol's own body) EVERY multi-part net
// became net labels and the generated schematic had no drawn connections at
// all — electrically correct, visually unreadable. A net spanning a couple of
// layout columns must still be drawn as copper.
#[test]
fn nets_spanning_a_few_layout_columns_are_drawn_as_wires() {
    // 20 grids apart: the pin-to-pin span lands ABOVE the old fixed 8-grid
    // budget (so this used to be labelled) and below the layout-derived one.
    let mut editor = SchematicEditor::default();
    editor.symbols = vec![
        symbol("U1", Pos2::ZERO),
        symbol("U2", Pos2::new(GRID_PX * 20.0, 0.0)),
    ];
    assert!(editor.commit_projection());

    // Connect-by-name also emits short stubs, so counting wires cannot tell
    // the two modes apart — the discriminator is whether NET LABELS appear.
    let labels_before = editor.net_labels.len();
    let endpoints = vec![
        crate::canvas::PinEndpoint::of(&editor.symbols[0], "R".to_string()),
        crate::canvas::PinEndpoint::of(&editor.symbols[1], "L".to_string()),
    ];
    editor.push_generated_net(endpoints, "DATA".to_string());

    assert_eq!(
        editor.net_labels.len(),
        labels_before,
        "a net spanning a few layout columns must be drawn as copper, not \
         replaced by net labels — labelling everything is why generated \
         schematics came out with no visible connections"
    );
}
