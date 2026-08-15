//! P5 real bus semantics: model + connectivity + commands + migration.
//!
//! Fixture-first (§2.6): the canonical flow is
//! `bus DATA[0..3] → ripper taps DATA2 → wire from ripper to a pin = the DATA2
//! net`, exercised WIRED end-to-end (not just model asserts), because the P4
//! review found the critical bug in exactly the untested-wired-path gap.

use std::collections::BTreeMap;

use tokito_schematic_core::*;
use uuid::Uuid;

fn uuid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn lcg(state: u64) -> u64 {
    state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407)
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

/// A one-pin passive symbol whose absolute pin lands exactly at `position`.
fn pin_symbol(seed: u128, position: Point) -> (SymbolInstance, PinKey) {
    let id = SymbolId::new(uuid(seed));
    let key = PinKey::new("1");
    let symbol = SymbolInstance {
        id,
        part_id: None,
        library_id: Some("Fixture:OnePin".into()),
        reference: format!("U{seed}"),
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
                name: "P".into(),
                electrical_type: ElectricalPinType::Passive,
                offset: Point::ORIGIN,
                orientation: Orientation::Right,
                visible: true,
            },
        )]),
        pin_order: vec![key.clone()],
        body: None,
    };
    (symbol, key)
}

/// A horizontal single-edge bus from `start` to `end`.
fn horizontal_bus(seed: u128, name: &str, start: Point, end: Point) -> BusPath {
    let edge_id = BusEdgeId::new(uuid(seed + 1));
    BusPath {
        id: BusPathId::new(uuid(seed)),
        name: BusName::parse(name).expect("valid bus name"),
        edges: BTreeMap::from([(
            edge_id,
            BusEdge {
                id: edge_id,
                start,
                end,
            },
        )]),
        edge_order: vec![edge_id],
    }
}

fn bus_entry(
    seed: u128,
    bus: BusPathId,
    member: &str,
    bus_point: Point,
    wire_point: Point,
) -> BusEntry {
    BusEntry {
        id: BusEntryId::new(uuid(seed)),
        bus,
        member: member.to_string(),
        bus_point,
        wire_point,
    }
}

/// A single-edge wire whose start anchors to a bus ripper and whose end anchors
/// to a symbol pin — the WIRED ripper-to-pin path.
fn wire_entry_to_pin(
    seed: u128,
    entry: BusEntryId,
    entry_at: Point,
    symbol: SymbolId,
    pin: PinKey,
    pin_at: Point,
) -> WirePath {
    let edge_id = WireEdgeId::new(uuid(seed + 1));
    WirePath {
        id: WirePathId::new(uuid(seed)),
        logical_net: None,
        edges: BTreeMap::from([(
            edge_id,
            WireEdge {
                id: edge_id,
                start: WireEndpoint {
                    position: entry_at,
                    anchor: Anchor::BusEntry(entry),
                },
                end: WireEndpoint {
                    position: pin_at,
                    anchor: Anchor::Pin(PinAnchor {
                        symbol_id: symbol,
                        pin,
                        legacy: None,
                    }),
                },
            },
        )]),
        edge_order: vec![edge_id],
    }
}

/// Place a horizontal bus at `bus_y`, a ripper tapping `member`, and a wire from
/// the ripper to a fresh pin — the wired ripper-to-pin path at an arbitrary row.
/// Returns the ripper id and the wired pin's identity.
fn bus_tap_component(
    document: &mut CoreDocument,
    sheet_id: &SheetId,
    seed: u128,
    bus_name: &str,
    member: &str,
    bus_y: i64,
) -> (BusEntryId, SymbolId, PinKey) {
    let bus = horizontal_bus(seed, bus_name, Point::new(0, bus_y), Point::new(400, bus_y));
    let bus_id = bus.id;
    let entry = bus_entry(
        seed + 0x10,
        bus_id,
        member,
        Point::new(100, bus_y),
        Point::new(100, bus_y + 40),
    );
    let entry_id = entry.id;
    let (symbol, key) = pin_symbol(seed + 0x20, Point::new(300, bus_y + 40));
    let symbol_id = symbol.id;
    let wire = wire_entry_to_pin(
        seed + 0x100,
        entry_id,
        Point::new(100, bus_y + 40),
        symbol_id,
        key.clone(),
        Point::new(300, bus_y + 40),
    );
    let sheet = document.sheets.get_mut(sheet_id).expect("sheet");
    sheet.bus_paths.insert(bus_id, bus);
    sheet.bus_entries.insert(entry_id, entry);
    sheet.symbols.insert(symbol_id, symbol);
    sheet.wire_paths.insert(wire.id, wire);
    (entry_id, symbol_id, key)
}

