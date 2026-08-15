//! Golden tests: electrical connectivity survives symbol moves.

use std::collections::{BTreeSet, HashSet};

use egui::Pos2;

use crate::canvas::{PinEndpoint, Sym};
use crate::editor::document::export_document;
use crate::editor::SchematicEditor;

fn pin_net_set(editor: &SchematicEditor) -> BTreeSet<String> {
    let mut doc = tokito::models::SchematicDocument::empty();
    export_document(editor, &std::collections::HashMap::new(), &mut doc);
    let (body, _) = doc.to_replace_schematic();
    body.pins
        .iter()
        .map(|p| format!("{}:{}:{}", p.instance_ref, p.pin_name, p.net_name))
        .collect()
}

#[test]
fn netlist_topology_stable_after_symbol_move() {
    let mut editor = SchematicEditor::default();
    editor.symbols.push(Sym {
        uid: uuid::Uuid::new_v4(),
        ref_des: "R1".into(),
        part_id: None,
        pos: Pos2::new(200.0, 200.0),
        rotation_deg: 0.0,
        mirror: tokito::models::MirrorMode::None,
        pins: vec!["1".into(), "2".into()],
        footprint_ref: None,
        symbol_id: None,
        pin_layout: vec![("1".into(), -40.0, 0.0), ("2".into(), 40.0, 0.0)],
        pin_electrical: std::collections::HashMap::new(),
        value: "10k".into(),
        fields: Default::default(),
    });

    let net = "SIGNAL".to_string();
    let r1 = editor.symbols[0].clone();
    editor.push_wire_between(PinEndpoint::of(&r1, "1"), PinEndpoint::of(&r1, "2"), net);
    editor.refresh_wire_connectivity();
    assert!(editor.commit_projection());
    editor.clear_history();
    let before = pin_net_set(&editor);

    assert!(
        before.iter().any(|p| p.contains("SIGNAL")),
        "expected wired net before move: {before:?}"
    );

    let moved_refs = HashSet::from(["R1".to_string()]);
    editor.prepare_wires_for_symbol_move(&moved_refs);
    editor.symbols[0].pos += egui::vec2(120.0, 80.0);
    editor.sync_wires_after_symbol_move();
    assert!(editor.commit_symbol_transforms());

    let after = pin_net_set(&editor);
    assert_eq!(
        before, after,
        "pin→net map must be unchanged after symbol move"
    );
}
