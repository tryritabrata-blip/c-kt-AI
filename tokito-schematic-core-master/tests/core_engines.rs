use std::collections::BTreeMap;

use tokito_schematic_core::*;
use uuid::Uuid;

fn uuid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn node(value: u128, kind: NodeKind, position: Point) -> TopologyNode {
    TopologyNode {
        id: NodeId::new(uuid(value)),
        kind,
        position,
    }
}

fn endpoint(node: &TopologyNode) -> WireEndpoint {
    WireEndpoint {
        position: node.position,
        anchor: match node.kind {
            NodeKind::Junction => Anchor::Junction(node.id),
            NodeKind::Free => Anchor::Free(node.id),
        },
    }
}

fn path(
    path_id: u128,
    net: Option<NetId>,
    edges: Vec<(u128, WireEndpoint, WireEndpoint)>,
) -> WirePath {
    let edges: Vec<_> = edges
        .into_iter()
        .map(|(id, start, end)| {
            let id = WireEdgeId::new(uuid(id));
            (id, WireEdge { id, start, end })
        })
        .collect();
    WirePath {
        id: WirePathId::new(uuid(path_id)),
        logical_net: net,
        edge_order: edges.iter().map(|(id, _)| *id).collect(),
        edges: edges.into_iter().collect(),
    }
}

fn document_with_sheet() -> (CoreDocument, SheetId) {
    let sheet_id = SheetId::new("root");
    let mut document = CoreDocument::empty();
    document.sheets.insert(
        sheet_id.clone(),
        Sheet::empty(sheet_id.clone(), "Root", "/"),
    );
    document.sheet_order.push(sheet_id.clone());
    (document, sheet_id)
}

fn simple_symbol(id: u128, position: Point) -> SymbolInstance {
    let id = SymbolId::new(uuid(id));
    let key = PinKey::new("1");
    SymbolInstance {
        id,
        part_id: None,
        library_id: Some("Device:R".into()),
        reference: format!("R{id}"),
        value: None,
        position,
        rotation: Rotation::R0,
        mirror: Mirror::None,
        fields: BTreeMap::new(),
        footprint_ref: None,
        pins: BTreeMap::from([(
            key.clone(),
            Pin {
                key: key.clone(),
                number: Some("1".into()),
                name: "A".into(),
                electrical_type: ElectricalPinType::Passive,
                offset: Point::ORIGIN,
                orientation: Orientation::Right,
                visible: true,
            },
        )]),
        pin_order: vec![key],
        body: None,
    }
}

#[test]
fn invalid_transaction_rolls_back_and_history_round_trips() {
    let (mut document, sheet_id) = document_with_sheet();
    let net_id = NetId::new(uuid(10));
    document.logical_nets.insert(
        net_id,
        LogicalNet {
            id: net_id,
            name: Some("SIG".into()),
        },
    );
    let symbol = simple_symbol(11, Point::new(0, 0));
    let symbol_id = symbol.id;
    let free = node(12, NodeKind::Free, Point::new(80, 0));
    let pin = WireEndpoint {
        position: Point::new(0, 0),
        anchor: Anchor::Pin(PinAnchor {
            symbol_id,
            pin: PinKey::new("1"),
            legacy: None,
        }),
    };
    let wire = path(13, Some(net_id), vec![(14, pin, endpoint(&free))]);
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    sheet.symbols.insert(symbol_id, symbol);
    sheet.nodes.insert(free.id, free);
    sheet.wire_paths.insert(wire.id, wire);
    assert!(document.validate().is_empty());

    let original = document.clone();
    let mut stack = CommandStack::default();
    let error = stack
        .execute(
            &mut document,
            Command::RemoveSymbol {
                sheet: sheet_id.clone(),
                symbol: symbol_id,
            },
        )
        .unwrap_err();
    assert!(matches!(error, CommandError::SymbolInUse(id) if id == symbol_id));
    assert_eq!(document, original);
    assert!(!stack.can_undo());

    stack
        .execute(
            &mut document,
            Command::MoveSymbol {
                sheet: sheet_id,
                symbol: symbol_id,
                to: Point::new(40, 0),
            },
        )
        .unwrap();
    let moved = document.clone();
    assert_ne!(moved, original);
    assert_eq!(
        ConnectivitySnapshot::build(&document)
            .pin_nets
            .get(&PinIdentity {
                symbol: symbol_id,
                key: PinKey::new("1"),
            }),
        Some(&net_id)
    );

    stack.undo(&mut document).unwrap();
    assert_eq!(document, original);
    stack.redo(&mut document).unwrap();
    assert_eq!(document, moved);
}