/// Insert a standalone component `pin -> wire -> local label` named `label`.
/// Returns the pin identity so its resolved net can be compared with a bus
/// member's net.
fn labeled_pin_component(
    document: &mut CoreDocument,
    sheet_id: &SheetId,
    seed: u128,
    label: &str,
    pin_at: Point,
    label_at: Point,
) -> (SymbolId, PinKey) {
    let (symbol, key) = pin_symbol(seed, pin_at);
    let symbol_id = symbol.id;
    let node = free_node(seed + 2, label_at);
    let edge_id = WireEdgeId::new(uuid(seed + 3));
    let path_id = WirePathId::new(uuid(seed + 4));
    let wire = WirePath {
        id: path_id,
        logical_net: None,
        edges: BTreeMap::from([(
            edge_id,
            WireEdge {
                id: edge_id,
                start: WireEndpoint {
                    position: pin_at,
                    anchor: Anchor::Pin(PinAnchor {
                        symbol_id,
                        pin: key.clone(),
                        legacy: None,
                    }),
                },
                end: WireEndpoint {
                    position: label_at,
                    anchor: Anchor::Free(node.id),
                },
            },
        )]),
        edge_order: vec![edge_id],
    };
    let net_label = NetLabel {
        id: LabelId::new(uuid(seed + 5)),
        name: label.to_string(),
        kind: NetLabelKind::Local,
        position: label_at,
        orientation: Orientation::Right,
    };
    let sheet = document.sheets.get_mut(sheet_id).expect("sheet");
    sheet.symbols.insert(symbol_id, symbol);
    sheet.nodes.insert(node.id, node);
    sheet.wire_paths.insert(path_id, wire);
    sheet.labels.insert(net_label.id, net_label);
    (symbol_id, key)
}

// ---------------------------------------------------------------------------
// Canonical fixture: one bus, one ripper tapping DATA2, one wire to a pin.
// ---------------------------------------------------------------------------

const BUS: u128 = 0x6001;
const ENTRY: u128 = 0x6010;
const SYM: u128 = 0x6020;
const WIRE: u128 = 0x6100;

/// Bus `DATA[0..3]` on the top edge; ripper taps `DATA2` and a wire runs from
/// the ripper down to a pin. The net should be exactly `DATA2` and contain the
/// pin.
fn canonical_bus_document() -> (CoreDocument, SheetId, BusEntryId, SymbolId, PinKey) {
    let (mut document, sheet_id) = empty_document();
    let bus = horizontal_bus(BUS, "DATA[0..3]", Point::new(0, 0), Point::new(400, 0));
    let bus_id = bus.id;
    let entry = bus_entry(
        ENTRY,
        bus_id,
        "DATA2",
        Point::new(100, 0),
        Point::new(100, 40),
    );
    let entry_id = entry.id;
    let (symbol, key) = pin_symbol(SYM, Point::new(300, 40));
    let symbol_id = symbol.id;
    let wire = wire_entry_to_pin(
        WIRE,
        entry_id,
        Point::new(100, 40),
        symbol_id,
        key.clone(),
        Point::new(300, 40),
    );
    let sheet = document.sheets.get_mut(&sheet_id).expect("sheet");
    sheet.bus_paths.insert(bus_id, bus);
    sheet.bus_entries.insert(entry_id, entry);
    sheet.symbols.insert(symbol_id, symbol);
    sheet.wire_paths.insert(wire.id, wire);
    (document, sheet_id, entry_id, symbol_id, key)
}

#[test]
fn canonical_fixture_validates() {
    let (document, _, _, _, _) = canonical_bus_document();
    assert!(document.validate().is_empty(), "{:?}", document.validate());
}

#[test]
fn wire_through_ripper_joins_the_member_net() {
    let (document, _, entry_id, symbol_id, key) = canonical_bus_document();
    let snapshot = ConnectivitySnapshot::build(&document);

    // The ripper resolves to a net, and that net is named for the member.
    let net_id = *snapshot
        .bus_entry_nets
        .get(&entry_id)
        .expect("ripper carries a net");
    let net = &snapshot.nets[&net_id];
    assert_eq!(net.name.as_deref(), Some("DATA2"));
    assert_eq!(net.name_source, Some(NameSource::Bus));

    // WIRED end-to-end: the pin at the far end of the wire is on that same net.
    let pin_net = snapshot.pin_nets.get(&PinIdentity {
        symbol: symbol_id,
        key,
    });
    assert_eq!(pin_net, Some(&net_id), "the wired pin joins the DATA2 net");

    // No spurious diagnostics for a well-formed tap.
    assert!(
        snapshot.diagnostics.is_empty(),
        "{:?}",
        snapshot.diagnostics
    );
}

