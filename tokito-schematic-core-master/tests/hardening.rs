use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use tokito_schematic_core::*;
use uuid::Uuid;

fn id(seed: u128) -> Uuid {
    Uuid::from_u128(seed)
}

fn empty_document() -> (CoreDocument, SheetId) {
    let sheet_id = SheetId::new("root");
    let mut document = CoreDocument::empty();
    document.sheets.insert(
        sheet_id.clone(),
        Sheet::empty(sheet_id.clone(), "Root", "/"),
    );
    document.sheet_order.push(sheet_id.clone());
    (document, sheet_id)
}

fn symbol(seed: u128, position: Point) -> SymbolInstance {
    let symbol_id = SymbolId::new(id(seed));
    let pin_key = PinKey::new("1");
    SymbolInstance {
        id: symbol_id,
        part_id: None,
        library_id: Some("Fixture:OnePin".into()),
        reference: format!("U{seed}"),
        value: Some("fixture".into()),
        position,
        rotation: Rotation::R0,
        mirror: Mirror::None,
        fields: BTreeMap::new(),
        footprint_ref: None,
        pins: BTreeMap::from([(
            pin_key.clone(),
            Pin {
                key: pin_key.clone(),
                number: Some("1".into()),
                name: "P".into(),
                electrical_type: ElectricalPinType::Passive,
                offset: Point::ORIGIN,
                orientation: Orientation::Right,
                visible: true,
            },
        )]),
        pin_order: vec![pin_key],
        body: None,
    }
}

fn add_independent_edges(document: &mut CoreDocument, sheet_id: &SheetId, count: usize) {
    let sheet = document.sheets.get_mut(sheet_id).expect("fixture sheet");
    for index in 0..count {
        let seed = 10_000 + index as u128 * 10;
        let start_id = NodeId::new(id(seed));
        let end_id = NodeId::new(id(seed + 1));
        let y = i64::try_from(index).unwrap_or(i64::MAX).saturating_mul(40);
        let start = Point::new(0, y);
        let end = Point::new(400, y);
        sheet.nodes.insert(
            start_id,
            TopologyNode {
                id: start_id,
                kind: NodeKind::Free,
                position: start,
            },
        );
        sheet.nodes.insert(
            end_id,
            TopologyNode {
                id: end_id,
                kind: NodeKind::Free,
                position: end,
            },
        );
        let edge_id = WireEdgeId::new(id(seed + 2));
        let path_id = WirePathId::new(id(seed + 3));
        sheet.wire_paths.insert(
            path_id,
            WirePath {
                id: path_id,
                logical_net: None,
                edges: BTreeMap::from([(
                    edge_id,
                    WireEdge {
                        id: edge_id,
                        start: WireEndpoint {
                            position: start,
                            anchor: Anchor::Free(start_id),
                        },
                        end: WireEndpoint {
                            position: end,
                            anchor: Anchor::Free(end_id),
                        },
                    },
                )]),
                edge_order: vec![edge_id],
            },
        );
    }
}

#[test]
fn deterministic_generative_command_sequences_are_atomic_and_reversible() {
    for sequence_seed in 1_u64..=32 {
        let (mut document, sheet_id) = empty_document();
        let item = symbol(100, Point::ORIGIN);
        let symbol_id = item.id;
        document
            .sheets
            .get_mut(&sheet_id)
            .expect("fixture sheet")
            .symbols
            .insert(symbol_id, item);
        let net_id = NetId::new(id(101));
        document.logical_nets.insert(
            net_id,
            LogicalNet {
                id: net_id,
                name: Some("N0".into()),
            },
        );
        let original = document.clone();
        let mut stack = CommandStack::with_limits(HistoryLimits {
            max_entries: 1_024,
            max_bytes: 128 * 1024 * 1024,
        });
        let mut state = sequence_seed;
        for step in 0..256 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let command = match state % 4 {
                0 => Command::MoveSymbol {
                    sheet: sheet_id.clone(),
                    symbol: symbol_id,
                    to: Point::new(
                        i64::try_from(state % 1_000).unwrap_or_default() * 40,
                        i64::try_from((state >> 16) % 1_000).unwrap_or_default() * 40,
                    ),
                },
                1 => Command::RotateSymbol {
                    sheet: sheet_id.clone(),
                    symbol: symbol_id,
                    rotation: Rotation::from_quarter_turns((state >> 8) as i64),
                },
                2 => Command::MirrorSymbol {
                    sheet: sheet_id.clone(),
                    symbol: symbol_id,
                    mirror: if state & 1 == 0 { Mirror::X } else { Mirror::Y },
                },
                _ => Command::RenameNet {
                    net: net_id,
                    name: Some(format!("N{sequence_seed}_{step}")),
                },
            };
            stack
                .execute(&mut document, command)
                .expect("valid command");
            assert!(document.validate().is_empty());
        }
        let generated = document.clone();
        for _ in 0..256 {
            stack.undo(&mut document).expect("undo");
        }
        assert_eq!(document, original);
        for _ in 0..256 {
            stack.redo(&mut document).expect("redo");
        }
        assert_eq!(document, generated);
    }
}

