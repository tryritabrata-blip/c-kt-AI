//! P4 hierarchical sheets: model + connectivity + commands + migration.
//!
//! Fixture-first (§2.5): the canonical flow is
//! `parent wire → SheetPin → child HierarchicalPort → child wire = one net`.

use std::collections::BTreeMap;

use tokito_schematic_core::*;
use uuid::Uuid;

fn uuid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn free_node(seed: u128, position: Point) -> TopologyNode {
    TopologyNode {
        id: NodeId::new(uuid(seed)),
        kind: NodeKind::Free,
        position,
    }
}

/// A single orthogonal edge from `start` to `end`, as its own path.
fn single_edge_path(seed: u128, start: WireEndpoint, end: WireEndpoint) -> WirePath {
    let edge_id = WireEdgeId::new(uuid(seed + 1));
    let edge = WireEdge {
        id: edge_id,
        start,
        end,
    };
    WirePath {
        id: WirePathId::new(uuid(seed)),
        logical_net: None,
        edges: BTreeMap::from([(edge_id, edge)]),
        edge_order: vec![edge_id],
    }
}

fn free_endpoint(node: &TopologyNode) -> WireEndpoint {
    WireEndpoint {
        position: node.position,
        anchor: Anchor::Free(node.id),
    }
}

// ---------------------------------------------------------------------------
// Canonical fixture ids
// ---------------------------------------------------------------------------

const SS: u128 = 0x5001; // sheet symbol on root
const PIN: u128 = 0x5002; // its "CLK" sheet pin
const PORT: u128 = 0x5003; // "CLK" hierarchical port in child
const ROOT_NODE: u128 = 0x5010; // free node on root
const CHILD_NODE: u128 = 0x5020; // free node on child
const ROOT_PATH: u128 = 0x5100;
const CHILD_PATH: u128 = 0x5200;

fn ss_id() -> SheetSymbolId {
    SheetSymbolId::new(uuid(SS))
}
fn pin_id() -> SheetPinId {
    SheetPinId::new(uuid(PIN))
}
fn port_id() -> HierarchicalPortId {
    HierarchicalPortId::new(uuid(PORT))
}

/// Root sheet with a sheet symbol (pin "CLK") wired, child sheet "sub" with a
/// hierarchical port "CLK" wired. Pin and port share the name → one net.
fn canonical_hierarchy() -> CoreDocument {
    let root_id = SheetId::new("root");
    let child_id = SheetId::new("sub");

    let mut root = Sheet::empty(root_id.clone(), "Root", "/");
    let mut child = Sheet::empty(child_id.clone(), "Sub", "/sub");

    // Parent-side sheet symbol: body (0,0)-(400,200) at (1000,1000); pin "CLK"
    // connection point at position + (0,40) = (1000,1040).
    let sheet_symbol = SheetSymbol {
        id: ss_id(),
        child: child_id.clone(),
        position: Point::new(1000, 1000),
        body: Rect::new(Point::new(0, 0), Point::new(400, 200)),
        pins: BTreeMap::from([(
            pin_id(),
            SheetPin {
                id: pin_id(),
                name: "CLK".into(),
                direction: PortDirection::Input,
                side: SheetPinSide::Left,
                offset: Point::new(0, 40),
            },
        )]),
        pin_order: vec![pin_id()],
    };
    root.sheet_symbols.insert(ss_id(), sheet_symbol);

    // Parent wire: free node (800,1040) → sheet pin (1000,1040).
    let root_free = free_node(ROOT_NODE, Point::new(800, 1040));
    root.nodes.insert(root_free.id, root_free.clone());
    let sheet_pin_endpoint = WireEndpoint {
        position: Point::new(1000, 1040),
        anchor: Anchor::SheetPin(SheetPinAnchor {
            sheet_symbol: ss_id(),
            pin: pin_id(),
        }),
    };
    let root_path = single_edge_path(ROOT_PATH, free_endpoint(&root_free), sheet_pin_endpoint);
    root.wire_paths.insert(root_path.id, root_path);

    // Child-side hierarchical port "CLK" at (500,500).
    child.hierarchical_ports.insert(
        port_id(),
        HierarchicalPort {
            id: port_id(),
            name: "CLK".into(),
            direction: PortDirection::Input,
            position: Point::new(500, 500),
            orientation: Orientation::Left,
        },
    );
    // Child wire: port (500,500) → free node (700,500).
    let child_free = free_node(CHILD_NODE, Point::new(700, 500));
    child.nodes.insert(child_free.id, child_free.clone());
    let port_endpoint = WireEndpoint {
        position: Point::new(500, 500),
        anchor: Anchor::Port(port_id()),
    };
    let child_path = single_edge_path(CHILD_PATH, port_endpoint, free_endpoint(&child_free));
    child.wire_paths.insert(child_path.id, child_path);

    let mut document = CoreDocument::empty();
    document.sheets.insert(root_id.clone(), root);
    document.sheets.insert(child_id.clone(), child);
    document.sheet_order = vec![root_id, child_id];
    document
}