#[test]
fn two_same_name_buses_unify_member_wise() {
    let (mut document, sheet_id, _, first_symbol, first_key) = canonical_bus_document();

    // A SECOND bus, also DATA[0..3], with its own ripper tapping DATA2 and its
    // own wired pin. Same member of a same-named bus => one net.
    let bus2 = horizontal_bus(
        0x7001,
        "DATA[0..3]",
        Point::new(0, 200),
        Point::new(400, 200),
    );
    let bus2_id = bus2.id;
    let entry2 = bus_entry(
        0x7010,
        bus2_id,
        "DATA2",
        Point::new(100, 200),
        Point::new(100, 160),
    );
    let entry2_id = entry2.id;
    let (symbol2, key2) = pin_symbol(0x7020, Point::new(300, 160));
    let symbol2_id = symbol2.id;
    let wire2 = wire_entry_to_pin(
        0x7100,
        entry2_id,
        Point::new(100, 160),
        symbol2_id,
        key2.clone(),
        Point::new(300, 160),
    );
    {
        let sheet = document.sheets.get_mut(&sheet_id).expect("sheet");
        sheet.bus_paths.insert(bus2_id, bus2);
        sheet.bus_entries.insert(entry2_id, entry2);
        sheet.symbols.insert(symbol2_id, symbol2);
        sheet.wire_paths.insert(wire2.id, wire2);

        // A THIRD ripper on bus 2 tapping DATA3 with a wired pin — a DIFFERENT
        // member, so a DIFFERENT net (member-wise, not blob).
        let entry3 = bus_entry(
            0x7210,
            bus2_id,
            "DATA3",
            Point::new(200, 200),
            Point::new(200, 160),
        );
        let entry3_id = entry3.id;
        let (symbol3, key3) = pin_symbol(0x7220, Point::new(360, 160));
        let symbol3_id = symbol3.id;
        let wire3 = wire_entry_to_pin(
            0x7300,
            entry3_id,
            Point::new(200, 160),
            symbol3_id,
            key3,
            Point::new(360, 160),
        );
        sheet.bus_entries.insert(entry3_id, entry3);
        sheet.symbols.insert(symbol3_id, symbol3);
        sheet.wire_paths.insert(wire3.id, wire3);
    }
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    let snapshot = ConnectivitySnapshot::build(&document);
    let net1 = snapshot.pin_nets[&PinIdentity {
        symbol: first_symbol,
        key: first_key,
    }];
    let net2 = snapshot.pin_nets[&PinIdentity {
        symbol: symbol2_id,
        key: key2,
    }];
    assert_eq!(
        net1, net2,
        "DATA2 on two same-named buses is one net (member-wise unification)"
    );
    assert_eq!(snapshot.nets[&net1].name.as_deref(), Some("DATA2"));

    // The DATA3 tap is a separate net — buses never conduct as a blob.
    let data3 = snapshot
        .nets
        .values()
        .find(|net| net.name.as_deref() == Some("DATA3"));
    assert!(data3.is_some(), "DATA3 is its own net");
    assert_ne!(data3.unwrap().id, net1);
}

#[test]
fn local_label_joins_a_same_named_vector_member() {
    // Canonical bus DATA[0..3] with a ripper tapping DATA2, plus a hand-placed
    // local label "DATA2" on a separate component. KiCad semantics (and this
    // module's own doc comment: member nets are sheet-scoped "like a local
    // label") require ONE net — not two identically-named ones (F1).
    let (mut document, sheet_id, entry_id, _, _) = canonical_bus_document();
    let (label_sym, label_key) = labeled_pin_component(
        &mut document,
        &sheet_id,
        0x8000,
        "DATA2",
        Point::new(0, 300),
        Point::new(200, 300),
    );
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    let snapshot = ConnectivitySnapshot::build(&document);
    let member_net = snapshot.bus_entry_nets[&entry_id];
    let label_net = snapshot.pin_nets[&PinIdentity {
        symbol: label_sym,
        key: label_key,
    }];
    assert_eq!(
        member_net, label_net,
        "a local label DATA2 unifies with bus member DATA2"
    );
    assert_eq!(snapshot.nets[&member_net].name.as_deref(), Some("DATA2"));
    assert!(
        !snapshot
            .diagnostics
            .iter()
            .any(|d| matches!(d, ConnectivityDiagnostic::ConflictingNames { .. })),
        "same name, one net, no conflict: {:?}",
        snapshot.diagnostics
    );
}