#[test]
fn command_sequence_is_fully_reversible() {
    let (mut document, _) = document_with_sheet();
    let net = NetId::new(uuid(20));
    document.logical_nets.insert(
        net,
        LogicalNet {
            id: net,
            name: None,
        },
    );
    let original = document.clone();
    let mut stack = CommandStack::default();
    for index in 0..32 {
        stack
            .execute(
                &mut document,
                Command::RenameNet {
                    net,
                    name: Some(format!("N{index}")),
                },
            )
            .unwrap();
    }
    let final_document = document.clone();
    for _ in 0..32 {
        stack.undo(&mut document).unwrap();
    }
    assert_eq!(document, original);
    for _ in 0..32 {
        stack.redo(&mut document).unwrap();
    }
    assert_eq!(document, final_document);
}

#[test]
fn visual_crossing_is_electrically_isolated() {
    let (mut document, sheet_id) = document_with_sheet();
    let left = node(30, NodeKind::Free, Point::new(-40, 0));
    let right = node(31, NodeKind::Free, Point::new(40, 0));
    let top = node(32, NodeKind::Free, Point::new(0, -40));
    let bottom = node(33, NodeKind::Free, Point::new(0, 40));
    let horizontal = path(34, None, vec![(35, endpoint(&left), endpoint(&right))]);
    let vertical = path(36, None, vec![(37, endpoint(&top), endpoint(&bottom))]);
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    for item in [left, right, top, bottom] {
        sheet.nodes.insert(item.id, item);
    }
    sheet.wire_paths.insert(horizontal.id, horizontal);
    sheet.wire_paths.insert(vertical.id, vertical);

    let snapshot = ConnectivitySnapshot::build(&document);
    assert_eq!(snapshot.nets.len(), 2);
    assert_ne!(
        snapshot.edge_nets[&(sheet_id.clone(), WireEdgeId::new(uuid(35)))],
        snapshot.edge_nets[&(sheet_id, WireEdgeId::new(uuid(37)))]
    );
}

#[test]
fn explicit_t_junction_splits_and_connects_paths() {
    let (mut document, sheet_id) = document_with_sheet();
    let left = node(40, NodeKind::Free, Point::new(-80, 0));
    let right = node(41, NodeKind::Free, Point::new(80, 0));
    let branch = node(42, NodeKind::Free, Point::new(0, 80));
    let junction = node(43, NodeKind::Junction, Point::new(0, 0));
    let main = path(
        44,
        None,
        vec![
            (45, endpoint(&left), endpoint(&junction)),
            (46, endpoint(&junction), endpoint(&right)),
        ],
    );
    let branch_path = path(47, None, vec![(48, endpoint(&junction), endpoint(&branch))]);
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    for item in [left, right, branch, junction] {
        sheet.nodes.insert(item.id, item);
    }
    sheet.wire_paths.insert(main.id, main);
    sheet.wire_paths.insert(branch_path.id, branch_path);

    let snapshot = ConnectivitySnapshot::build(&document);
    assert_eq!(snapshot.nets.len(), 1);
    assert_eq!(snapshot.nets.values().next().unwrap().edges.len(), 3);
}

#[test]
fn naming_sources_resolve_by_priority_and_report_conflicts() {
    let (mut document, sheet_id) = document_with_sheet();
    let start = node(90, NodeKind::Free, Point::new(0, 0));
    let end = node(91, NodeKind::Free, Point::new(80, 0));
    let wire = path(92, None, vec![(93, endpoint(&start), endpoint(&end))]);
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    sheet.nodes.insert(start.id, start);
    sheet.nodes.insert(end.id, end);
    sheet.wire_paths.insert(wire.id, wire);
    for (id, name, kind) in [
        (94, "LOCAL", NetLabelKind::Local),
        (95, "HIER", NetLabelKind::Hierarchical),
        (96, "GLOBAL", NetLabelKind::Global),
    ] {
        let id = LabelId::new(uuid(id));
        sheet.labels.insert(
            id,
            NetLabel {
                id,
                name: name.into(),
                kind,
                position: Point::new(0, 0),
                orientation: Orientation::Right,
            },
        );
    }
    let power_id = PowerPortId::new(uuid(97));
    sheet.power_ports.insert(
        power_id,
        PowerPort {
            id: power_id,
            name: "POWER".into(),
            position: Point::new(0, 0),
        },
    );

    let snapshot = ConnectivitySnapshot::build(&document);
    let net = snapshot.nets.values().next().unwrap();
    assert_eq!(net.name.as_deref(), Some("POWER"));
    assert_eq!(net.name_source, Some(NameSource::Power));
    assert!(snapshot.diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic,
            ConnectivityDiagnostic::ConflictingNames { names, .. }
                if names.len() == 4
        )
    }));
}