// ---------------------------------------------------------------------------
// Fixtures FIRST — canonical flows
// ---------------------------------------------------------------------------

#[test]
fn canonical_hierarchy_is_valid() {
    let document = canonical_hierarchy();
    assert!(
        document.validate().is_empty(),
        "canonical hierarchy must validate: {:?}",
        document.validate()
    );
}

#[test]
fn parent_pin_and_child_port_unify_into_one_net() {
    let document = canonical_hierarchy();
    let snapshot = ConnectivitySnapshot::build(&document);

    let pin_net = snapshot
        .sheet_pin_nets
        .get(&(ss_id(), pin_id()))
        .copied()
        .expect("sheet pin carries a net");
    let port_net = snapshot
        .port_nets
        .get(&port_id())
        .copied()
        .expect("port carries a net");
    assert_eq!(pin_net, port_net, "same-named pin and port must be one net");

    let net = &snapshot.nets[&pin_net];
    assert_eq!(net.edges.len(), 2, "net spans both sheets' wire edges");
    assert!(net.sheet_pins.contains(&(ss_id(), pin_id())));
    assert!(net.ports.contains(&port_id()));
    // The port names the unified net (KiCad hierarchical semantics).
    assert_eq!(net.name.as_deref(), Some("CLK"));
    assert!(
        !snapshot.diagnostics.iter().any(|d| matches!(
            d,
            ConnectivityDiagnostic::UnboundSheetPin { .. }
                | ConnectivityDiagnostic::UnboundHierarchicalPort { .. }
        )),
        "a fully bound pair emits no unbound diagnostics"
    );
}

#[test]
fn renaming_port_breaks_binding_then_matching_pin_rebinds() {
    // Documented policy: rename does NOT cascade; it re-binds by name.
    let mut document = canonical_hierarchy();
    let sub = SheetId::new("sub");
    let root = SheetId::new("root");
    let mut stack = CommandStack::default();

    // Break: rename the port so it no longer matches pin "CLK".
    stack
        .execute(
            &mut document,
            Command::RenameHierarchicalPort {
                sheet: sub.clone(),
                port: port_id(),
                name: "OTHER".into(),
            },
        )
        .expect("rename port");
    let broken = ConnectivitySnapshot::build(&document);
    assert_ne!(
        broken.sheet_pin_nets.get(&(ss_id(), pin_id())),
        broken.port_nets.get(&port_id()),
        "renamed port must unbind from the pin"
    );
    assert!(broken.diagnostics.iter().any(|d| matches!(
        d,
        ConnectivityDiagnostic::UnboundSheetPin { name, .. } if name == "CLK"
    )));
    assert!(broken.diagnostics.iter().any(|d| matches!(
        d,
        ConnectivityDiagnostic::UnboundHierarchicalPort { name, .. } if name == "OTHER"
    )));

    // Rebind: rename the pin to match the port again.
    stack
        .execute(
            &mut document,
            Command::RenameSheetPin {
                sheet: root,
                sheet_symbol: ss_id(),
                pin: pin_id(),
                name: "OTHER".into(),
            },
        )
        .expect("rename pin");
    let rebound = ConnectivitySnapshot::build(&document);
    assert_eq!(
        rebound.sheet_pin_nets.get(&(ss_id(), pin_id())),
        rebound.port_nets.get(&port_id()),
        "matching names rebind the pin and port"
    );
    assert!(!rebound.diagnostics.iter().any(|d| matches!(
        d,
        ConnectivityDiagnostic::UnboundSheetPin { .. }
            | ConnectivityDiagnostic::UnboundHierarchicalPort { .. }
    )));
}