#[test]
fn local_label_joins_a_same_named_group_member() {
    // Group form: a USB{DM DP} bus, a ripper tapping the dotted member net
    // USB.DP, and a hand-placed local label "USB.DP" — one net.
    let (mut document, sheet_id) = empty_document();
    let (entry_id, _, _) =
        bus_tap_component(&mut document, &sheet_id, 0x9000, "USB{DM DP}", "USB.DP", 0);
    let (label_sym, label_key) = labeled_pin_component(
        &mut document,
        &sheet_id,
        0x9200,
        "USB.DP",
        Point::new(0, 300),
        Point::new(200, 300),
    );
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    let snapshot = ConnectivitySnapshot::build(&document);
    let member_net = snapshot.bus_entry_nets[&entry_id];
    let label_net = snapshot.pin_nets[&PinIdentity {
        symbol: label_sym,
        key: label_key,
    }];
    assert_eq!(
        member_net, label_net,
        "a local label USB.DP unifies with group member USB.DP"
    );
    assert_eq!(snapshot.nets[&member_net].name.as_deref(), Some("USB.DP"));
}

#[test]
fn different_base_group_members_stay_isolated() {
    // No false short: two DIFFERENT-base group buses each tapping a `.DP` member
    // have distinct canonical net names (USB.DP vs PCIE.DP), so they must resolve
    // to two separate nets — the scope-namespace change must not over-merge.
    let (mut document, sheet_id) = empty_document();
    let (_, usb_sym, usb_key) =
        bus_tap_component(&mut document, &sheet_id, 0xA000, "USB{DM DP}", "USB.DP", 0);
    let (_, pcie_sym, pcie_key) = bus_tap_component(
        &mut document,
        &sheet_id,
        0xB000,
        "PCIE{DM DP}",
        "PCIE.DP",
        300,
    );
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    let snapshot = ConnectivitySnapshot::build(&document);
    let usb_net = snapshot.pin_nets[&PinIdentity {
        symbol: usb_sym,
        key: usb_key,
    }];
    let pcie_net = snapshot.pin_nets[&PinIdentity {
        symbol: pcie_sym,
        key: pcie_key,
    }];
    assert_ne!(
        usb_net, pcie_net,
        "USB.DP and PCIE.DP are different member nets — no false short"
    );
    assert_eq!(snapshot.nets[&usb_net].name.as_deref(), Some("USB.DP"));
    assert_eq!(snapshot.nets[&pcie_net].name.as_deref(), Some("PCIE.DP"));
}

#[test]
fn ripper_tapping_a_member_not_in_bus_is_diagnosed_but_still_conducts() {
    let (mut document, sheet_id, _, _, _) = canonical_bus_document();
    // Retarget the ripper to DATA9, which is not in DATA[0..3].
    {
        let sheet = document.sheets.get_mut(&sheet_id).expect("sheet");
        let entry = sheet
            .bus_entries
            .get_mut(&BusEntryId::new(uuid(ENTRY)))
            .unwrap();
        entry.member = "DATA9".into();
    }
    // Still structurally valid: membership is a connectivity concern, not a hard
    // validation error.
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    let snapshot = ConnectivitySnapshot::build(&document);
    assert!(
        snapshot.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            ConnectivityDiagnostic::BusEntryMemberNotInBus { member, .. } if member == "DATA9"
        )),
        "member-not-in-bus is diagnosed: {:?}",
        snapshot.diagnostics
    );
    // The wire is never silently detached: it still carries a DATA9 net.
    let net = snapshot
        .nets
        .values()
        .find(|net| net.name.as_deref() == Some("DATA9"));
    assert!(net.is_some(), "the tap still names a net");
}

#[test]
fn bus_name_on_a_hierarchical_port_is_a_diagnosed_limit() {
    let (mut document, sheet_id) = empty_document();
    let port_id = HierarchicalPortId::new(uuid(0x8001));
    {
        let sheet = document.sheets.get_mut(&sheet_id).expect("sheet");
        sheet.hierarchical_ports.insert(
            port_id,
            HierarchicalPort {
                id: port_id,
                name: "DATA[0..3]".into(),
                direction: PortDirection::Bidirectional,
                position: Point::new(0, 0),
                orientation: Orientation::Right,
            },
        );
    }
    let snapshot = ConnectivitySnapshot::build(&document);
    assert!(
        snapshot.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            ConnectivityDiagnostic::BusThroughHierarchyUnsupported { name, .. } if name == "DATA[0..3]"
        )),
        "a bus-named boundary crossing is reported, never bound wrongly: {:?}",
        snapshot.diagnostics
    );
}