#[test]
fn split_edge_command_changes_only_the_target_path() {
    let (mut document, sheet_id) = document_with_sheet();
    let left = node(50, NodeKind::Free, Point::new(0, 0));
    let right = node(51, NodeKind::Free, Point::new(80, 0));
    let other_a = node(52, NodeKind::Free, Point::new(0, 80));
    let other_b = node(53, NodeKind::Free, Point::new(80, 80));
    let target = path(54, None, vec![(55, endpoint(&left), endpoint(&right))]);
    let unrelated = path(56, None, vec![(57, endpoint(&other_a), endpoint(&other_b))]);
    let unrelated_before = unrelated.clone();
    let sheet = document.sheets.get_mut(&sheet_id).unwrap();
    for item in [left, right, other_a, other_b] {
        sheet.nodes.insert(item.id, item);
    }
    sheet.wire_paths.insert(target.id, target);
    sheet.wire_paths.insert(unrelated.id, unrelated);

    execute(
        &mut document,
        Command::SplitEdge {
            sheet: sheet_id.clone(),
            path: WirePathId::new(uuid(54)),
            edge: WireEdgeId::new(uuid(55)),
            at: Point::new(40, 0),
            junction: NodeId::new(uuid(58)),
            first_edge: WireEdgeId::new(uuid(59)),
            second_edge: WireEdgeId::new(uuid(60)),
        },
    )
    .unwrap();
    assert_eq!(
        document.sheets[&sheet_id].wire_paths[&WirePathId::new(uuid(56))],
        unrelated_before
    );
}

#[test]
fn router_is_deterministic_and_avoids_obstacles() {
    let mut index = SpatialIndex::new(40).unwrap();
    let obstacle = Rect::new(Point::new(60, -20), Point::new(100, 20));
    index.insert(ObstacleId(uuid(70)), obstacle).unwrap();
    let mut request = RouteRequest::new(
        RouteEndpoint::free(Point::new(0, 0)),
        RouteEndpoint::free(Point::new(160, 0)),
        Grid::new(40).unwrap(),
    );
    request.bend_mode = BendMode::Auto;
    let expected = route(request, &index).unwrap();
    for _ in 0..64 {
        assert_eq!(route(request, &index).unwrap(), expected);
    }
    assert!(expected.len() >= 4);
    for segment in expected.windows(2) {
        assert!(!Rect::new(segment[0], segment[1]).intersects(obstacle));
    }
}

#[test]
fn router_honors_pin_exits_and_spatial_queries() {
    let mut index = SpatialIndex::new(40).unwrap();
    index
        .insert(
            ObstacleId(uuid(80)),
            Rect::new(Point::new(80, 0), Point::new(120, 40)),
        )
        .unwrap();
    assert_eq!(
        index
            .query(Rect::new(Point::new(100, 20), Point::new(100, 20)))
            .unwrap()
            .len(),
        1
    );
    let request = RouteRequest::new(
        RouteEndpoint::pin(Point::new(0, 0), Orientation::Right),
        RouteEndpoint::pin(Point::new(200, 80), Orientation::Left),
        Grid::new(40).unwrap(),
    );
    let points = route(request, &index).unwrap();
    assert!(points[1].x > points[0].x);
    let last = points.len() - 1;
    assert!(points[last - 1].x < points[last].x);
}

#[test]
fn router_bend_modes_choose_stable_first_axis() {
    let index = SpatialIndex::new(40).unwrap();
    let mut request = RouteRequest::new(
        RouteEndpoint::free(Point::new(0, 0)),
        RouteEndpoint::free(Point::new(80, 80)),
        Grid::new(40).unwrap(),
    );
    request.bend_mode = BendMode::HorizontalFirst;
    let horizontal = route(request, &index).unwrap();
    request.bend_mode = BendMode::VerticalFirst;
    let vertical = route(request, &index).unwrap();
    assert_eq!(horizontal[1].y, 0);
    assert_eq!(vertical[1].x, 0);
}