#[test]
fn two_instantiations_of_one_child_are_diagnosed_not_shorted() {
    let mut document = canonical_hierarchy();
    let root = document.sheets.get_mut(&SheetId::new("root")).unwrap();

    // A second sheet symbol on root referencing the same child "sub".
    let ss2 = SheetSymbolId::new(uuid(0x6001));
    let pin2 = SheetPinId::new(uuid(0x6002));
    let node2 = free_node(0x6010, Point::new(800, 2040));
    root.nodes.insert(node2.id, node2.clone());
    root.sheet_symbols.insert(
        ss2,
        SheetSymbol {
            id: ss2,
            child: SheetId::new("sub"),
            position: Point::new(1000, 2000),
            body: Rect::new(Point::new(0, 0), Point::new(400, 200)),
            pins: BTreeMap::from([(
                pin2,
                SheetPin {
                    id: pin2,
                    name: "CLK".into(),
                    direction: PortDirection::Input,
                    side: SheetPinSide::Left,
                    offset: Point::new(0, 40),
                },
            )]),
            pin_order: vec![pin2],
        },
    );
    let sheet_pin_endpoint = WireEndpoint {
        position: Point::new(1000, 2040),
        anchor: Anchor::SheetPin(SheetPinAnchor {
            sheet_symbol: ss2,
            pin: pin2,
        }),
    };
    let path = single_edge_path(0x6100, free_endpoint(&node2), sheet_pin_endpoint);
    root.wire_paths.insert(path.id, path);

    assert!(
        document.validate().is_empty(),
        "two instances are structurally valid"
    );

    let snapshot = ConnectivitySnapshot::build(&document);
    assert!(
        snapshot.diagnostics.iter().any(|d| matches!(
            d,
            ConnectivityDiagnostic::MultipleSheetInstances { child, instances }
                if child.as_str() == "sub" && instances.len() == 2
        )),
        "multi-instantiation must be diagnosed"
    );
    // Neither instance is bound to the child port (safe under-approximation).
    let port_net = snapshot.port_nets.get(&port_id());
    assert_ne!(snapshot.sheet_pin_nets.get(&(ss_id(), pin_id())), port_net);
    assert_ne!(snapshot.sheet_pin_nets.get(&(ss2, pin2)), port_net);
}

#[test]
fn unbound_pin_and_unbound_port_each_report() {
    // Pin "MISO" on the sheet symbol has no child port; the child has an extra
    // port "SPARE" with no matching pin.
    let mut document = canonical_hierarchy();
    let root = document.sheets.get_mut(&SheetId::new("root")).unwrap();
    let extra_pin = SheetPinId::new(uuid(0x7001));
    let instance = root.sheet_symbols.get_mut(&ss_id()).unwrap();
    instance.pins.insert(
        extra_pin,
        SheetPin {
            id: extra_pin,
            name: "MISO".into(),
            direction: PortDirection::Input,
            side: SheetPinSide::Left,
            offset: Point::new(0, 80),
        },
    );
    instance.pin_order.push(extra_pin);

    let child = document.sheets.get_mut(&SheetId::new("sub")).unwrap();
    let spare = HierarchicalPortId::new(uuid(0x7002));
    child.hierarchical_ports.insert(
        spare,
        HierarchicalPort {
            id: spare,
            name: "SPARE".into(),
            direction: PortDirection::Output,
            position: Point::new(500, 700),
            orientation: Orientation::Right,
        },
    );

    assert!(document.validate().is_empty());
    let snapshot = ConnectivitySnapshot::build(&document);
    assert!(snapshot.diagnostics.iter().any(|d| matches!(
        d,
        ConnectivityDiagnostic::UnboundSheetPin { name, .. } if name == "MISO"
    )));
    assert!(snapshot.diagnostics.iter().any(|d| matches!(
        d,
        ConnectivityDiagnostic::UnboundHierarchicalPort { name, .. } if name == "SPARE"
    )));
    // The bound CLK pair is still one net.
    assert_eq!(
        snapshot.sheet_pin_nets.get(&(ss_id(), pin_id())),
        snapshot.port_nets.get(&port_id())
    );
}

// ---------------------------------------------------------------------------
// Commands: atomic, reversible, validated
// ---------------------------------------------------------------------------