// ---------------------------------------------------------------------------
// Commands: atomic / reversible / in-use safety.
// ---------------------------------------------------------------------------

#[test]
fn bus_commands_round_trip_through_undo_redo() {
    let (mut document, sheet_id) = empty_document();
    let original = document.clone();
    let mut stack = CommandStack::default();

    let bus = horizontal_bus(0xA001, "DATA[0..3]", Point::new(0, 0), Point::new(400, 0));
    let bus_id = bus.id;
    stack
        .execute(
            &mut document,
            Command::PutBusPath {
                sheet: sheet_id.clone(),
                bus_path: Box::new(bus),
            },
        )
        .expect("put bus");

    let entry = bus_entry(
        0xA010,
        bus_id,
        "DATA1",
        Point::new(80, 0),
        Point::new(80, 40),
    );
    let entry_id = entry.id;
    stack
        .execute(
            &mut document,
            Command::AddBusEntry {
                sheet: sheet_id.clone(),
                entry: Box::new(entry),
            },
        )
        .expect("add entry");
    stack
        .execute(
            &mut document,
            Command::MoveBusEntry {
                sheet: sheet_id.clone(),
                entry: entry_id,
                bus_point: Point::new(120, 0),
                wire_point: Point::new(120, 40),
            },
        )
        .expect("move entry");
    stack
        .execute(
            &mut document,
            Command::RenameBus {
                sheet: sheet_id.clone(),
                bus_path: bus_id,
                name: "ADDR{a b}".into(),
            },
        )
        .expect("rename bus");
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    let generated = document.clone();
    let steps = stack.undo_len();
    for _ in 0..steps {
        stack.undo(&mut document).expect("undo");
    }
    assert_eq!(document, original, "undo restores the empty document");
    for _ in 0..steps {
        stack.redo(&mut document).expect("redo");
    }
    assert_eq!(document, generated, "redo restores the built document");
}

#[test]
fn removing_a_bus_still_tapped_is_refused() {
    let (mut document, sheet_id, _, _, _) = canonical_bus_document();
    let error = execute(
        &mut document,
        Command::RemoveBusPath {
            sheet: sheet_id,
            bus_path: BusPathId::new(uuid(BUS)),
        },
    )
    .expect_err("a tapped bus cannot be removed");
    assert!(matches!(error, CommandError::BusPathInUse(_)));
}

#[test]
fn removing_a_ripper_with_a_wire_is_refused() {
    let (mut document, sheet_id, entry_id, _, _) = canonical_bus_document();
    let error = execute(
        &mut document,
        Command::RemoveBusEntry {
            sheet: sheet_id,
            entry: entry_id,
        },
    )
    .expect_err("a wired ripper cannot be removed");
    assert!(matches!(error, CommandError::BusEntryInUse(_)));
}

#[test]
fn move_bus_entry_keeps_the_wire_attached() {
    let (mut document, sheet_id, entry_id, symbol_id, key) = canonical_bus_document();
    let mut stack = CommandStack::default();
    stack
        .execute(
            &mut document,
            Command::MoveBusEntry {
                sheet: sheet_id.clone(),
                entry: entry_id,
                bus_point: Point::new(160, 0),
                // Move the wire point off the pin's row so the leg re-bends.
                wire_point: Point::new(160, 80),
            },
        )
        .expect("move ripper");
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    // The wire still terminates on the DATA2 net and the pin still joins it.
    let snapshot = ConnectivitySnapshot::build(&document);
    let net_id = snapshot.bus_entry_nets[&entry_id];
    assert_eq!(snapshot.nets[&net_id].name.as_deref(), Some("DATA2"));
    assert_eq!(
        snapshot.pin_nets.get(&PinIdentity {
            symbol: symbol_id,
            key,
        }),
        Some(&net_id),
        "the pin stays wired to DATA2 across the move"
    );

    stack.undo(&mut document).expect("undo move");
    let (baseline, _, _, _, _) = canonical_bus_document();
    assert_eq!(document, baseline, "undo restores the ripper exactly");
}

#[test]
fn renaming_a_bus_to_an_invalid_name_is_refused() {
    let (mut document, sheet_id, _, _, _) = canonical_bus_document();
    let error = execute(
        &mut document,
        Command::RenameBus {
            sheet: sheet_id,
            bus_path: BusPathId::new(uuid(BUS)),
            name: "not-a-bus".into(),
        },
    )
    .expect_err("a scalar is not a bus name");
    assert!(matches!(error, CommandError::InvalidBusName(_)));
}