#[test]
fn split_undo_redo_round_trip_preserves_exact_serialization() {
    let (mut document, sheet_id) = empty_document();
    add_independent_edges(&mut document, &sheet_id, 1);
    let original_json = serde_json::to_vec(&document).expect("serialize");
    let path_id = WirePathId::new(id(10_003));
    let edge_id = WireEdgeId::new(id(10_002));
    let mut stack = CommandStack::default();
    stack
        .execute(
            &mut document,
            Command::SplitEdge {
                sheet: sheet_id,
                path: path_id,
                edge: edge_id,
                at: Point::new(200, 0),
                junction: NodeId::new(id(20_000)),
                first_edge: WireEdgeId::new(id(20_001)),
                second_edge: WireEdgeId::new(id(20_002)),
            },
        )
        .expect("split");
    let split_json = serde_json::to_vec(&document).expect("serialize split");
    stack.undo(&mut document).expect("merge by undo");
    assert_eq!(serde_json::to_vec(&document).unwrap(), original_json);
    stack.redo(&mut document).expect("redo split");
    assert_eq!(serde_json::to_vec(&document).unwrap(), split_json);
}

#[test]
fn malformed_and_oversized_documents_fail_without_mutation() {
    for malformed in [
        b"".as_slice(),
        b"{".as_slice(),
        b"{\"sheets\": [".as_slice(),
        b"null".as_slice(),
        b"{\"sheets\":\"not-an-array\"}".as_slice(),
    ] {
        assert!(serde_json::from_slice::<CoreDocument>(malformed).is_err());
    }

    let (mut document, sheet_id) = empty_document();
    add_independent_edges(&mut document, &sheet_id, 4);
    let error = document
        .check_resource_limits(ResourceLimits {
            max_wire_edges: 3,
            ..ResourceLimits::PRODUCTION
        })
        .expect_err("oversized document must be rejected");
    assert!(matches!(
        error,
        ResourceLimitError::ItemCount {
            kind: "wire edge",
            ..
        }
    ));

    let before = document.clone();
    let replacement = Command::ReplaceDocument {
        document: Box::new({
            let mut oversized = document.clone();
            for index in 1..=ResourceLimits::PRODUCTION.max_sheets {
                let id = SheetId::new(format!("extra-{index}"));
                oversized.sheets.insert(
                    id.clone(),
                    Sheet::empty(id.clone(), format!("Extra {index}"), format!("/{index}")),
                );
                oversized.sheet_order.push(id);
            }
            oversized
        }),
    };
    let error = execute(&mut document, replacement).expect_err("oversized transaction");
    assert!(matches!(error, CommandError::ResourceLimit(_)));
    assert_eq!(document, before);
}

#[test]
fn history_byte_limit_accounts_for_dynamic_document_data() {
    let (mut document, _) = empty_document();
    let net_id = NetId::new(id(700));
    document.logical_nets.insert(
        net_id,
        LogicalNet {
            id: net_id,
            name: Some("before".into()),
        },
    );
    document
        .embedded_symbols
        .insert("Fixture:Large".into(), "x".repeat(32 * 1024));
    let before = document.clone();
    let mut history = CommandStack::with_limits(HistoryLimits {
        max_entries: 32,
        max_bytes: 4 * 1024,
    });

    let error = history
        .execute(
            &mut document,
            Command::RenameNet {
                net: net_id,
                name: Some("after".into()),
            },
        )
        .expect_err("deep snapshot data must count toward the byte limit");

    assert!(matches!(error, CommandError::HistoryLimit { .. }));
    assert_eq!(document, before);
    assert!(!history.can_undo());
}