#[test]
fn move_sheet_symbol_keeps_wires_valid_and_is_reversible() {
    let mut document = canonical_hierarchy();
    let original = document.clone();
    let mut stack = CommandStack::default();
    stack
        .execute(
            &mut document,
            Command::MoveSheetSymbol {
                sheet: SheetId::new("root"),
                sheet_symbol: ss_id(),
                to: Point::new(1400, 1300),
            },
        )
        .expect("move sheet symbol");
    assert!(
        document.validate().is_empty(),
        "moved-pin leg must stay valid: {:?}",
        document.validate()
    );
    // Connectivity survives the move (pin still bound to port).
    let snapshot = ConnectivitySnapshot::build(&document);
    assert_eq!(
        snapshot.sheet_pin_nets.get(&(ss_id(), pin_id())),
        snapshot.port_nets.get(&port_id())
    );
    stack.undo(&mut document).expect("undo");
    assert_eq!(document, original);
}

#[test]
fn removing_sheet_symbol_in_use_is_refused() {
    let mut document = canonical_hierarchy();
    let error = execute(
        &mut document,
        Command::RemoveSheetSymbol {
            sheet: SheetId::new("root"),
            sheet_symbol: ss_id(),
        },
    )
    .expect_err("wired sheet symbol cannot be removed");
    assert!(matches!(error, CommandError::SheetSymbolInUse(_)));
}

#[test]
fn removing_port_in_use_is_refused() {
    let mut document = canonical_hierarchy();
    let error = execute(
        &mut document,
        Command::RemoveHierarchicalPort {
            sheet: SheetId::new("sub"),
            port: port_id(),
        },
    )
    .expect_err("wired port cannot be removed");
    assert!(matches!(error, CommandError::PortInUse(_)));
}

#[test]
fn sheet_symbol_referencing_missing_child_fails_validation() {
    let mut document = canonical_hierarchy();
    let bogus = SheetSymbolId::new(uuid(0x8001));
    let error = execute(
        &mut document,
        Command::AddSheetSymbol {
            sheet: SheetId::new("root"),
            sheet_symbol: Box::new(SheetSymbol {
                id: bogus,
                child: SheetId::new("does-not-exist"),
                position: Point::new(3000, 3000),
                body: Rect::new(Point::new(0, 0), Point::new(100, 100)),
                pins: BTreeMap::new(),
                pin_order: Vec::new(),
            }),
        },
    )
    .expect_err("dangling child reference");
    match error {
        CommandError::Validation(errors) => assert!(errors
            .iter()
            .any(|e| matches!(e, ValidationError::SheetSymbolMissingChild { .. }))),
        other => panic!("expected validation error, got {other:?}"),
    }
}

#[test]
fn deleting_child_sheet_with_live_sheet_symbol_is_rejected() {
    // Safe choice: reject (no cascade). Deleting "sub" out from under the sheet
    // symbol via ReplaceDocument must fail validation and leave the doc intact.
    let mut document = canonical_hierarchy();
    let before = document.clone();
    let mut without_child = document.clone();
    without_child.sheets.remove(&SheetId::new("sub"));
    without_child.sheet_order.retain(|s| s.as_str() != "sub");
    // Also drop the child's own wire referencing the now-absent sheet is moot;
    // the parent sheet symbol still dangles.
    let error = execute(
        &mut document,
        Command::ReplaceDocument {
            document: Box::new(without_child),
        },
    )
    .expect_err("child removal with a live sheet symbol");
    assert!(matches!(error, CommandError::Validation(_)));
    assert_eq!(
        document, before,
        "rejected transaction leaves doc unchanged"
    );
}

#[test]
fn duplicate_sheet_pin_name_fails_validation() {
    let mut document = canonical_hierarchy();
    let dup = SheetPinId::new(uuid(0x9001));
    let root = document.sheets.get_mut(&SheetId::new("root")).unwrap();
    let instance = root.sheet_symbols.get_mut(&ss_id()).unwrap();
    instance.pins.insert(
        dup,
        SheetPin {
            id: dup,
            name: "CLK".into(), // collides with the existing "CLK"
            direction: PortDirection::Input,
            side: SheetPinSide::Right,
            offset: Point::new(400, 40),
        },
    );
    instance.pin_order.push(dup);
    assert!(document
        .validate()
        .iter()
        .any(|e| matches!(e, ValidationError::DuplicateSheetPinName { .. })));
}

// ---------------------------------------------------------------------------
// Migration
// ---------------------------------------------------------------------------