#[test]
fn rename_rebinds_members_and_surfaces_the_orphan_then_heals() {
    let (mut document, sheet_id, entry_id, _, _) = canonical_bus_document();
    let mut stack = CommandStack::default();

    // DATA2 is in DATA[0..3]: no diagnostic to start.
    assert!(ConnectivitySnapshot::build(&document)
        .diagnostics
        .is_empty());

    // Rename to a range that no longer contains DATA2 → the tap is orphaned.
    stack
        .execute(
            &mut document,
            Command::RenameBus {
                sheet: sheet_id.clone(),
                bus_path: BusPathId::new(uuid(BUS)),
                name: "DATA[4..7]".into(),
            },
        )
        .expect("rename away");
    let orphaned = ConnectivitySnapshot::build(&document);
    assert!(
        orphaned.diagnostics.iter().any(|diagnostic| matches!(
            diagnostic,
            ConnectivityDiagnostic::BusEntryMemberNotInBus { entry, .. } if *entry == entry_id
        )),
        "the rename orphans the DATA2 tap: {:?}",
        orphaned.diagnostics
    );

    // Rename back to a range that includes DATA2 → the diagnostic heals, and the
    // rename never cascaded into the ripper (its member string is unchanged).
    stack
        .execute(
            &mut document,
            Command::RenameBus {
                sheet: sheet_id,
                bus_path: BusPathId::new(uuid(BUS)),
                name: "DATA[0..7]".into(),
            },
        )
        .expect("rename back");
    let healed = ConnectivitySnapshot::build(&document);
    assert!(healed.diagnostics.is_empty(), "{:?}", healed.diagnostics);
    let entry = document
        .bus_entry(entry_id)
        .expect("ripper survives rename");
    assert_eq!(entry.member, "DATA2", "rename never rewrites the ripper");
}

// ---------------------------------------------------------------------------
// Validation & resource limits.
// ---------------------------------------------------------------------------

#[test]
fn validation_rejects_ripper_off_the_bus_and_bad_geometry() {
    let (mut document, sheet_id, entry_id, _, _) = canonical_bus_document();
    {
        let sheet = document.sheets.get_mut(&sheet_id).expect("sheet");
        // Move the bus_point off every bus edge.
        sheet.bus_entries.get_mut(&entry_id).unwrap().bus_point = Point::new(100, 999);
        // Corrupt the bus edge to be non-orthogonal.
        let bus = sheet.bus_paths.get_mut(&BusPathId::new(uuid(BUS))).unwrap();
        let edge_id = *bus.edge_order.first().unwrap();
        bus.edges.get_mut(&edge_id).unwrap().end = Point::new(400, 40);
    }
    let errors = document.validate();
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, ValidationError::NonOrthogonalBusEdge { .. })),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, ValidationError::BusEntryNotOnBus { .. })),
        "{errors:?}"
    );
}

#[test]
fn validation_rejects_a_dangling_ripper_bus_reference() {
    let (mut document, sheet_id) = empty_document();
    let entry = bus_entry(
        0xB001,
        BusPathId::new(uuid(0xDEAD)),
        "DATA0",
        Point::new(0, 0),
        Point::new(0, 40),
    );
    document
        .sheets
        .get_mut(&sheet_id)
        .unwrap()
        .bus_entries
        .insert(entry.id, entry);
    assert!(document
        .validate()
        .iter()
        .any(|error| matches!(error, ValidationError::BusEntryMissingBus { .. })));
}

#[test]
fn resource_limits_cap_the_vector_span() {
    let (mut document, sheet_id) = empty_document();
    let name = format!("W[0..{}]", MAX_BUS_VECTOR_SPAN - 1);
    let bus = horizontal_bus(0xC001, &name, Point::new(0, 0), Point::new(40, 0));
    document
        .sheets
        .get_mut(&sheet_id)
        .unwrap()
        .bus_paths
        .insert(bus.id, bus);
    // Within the span cap the document is fine, but a tighter limit rejects it.
    assert!(document
        .check_resource_limits(ResourceLimits::PRODUCTION)
        .is_ok());
    let error = document
        .check_resource_limits(ResourceLimits {
            max_bus_vector_span: 8,
            ..ResourceLimits::PRODUCTION
        })
        .expect_err("an over-wide vector is rejected");
    assert!(matches!(error, ResourceLimitError::BusVectorSpan { .. }));
}

// ---------------------------------------------------------------------------
// Migration: deterministic + idempotent, wires untouched.
// ---------------------------------------------------------------------------