#[test]
fn spatial_queries_reject_pathological_ranges() {
    let mut index = SpatialIndex::new(1).expect("index");
    let huge = Rect::new(
        Point::new(i64::MIN, i64::MIN),
        Point::new(i64::MAX, i64::MAX),
    );
    assert_eq!(
        index.insert(ObstacleId(id(900)), huge),
        Err(RouteError::SpatialQueryTooLarge)
    );
    assert_eq!(index.query(huge), Err(RouteError::SpatialQueryTooLarge));
}

#[test]
fn large_sheet_performance_smoke_budgets() {
    const EDGE_COUNT: usize = 2_000;
    const BUDGET: Duration = Duration::from_secs(10);
    let (mut document, sheet_id) = empty_document();
    add_independent_edges(&mut document, &sheet_id, EDGE_COUNT);
    assert!(document.validate().is_empty());

    let started = Instant::now();
    let snapshot = ConnectivitySnapshot::build(&document);
    let connectivity_elapsed = started.elapsed();
    assert_eq!(snapshot.nets.len(), EDGE_COUNT);
    assert!(
        connectivity_elapsed < BUDGET,
        "connectivity smoke budget exceeded"
    );

    let started = Instant::now();
    let bytes = serde_json::to_vec(&document).expect("save");
    let decoded: CoreDocument = serde_json::from_slice(&bytes).expect("load");
    let save_load_elapsed = started.elapsed();
    assert_eq!(decoded, document);
    assert!(
        save_load_elapsed < BUDGET,
        "save/load smoke budget exceeded"
    );

    let mut index = SpatialIndex::new(40).expect("index");
    for obstacle in 0..5_000_u128 {
        let x = i64::try_from(obstacle % 100).unwrap_or_default() * 80;
        let y = i64::try_from(obstacle / 100).unwrap_or_default() * 80;
        index
            .insert(
                ObstacleId(id(1_000_000 + obstacle)),
                Rect::new(Point::new(x, y), Point::new(x + 20, y + 20)),
            )
            .expect("bounded obstacle");
    }
    let started = Instant::now();
    for query in 0..10_000_i64 {
        let point = Point::new((query % 100) * 80, ((query / 100) % 50) * 80);
        let _ = index.query(Rect::new(point, point)).expect("bounded query");
    }
    let spatial_elapsed = started.elapsed();
    assert!(
        spatial_elapsed < BUDGET,
        "spatial-query smoke budget exceeded"
    );

    let route_index = SpatialIndex::new(40).expect("route index");
    let request = RouteRequest::new(
        RouteEndpoint::free(Point::ORIGIN),
        RouteEndpoint::free(Point::new(4_000, 4_000)),
        Grid::new(40).expect("grid"),
    );
    let started = Instant::now();
    let points = route(request, &route_index).expect("route");
    let routing_elapsed = started.elapsed();
    assert!(points.len() >= 2);
    assert!(routing_elapsed < BUDGET, "routing smoke budget exceeded");

    let net_id = NetId::new(id(8_000_000));
    document.logical_nets.insert(
        net_id,
        LogicalNet {
            id: net_id,
            name: None,
        },
    );
    let mut history = CommandStack::with_limits(HistoryLimits {
        max_entries: 32,
        max_bytes: 32 * 1024 * 1024,
    });
    let started = Instant::now();
    for step in 0..100 {
        history
            .execute(
                &mut document,
                Command::RenameNet {
                    net: net_id,
                    name: Some(format!("N{step}")),
                },
            )
            .expect("bounded history command");
    }
    let undo_elapsed = started.elapsed();
    assert!(history.undo_len() <= 32);
    assert!(history.estimated_history_bytes() <= 32 * 1024 * 1024);
    assert!(undo_elapsed < BUDGET, "undo-history smoke budget exceeded");
    eprintln!(
        "hardening-perf edges={EDGE_COUNT} connectivity_ms={} save_load_ms={} spatial_10k_ms={} route_ms={} undo_100_ms={} history_bytes={}",
        connectivity_elapsed.as_millis(),
        save_load_elapsed.as_millis(),
        spatial_elapsed.as_millis(),
        routing_elapsed.as_millis(),
        undo_elapsed.as_millis(),
        history.estimated_history_bytes()
    );
}