fn legacy_fake_hierarchy() -> CoreDocument {
    let root_id = SheetId::new("root");
    let child_id = SheetId::new("sub");
    let mut root = Sheet::empty(root_id.clone(), "Root", "/");
    let mut child = Sheet::empty(child_id.clone(), "Sub", "/sub");

    // Parent-side fake port: "sub/CLK".
    root.labels.insert(
        LabelId::new(uuid(0xA001)),
        NetLabel {
            id: LabelId::new(uuid(0xA001)),
            name: "sub/CLK".into(),
            kind: NetLabelKind::Hierarchical,
            position: Point::new(1000, 1040),
            orientation: Orientation::Left,
        },
    );
    // Child-side fake port: "CLK".
    child.labels.insert(
        LabelId::new(uuid(0xA002)),
        NetLabel {
            id: LabelId::new(uuid(0xA002)),
            name: "CLK".into(),
            kind: NetLabelKind::Hierarchical,
            position: Point::new(500, 500),
            orientation: Orientation::Left,
        },
    );

    let mut document = CoreDocument::empty();
    document.sheets.insert(root_id.clone(), root);
    document.sheets.insert(child_id.clone(), child);
    document.sheet_order = vec![root_id, child_id];
    document
}

#[test]
fn migration_converts_child_labels_and_reports_parents() {
    let mut document = legacy_fake_hierarchy();
    let report = migrate_legacy_hierarchical_labels(&mut document);

    assert_eq!(report.created_ports.len(), 1);
    assert_eq!(report.created_ports[0].sheet.as_str(), "sub");
    assert_eq!(report.created_ports[0].name, "CLK");
    assert_eq!(report.pending_parent_ports.len(), 1);
    assert_eq!(report.pending_parent_ports[0].parent_sheet.as_str(), "root");
    assert_eq!(report.pending_parent_ports[0].child_sheet.as_str(), "sub");
    assert_eq!(report.pending_parent_ports[0].net_name, "CLK");

    let child = &document.sheets[&SheetId::new("sub")];
    assert_eq!(child.hierarchical_ports.len(), 1, "one real port created");
    assert!(child.labels.is_empty(), "converted child label was removed");
    // Parent label is left for native to replace with a sheet symbol.
    let root = &document.sheets[&SheetId::new("root")];
    assert_eq!(root.labels.len(), 1);
    assert!(document.validate().is_empty());
}

#[test]
fn migration_is_idempotent() {
    let mut document = legacy_fake_hierarchy();
    migrate_legacy_hierarchical_labels(&mut document);
    let after_first = serde_json::to_vec(&document).unwrap();

    let report = migrate_legacy_hierarchical_labels(&mut document);
    let after_second = serde_json::to_vec(&document).unwrap();

    assert!(report.is_empty(), "second run creates/removes nothing");
    assert_eq!(after_first, after_second, "second run is a document no-op");
}

// ---------------------------------------------------------------------------
// Property tests
// ---------------------------------------------------------------------------

#[test]
fn connectivity_snapshot_is_deterministic() {
    let document = canonical_hierarchy();
    let baseline = ConnectivitySnapshot::build(&document);
    for _ in 0..64 {
        assert_eq!(ConnectivitySnapshot::build(&document), baseline);
    }
}

fn lcg(state: u64) -> u64 {
    state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407)
}

/// Fuzz doc: a wired sheet symbol + wired port (exercise move-sync) plus room to
/// add/remove unwired ports and sheet symbols.
fn fuzz_document() -> CoreDocument {
    canonical_hierarchy()
}