fn free_node(seed: u128, position: Point) -> TopologyNode {
    TopologyNode {
        id: NodeId::new(uuid(seed)),
        kind: NodeKind::Free,
        position,
    }
}

/// A document with legacy `Bus` stubs (a bus-expression name, a plain scalar,
/// and an unnamed one) plus an ordinary free-node wire that must survive intact.
fn legacy_stub_document() -> (CoreDocument, SheetId, WirePathId) {
    let (mut document, sheet_id) = empty_document();
    let sheet = document.sheets.get_mut(&sheet_id).expect("sheet");
    sheet.buses.insert(
        BusId::new(uuid(0xD001)),
        Bus {
            id: BusId::new(uuid(0xD001)),
            start: Point::new(0, 0),
            end: Point::new(400, 0),
            name: Some("DATA[0..3]".into()),
        },
    );
    sheet.buses.insert(
        BusId::new(uuid(0xD002)),
        Bus {
            id: BusId::new(uuid(0xD002)),
            start: Point::new(0, 80),
            end: Point::new(400, 80),
            name: Some("MYBUS".into()),
        },
    );
    sheet.buses.insert(
        BusId::new(uuid(0xD003)),
        Bus {
            id: BusId::new(uuid(0xD003)),
            start: Point::new(0, 160),
            end: Point::new(400, 160),
            name: None,
        },
    );

    // An ordinary wire the migration must never touch.
    let start = free_node(0xD100, Point::new(0, 300));
    let end = free_node(0xD101, Point::new(400, 300));
    let edge_id = WireEdgeId::new(uuid(0xD110));
    let path_id = WirePathId::new(uuid(0xD120));
    sheet.nodes.insert(start.id, start.clone());
    sheet.nodes.insert(end.id, end.clone());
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
                        position: start.position,
                        anchor: Anchor::Free(start.id),
                    },
                    end: WireEndpoint {
                        position: end.position,
                        anchor: Anchor::Free(end.id),
                    },
                },
            )]),
            edge_order: vec![edge_id],
        },
    );
    (document, sheet_id, path_id)
}

#[test]
fn bus_migration_upgrades_named_stubs_and_flags_scalars() {
    let (mut document, sheet_id, wire_id) = legacy_stub_document();
    let wire_before = document.sheets[&sheet_id].wire_paths[&wire_id].clone();

    let report = migrate_legacy_bus_stubs(&mut document);
    assert!(document.validate().is_empty(), "{:?}", document.validate());

    // Two named stubs migrated; the bus-expression verbatim, the scalar wrapped.
    assert_eq!(report.migrated.len(), 2);
    let vector = report
        .migrated
        .iter()
        .find(|migrated| migrated.name == "DATA[0..3]")
        .expect("vector migrated");
    assert!(!vector.single_member_group);
    let scalar = report
        .migrated
        .iter()
        .find(|migrated| migrated.single_member_group)
        .expect("scalar wrapped as single-member group");
    assert_eq!(scalar.name, "MYBUS{MYBUS}");

    // The unnamed stub is skipped and left in place.
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].reason, BusSkipReason::Unnamed);

    let sheet = &document.sheets[&sheet_id];
    assert_eq!(sheet.bus_paths.len(), 2, "two real buses created");
    assert_eq!(sheet.buses.len(), 1, "only the unnamed stub remains");
    assert_eq!(
        sheet.wire_paths[&wire_id], wire_before,
        "the ordinary wire is untouched"
    );
}

#[test]
fn bus_migration_is_deterministic_and_idempotent_with_wires() {
    // Determinism: two independent runs from the same input agree byte-for-byte.
    let (mut first, _, _) = legacy_stub_document();
    let (mut second, _, _) = legacy_stub_document();
    migrate_legacy_bus_stubs(&mut first);
    migrate_legacy_bus_stubs(&mut second);
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        serde_json::to_vec(&second).unwrap(),
        "migration is deterministic"
    );

    // Idempotency: a second pass is a document no-op.
    let after_first = serde_json::to_vec(&first).unwrap();
    let report_two = migrate_legacy_bus_stubs(&mut first);
    assert!(report_two.is_empty(), "second pass migrates nothing");
    assert_eq!(
        serde_json::to_vec(&first).unwrap(),
        after_first,
        "second pass leaves the document byte-identical"
    );
}

// ---------------------------------------------------------------------------
// Determinism: the snapshot is a pure function of the document.
// ---------------------------------------------------------------------------