#[test]
fn command_fuzz_never_panics_and_round_trips() {
    for sequence_seed in 1_u64..=16 {
        let mut document = fuzz_document();
        let original = document.clone();
        let original_json = serde_json::to_vec(&original).unwrap();
        let mut stack = CommandStack::with_limits(HistoryLimits {
            max_entries: 4_096,
            max_bytes: 256 * 1024 * 1024,
        });
        let mut added_ports: Vec<HierarchicalPortId> = Vec::new();
        let mut added_syms: Vec<SheetSymbolId> = Vec::new();
        let root = SheetId::new("root");
        let sub = SheetId::new("sub");
        let mut state = sequence_seed;

        for step in 0..256_u128 {
            state = lcg(state);
            let point = Point::new(
                (i64::try_from(state % 200).unwrap_or_default() - 100) * 40,
                (i64::try_from((state >> 20) % 200).unwrap_or_default() - 100) * 40,
            );
            let action = state % 8;
            let seed = 0x10_0000 + sequence_seed as u128 * 0x1000 + step;
            let command = match action {
                0 => Command::MoveSheetSymbol {
                    sheet: root.clone(),
                    sheet_symbol: ss_id(),
                    to: point,
                },
                1 => Command::MoveHierarchicalPort {
                    sheet: sub.clone(),
                    port: port_id(),
                    to: point,
                },
                2 => Command::RenameHierarchicalPort {
                    sheet: sub.clone(),
                    port: port_id(),
                    name: format!("w{step}"),
                },
                3 => Command::RenameSheetPin {
                    sheet: root.clone(),
                    sheet_symbol: ss_id(),
                    pin: pin_id(),
                    name: format!("w{step}"),
                },
                4 => Command::AddHierarchicalPort {
                    sheet: sub.clone(),
                    port: Box::new(HierarchicalPort {
                        id: HierarchicalPortId::new(uuid(seed)),
                        name: format!("x{step}"),
                        direction: PortDirection::Passive,
                        position: point,
                        orientation: Orientation::Right,
                    }),
                },
                5 => match added_ports.pop() {
                    Some(port) => Command::RemoveHierarchicalPort {
                        sheet: sub.clone(),
                        port,
                    },
                    None => continue,
                },
                6 => Command::AddSheetSymbol {
                    sheet: root.clone(),
                    sheet_symbol: Box::new(SheetSymbol {
                        id: SheetSymbolId::new(uuid(seed)),
                        child: sub.clone(),
                        position: point,
                        body: Rect::new(Point::new(0, 0), Point::new(200, 100)),
                        pins: BTreeMap::new(),
                        pin_order: Vec::new(),
                    }),
                },
                _ => match added_syms.pop() {
                    Some(sheet_symbol) => Command::RemoveSheetSymbol {
                        sheet: root.clone(),
                        sheet_symbol,
                    },
                    None => continue,
                },
            };

            if stack.execute(&mut document, command).is_ok() {
                assert!(
                    document.validate().is_empty(),
                    "seed {sequence_seed} step {step}: {:?}",
                    document.validate()
                );
                match action {
                    4 => added_ports.push(HierarchicalPortId::new(uuid(seed))),
                    6 => added_syms.push(SheetSymbolId::new(uuid(seed))),
                    _ => {}
                }
            }
        }

        let generated_json = serde_json::to_vec(&document).unwrap();
        let steps = stack.undo_len();
        for _ in 0..steps {
            stack.undo(&mut document).expect("undo");
        }
        assert_eq!(
            serde_json::to_vec(&document).unwrap(),
            original_json,
            "seed {sequence_seed}: full undo restores the original byte-for-byte"
        );
        for _ in 0..steps {
            stack.redo(&mut document).expect("redo");
        }
        assert_eq!(
            serde_json::to_vec(&document).unwrap(),
            generated_json,
            "seed {sequence_seed}: full redo restores the generated document"
        );
    }
}

// ---------------------------------------------------------------------------
// C1: migration re-anchors wires (connectivity is anchor-only)
// ---------------------------------------------------------------------------

/// Legacy fake hierarchy WITH wires ending on both labels: a child wire ending
/// at the child "CLK" label and a parent wire ending at the parent "sub/CLK"
/// label, each as a loose free-node terminus.
fn legacy_fake_hierarchy_wired() -> CoreDocument {
    let mut document = legacy_fake_hierarchy();
    // Child wire: free (300,500) -> child label (500,500).
    {
        let child = document.sheets.get_mut(&SheetId::new("sub")).unwrap();
        let a = free_node(0xB010, Point::new(300, 500));
        let b = free_node(0xB011, Point::new(500, 500));
        child.nodes.insert(a.id, a.clone());
        child.nodes.insert(b.id, b.clone());
        let path = single_edge_path(0xB100, free_endpoint(&a), free_endpoint(&b));
        child.wire_paths.insert(path.id, path);
    }
    // Parent wire: free (800,1040) -> parent label (1000,1040).
    {
        let root = document.sheets.get_mut(&SheetId::new("root")).unwrap();
        let a = free_node(0xB020, Point::new(800, 1040));
        let b = free_node(0xB021, Point::new(1000, 1040));
        root.nodes.insert(a.id, a.clone());
        root.nodes.insert(b.id, b.clone());
        let path = single_edge_path(0xB200, free_endpoint(&a), free_endpoint(&b));
        root.wire_paths.insert(path.id, path);
    }
    document
}