#[test]
fn connectivity_snapshot_is_deterministic_over_64_builds() {
    let (mut document, sheet_id, _, _, _) = canonical_bus_document();
    // Add a second same-named bus + tap so unification participates too.
    let bus2 = horizontal_bus(
        0xE001,
        "DATA[0..3]",
        Point::new(0, 200),
        Point::new(400, 200),
    );
    let bus2_id = bus2.id;
    let entry2 = bus_entry(
        0xE010,
        bus2_id,
        "DATA2",
        Point::new(100, 200),
        Point::new(100, 160),
    );
    let entry2_id = entry2.id;
    let (symbol2, key2) = pin_symbol(0xE020, Point::new(300, 160));
    let symbol2_id = symbol2.id;
    let wire2 = wire_entry_to_pin(
        0xE100,
        entry2_id,
        Point::new(100, 160),
        symbol2_id,
        key2,
        Point::new(300, 160),
    );
    let sheet = document.sheets.get_mut(&sheet_id).expect("sheet");
    sheet.bus_paths.insert(bus2_id, bus2);
    sheet.bus_entries.insert(entry2_id, entry2);
    sheet.symbols.insert(symbol2_id, symbol2);
    sheet.wire_paths.insert(wire2.id, wire2);

    let baseline = ConnectivitySnapshot::build(&document);
    for _ in 0..64 {
        assert_eq!(ConnectivitySnapshot::build(&document), baseline);
    }
}

// ---------------------------------------------------------------------------
// Command fuzz over the new bus commands (mirrors hardening.rs).
// ---------------------------------------------------------------------------

fn fuzz_document() -> (CoreDocument, SheetId, BusPathId) {
    let (mut document, sheet_id) = empty_document();
    let bus = horizontal_bus(0xF001, "DATA[0..7]", Point::new(0, 0), Point::new(800, 0));
    let bus_id = bus.id;
    document
        .sheets
        .get_mut(&sheet_id)
        .unwrap()
        .bus_paths
        .insert(bus_id, bus);
    (document, sheet_id, bus_id)
}

#[test]
fn bus_command_fuzz_never_panics_and_round_trips() {
    let rename_names = ["DATA[0..7]", "ADDR{a b c}", "BUS[2..5]"];
    for sequence_seed in 1_u64..=16 {
        let (mut document, sheet_id, bus_id) = fuzz_document();
        let original_json = serde_json::to_vec(&document).unwrap();
        let mut stack = CommandStack::with_limits(HistoryLimits {
            max_entries: 4_096,
            max_bytes: 256 * 1024 * 1024,
        });
        let mut added: Vec<BusEntryId> = Vec::new();
        let mut state = sequence_seed;

        for step in 0..256_u128 {
            state = lcg(state);
            let action = state % 6;
            let seed = 0xF0_0000 + sequence_seed as u128 * 0x1000 + step;
            let along = (i64::try_from(state % 20).unwrap_or_default()) * 40;
            let member = format!("DATA{}", state % 10); // 0..9: sometimes off-bus
            let command = match action {
                0 => Command::AddBusEntry {
                    sheet: sheet_id.clone(),
                    entry: Box::new(bus_entry(
                        seed,
                        bus_id,
                        &member,
                        Point::new(along, 0),
                        Point::new(along, 40),
                    )),
                },
                1 => match added.last().copied() {
                    Some(entry) => Command::MoveBusEntry {
                        sheet: sheet_id.clone(),
                        entry,
                        bus_point: Point::new(along, 0),
                        wire_point: Point::new(along, 40),
                    },
                    None => continue,
                },
                2 => match added.pop() {
                    Some(entry) => Command::RemoveBusEntry {
                        sheet: sheet_id.clone(),
                        entry,
                    },
                    None => continue,
                },
                3 => Command::RenameBus {
                    sheet: sheet_id.clone(),
                    bus_path: bus_id,
                    name: rename_names[(state as usize / 7) % rename_names.len()].into(),
                },
                4 => Command::PutBusPath {
                    sheet: sheet_id.clone(),
                    bus_path: Box::new(horizontal_bus(
                        0xF001,
                        "DATA[0..7]",
                        Point::new(0, 0),
                        Point::new(800, 0),
                    )),
                },
                _ => Command::RemoveBusPath {
                    sheet: sheet_id.clone(),
                    bus_path: bus_id,
                },
            };

            if stack.execute(&mut document, command).is_ok() {
                assert!(
                    document.validate().is_empty(),
                    "seed {sequence_seed} step {step}: {:?}",
                    document.validate()
                );
                // Building connectivity must never panic, even mid-sequence.
                let _ = ConnectivitySnapshot::build(&document);
                if action == 0 {
                    added.push(BusEntryId::new(uuid(seed)));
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
            "seed {sequence_seed}: full undo restores the original"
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