#[test]
fn wired_migration_reanchors_children_and_materialized_parent_unifies() {
    let mut document = legacy_fake_hierarchy_wired();
    let report = migrate_legacy_hierarchical_labels(&mut document);
    let port = report.created_ports[0].port;
    let net_name = report.created_ports[0].name.clone();

    // Child side (pure core): the wire ending at the old label is re-anchored to
    // the new port, and the now-orphaned free node is pruned.
    let child = &document.sheets[&SheetId::new("sub")];
    assert!(
        child
            .wire_paths
            .values()
            .flat_map(|p| p.edges.values())
            .any(|e| e.start.anchor == Anchor::Port(port) || e.end.anchor == Anchor::Port(port)),
        "child wire endpoint must re-anchor to the new port"
    );
    assert!(
        !child
            .nodes
            .values()
            .any(|n| n.position == Point::new(500, 500)),
        "the orphaned free node at the label position is pruned"
    );
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    // Idempotency: a second migration pass is a no-op on the document.
    let after_first = serde_json::to_vec(&document).unwrap();
    let second = migrate_legacy_hierarchical_labels(&mut document);
    assert!(second.is_empty());
    assert_eq!(after_first, serde_json::to_vec(&document).unwrap());

    // Parent side (the documented native contract, simulated here): one sheet
    // symbol whose "CLK" pin sits AT the parent wire endpoint, the parent wire
    // re-anchored to it, and the parent label removed.
    let pending = report.pending_parent_ports[0].clone();
    let ss = SheetSymbolId::new(uuid(0xC001));
    let pin = SheetPinId::new(uuid(0xC002));
    {
        let root = document.sheets.get_mut(&SheetId::new("root")).unwrap();
        root.sheet_symbols.insert(
            ss,
            SheetSymbol {
                id: ss,
                child: SheetId::new("sub"),
                position: pending.position,
                body: Rect::new(Point::new(0, 0), Point::new(200, 100)),
                pins: BTreeMap::from([(
                    pin,
                    SheetPin {
                        id: pin,
                        name: net_name.clone(),
                        direction: PortDirection::Bidirectional,
                        side: SheetPinSide::Left,
                        offset: Point::new(0, 0),
                    },
                )]),
                pin_order: vec![pin],
            },
        );
        for path in root.wire_paths.values_mut() {
            for edge in path.edges.values_mut() {
                for ep in [&mut edge.start, &mut edge.end] {
                    if ep.position == pending.position {
                        if let Anchor::Free(_) = ep.anchor {
                            ep.anchor = Anchor::SheetPin(SheetPinAnchor {
                                sheet_symbol: ss,
                                pin,
                            });
                        }
                    }
                }
            }
        }
        root.labels.remove(&pending.label);
    }
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    // The whole hierarchy is now ONE net with no severed connectivity.
    let snapshot = ConnectivitySnapshot::build(&document);
    assert!(
        !snapshot.diagnostics.iter().any(|d| matches!(
            d,
            ConnectivityDiagnostic::UnboundSheetPin { .. }
                | ConnectivityDiagnostic::UnboundHierarchicalPort { .. }
        )),
        "no unbound diagnostics: {:?}",
        snapshot.diagnostics
    );
    let pin_net = snapshot.sheet_pin_nets[&(ss, pin)];
    let port_net = snapshot.port_nets[&port];
    assert_eq!(
        pin_net, port_net,
        "parent pin and child port unify into one net"
    );
    let resolved = &snapshot.nets[&pin_net];
    assert!(resolved.sheet_pins.contains(&(ss, pin)));
    assert!(resolved.ports.contains(&port));
    assert_eq!(
        resolved.edges.len(),
        2,
        "both the parent and child wire edges belong to the unified net"
    );
}

// ---------------------------------------------------------------------------
// M3: self-instantiation + cycle rejection
// ---------------------------------------------------------------------------

fn bare_sheet_symbol(seed: u128, child: &SheetId) -> SheetSymbol {
    SheetSymbol {
        id: SheetSymbolId::new(uuid(seed)),
        child: child.clone(),
        position: Point::new(0, 0),
        body: Rect::new(Point::new(0, 0), Point::new(200, 100)),
        pins: BTreeMap::new(),
        pin_order: Vec::new(),
    }
}

fn sheets_document(ids: &[&str]) -> CoreDocument {
    let mut document = CoreDocument::empty();
    let mut order = Vec::new();
    for id in ids {
        let sheet_id = SheetId::new(*id);
        document
            .sheets
            .insert(sheet_id.clone(), Sheet::empty(sheet_id.clone(), *id, "/"));
        order.push(sheet_id);
    }
    document.sheet_order = order;
    document
}

#[test]
fn sheet_symbol_instantiating_its_own_host_is_rejected() {
    let mut document = sheets_document(&["root"]);
    let root = SheetId::new("root");
    let sym = bare_sheet_symbol(0xD001, &root);
    document
        .sheets
        .get_mut(&root)
        .unwrap()
        .sheet_symbols
        .insert(sym.id, sym);

    let errors = document.validate();
    assert!(
        errors
            .iter()
            .any(|e| matches!(e, ValidationError::SheetSymbolSelfChild { .. })),
        "{errors:?}"
    );
    // A degenerate self-edge must NOT also be reported as a length>=2 cycle.
    assert!(!errors
        .iter()
        .any(|e| matches!(e, ValidationError::SheetInstantiationCycle { .. })));
}

#[test]
fn two_sheets_instantiating_each_other_form_a_cycle() {
    let mut document = sheets_document(&["a", "b"]);
    let a = SheetId::new("a");
    let b = SheetId::new("b");
    let sa = bare_sheet_symbol(0xD010, &b);
    let sb = bare_sheet_symbol(0xD011, &a);
    document
        .sheets
        .get_mut(&a)
        .unwrap()
        .sheet_symbols
        .insert(sa.id, sa);
    document
        .sheets
        .get_mut(&b)
        .unwrap()
        .sheet_symbols
        .insert(sb.id, sb);

    let errors = document.validate();
    let cycles: Vec<_> = errors
        .iter()
        .filter(|e| matches!(e, ValidationError::SheetInstantiationCycle { .. }))
        .collect();
    assert_eq!(
        cycles.len(),
        2,
        "both sheets on the 2-cycle report: {errors:?}"
    );
}

#[test]
fn three_sheet_instantiation_cycle_is_rejected() {
    let mut document = sheets_document(&["a", "b", "c"]);
    let a = SheetId::new("a");
    let b = SheetId::new("b");
    let c = SheetId::new("c");
    let sa = bare_sheet_symbol(0xD020, &b); // a -> b
    let sb = bare_sheet_symbol(0xD021, &c); // b -> c
    let sc = bare_sheet_symbol(0xD022, &a); // c -> a
    document
        .sheets
        .get_mut(&a)
        .unwrap()
        .sheet_symbols
        .insert(sa.id, sa);
    document
        .sheets
        .get_mut(&b)
        .unwrap()
        .sheet_symbols
        .insert(sb.id, sb);
    document
        .sheets
        .get_mut(&c)
        .unwrap()
        .sheet_symbols
        .insert(sc.id, sc);

    let errors = document.validate();
    assert_eq!(
        errors
            .iter()
            .filter(|e| matches!(e, ValidationError::SheetInstantiationCycle { .. }))
            .count(),
        3,
        "every sheet on the 3-cycle reports: {errors:?}"
    );
}

#[test]
fn acyclic_instantiation_dag_is_valid() {
    // a -> b, a -> c, b -> c : a diamond DAG, no cycle.
    let mut document = sheets_document(&["a", "b", "c"]);
    let a = SheetId::new("a");
    let b = SheetId::new("b");
    let c = SheetId::new("c");
    document.sheets.get_mut(&a).unwrap().sheet_symbols.insert(
        SheetSymbolId::new(uuid(0xD030)),
        bare_sheet_symbol(0xD030, &b),
    );
    document.sheets.get_mut(&a).unwrap().sheet_symbols.insert(
        SheetSymbolId::new(uuid(0xD031)),
        bare_sheet_symbol(0xD031, &c),
    );
    document.sheets.get_mut(&b).unwrap().sheet_symbols.insert(
        SheetSymbolId::new(uuid(0xD032)),
        bare_sheet_symbol(0xD032, &c),
    );

    assert!(
        !document
            .validate()
            .iter()
            .any(|e| matches!(e, ValidationError::SheetInstantiationCycle { .. })),
        "a DAG must not be flagged as a cycle"
    );
}
