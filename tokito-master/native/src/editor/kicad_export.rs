//! KiCad interchange: `.kicad_sch` schematic export and `.net` netlist export.
//!
//! The schematic exporter writes a flat (single-page) KiCad 8 schematic with
//! an embedded `lib_symbols` section built from the document's symbol cache,
//! so the file is self-contained. Multi-sheet documents are flattened onto
//! one page. Coordinates convert from world units (grid 40) to millimetres
//! (grid 1.27), both Y-down.

use std::fmt::Write as _;

use tokito::models::{
    NetLabelKind, PageSize, PinOrientation, PortDirection, ReplaceSchematic, SchematicDocument,
    SchematicSheet, SheetPinSide,
};
use uuid::Uuid;

use crate::canvas::{GRID_PX, SCH_MM_PER_GRID};
use crate::symbol_format::{quote_string, symbol_to_sexpr_block, SymbolLibFile};

fn mm(v: f64) -> String {
    let v = v * f64::from(SCH_MM_PER_GRID) / f64::from(GRID_PX);
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// Our 90°-step rotation is clockwise in Y-down screen space; KiCad's placed
/// symbol angle is counter-clockwise.
fn kicad_angle(rotation_deg: f64) -> i32 {
    (360 - (rotation_deg.rem_euclid(360.0).round() as i32)) % 360
}

/// KiCad hierarchy pin/label shape keyword for a typed direction.
fn kicad_port_shape(direction: PortDirection) -> &'static str {
    match direction {
        PortDirection::Input => "input",
        PortDirection::Output => "output",
        PortDirection::Bidirectional => "bidirectional",
        PortDirection::Passive => "passive",
    }
}

/// Angle of a sheet pin sitting on a given body edge (KiCad convention: the pin
/// points into the sheet block).
fn kicad_sheet_pin_angle(side: SheetPinSide) -> i32 {
    match side {
        SheetPinSide::Left => 0,
        SheetPinSide::Right => 180,
        SheetPinSide::Top => 270,
        SheetPinSide::Bottom => 90,
    }
}

/// Angle of a hierarchical label for a given orientation.
fn kicad_hier_label_angle(orientation: PinOrientation) -> i32 {
    match orientation {
        PinOrientation::Right => 0,
        PinOrientation::Up => 90,
        PinOrientation::Left => 180,
        PinOrientation::Down => 270,
    }
}

fn kicad_paper(page: Option<&PageSize>) -> String {
    let Some(page) = page else {
        return "\"A4\"".to_string();
    };
    let (w_mm, h_mm) = page.to_mm();
    let portrait = h_mm > w_mm;
    let long = w_mm.max(h_mm);
    let short = w_mm.min(h_mm);
    let name = if close_mm(long, 420.0) && close_mm(short, 297.0) {
        "A3"
    } else if close_mm(long, 594.0) && close_mm(short, 420.0) {
        "A2"
    } else if close_mm(long, 297.0) && close_mm(short, 210.0) {
        "A4"
    } else if close_mm(long, 210.0) && close_mm(short, 148.0) {
        "A5"
    } else if close_mm(long, 279.4) && close_mm(short, 215.9) {
        "A"
    } else {
        return format!("\"User\" {} {}", paper_mm(w_mm), paper_mm(h_mm));
    };
    if portrait {
        format!("\"{name}\" portrait")
    } else {
        format!("\"{name}\"")
    }
}

fn close_mm(a: f64, b: f64) -> bool {
    (a - b).abs() <= 2.0
}

fn paper_mm(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn kicad_title_block(sheet: Option<&SchematicSheet>) -> Option<String> {
    let sheet = sheet?;
    let mut lines = Vec::new();
    for (key, sexp_key) in [
        ("title", "title"),
        ("date", "date"),
        ("rev", "rev"),
        ("company", "company"),
    ] {
        if let Some(value) = title_field(sheet, key) {
            lines.push(format!("\t\t({sexp_key} {})", quote_string(value)));
        }
    }
    for n in 1..=9 {
        let key = format!("comment{n}");
        if let Some(value) = title_field(sheet, &key) {
            lines.push(format!("\t\t(comment {n} {})", quote_string(value)));
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!("\t(title_block\n{}\n\t)\n", lines.join("\n")))
}

fn title_field<'a>(sheet: &'a SchematicSheet, key: &str) -> Option<&'a str> {
    sheet
        .title_block
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
}

/// Self-contained `.kicad_sch` text for the whole document.
pub fn document_to_kicad_sch(doc: &SchematicDocument) -> String {
    let mut out = String::new();
    let root_uuid = Uuid::new_v5(&Uuid::NAMESPACE_OID, b"tokito-kicad-sch-root");

    out.push_str("(kicad_sch\n\t(version 20231120)\n\t(generator \"tokito\")\n\t(generator_version \"1.0\")\n");
    let _ = writeln!(out, "\t(uuid {})", quote_string(&root_uuid.to_string()));
    let _ = writeln!(
        out,
        "\t(paper {})",
        kicad_paper(doc.sheets.first().map(|s| &s.page_size))
    );
    if let Some(title_block) = kicad_title_block(doc.sheets.first()) {
        out.push_str(&title_block);
    }

    // Embedded symbol definitions from the document cache.
    out.push_str("\t(lib_symbols\n");
    for (id, text) in &doc.lib_symbols {
        if let Ok(parsed) = SymbolLibFile::parse(text) {
            if let Some(sym) = parsed.symbols().first() {
                out.push_str(&symbol_to_sexpr_block(id, sym));
            }
        }
    }
    out.push_str("\t)\n");

    for j in &doc.junctions {
        let _ = writeln!(
            out,
            "\t(junction (at {} {}) (diameter 0) (color 0 0 0 0)\n\t\t(uuid {}))",
            mm(j.position.x),
            mm(j.position.y),
            quote_string(&j.id.to_string()),
        );
    }
    for n in &doc.no_connects {
        let _ = writeln!(
            out,
            "\t(no_connect (at {} {})\n\t\t(uuid {}))",
            mm(n.position.x),
            mm(n.position.y),
            quote_string(&n.id.to_string()),
        );
    }
    for w in &doc.wire_segments {
        let _ = writeln!(
            out,
            "\t(wire (pts (xy {} {}) (xy {} {}))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid {}))",
            mm(w.start.x),
            mm(w.start.y),
            mm(w.end.x),
            mm(w.end.y),
            quote_string(&w.id.to_string()),
        );
    }
    // P5 buses: each bus edge is a KiCad (bus ...), each ripper a (bus_entry ...)
    // whose `size` is the bus->wire delta, plus a local (label ...) naming the
    // tapped member at the wire-side connection point.
    for bus in &doc.bus_paths {
        for edge in &bus.edges {
            let _ = writeln!(
                out,
                "\t(bus (pts (xy {} {}) (xy {} {}))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid {}))",
                mm(edge.start.x),
                mm(edge.start.y),
                mm(edge.end.x),
                mm(edge.end.y),
                quote_string(&edge.id.to_string()),
            );
        }
    }
    for entry in &doc.bus_entries {
        let _ = writeln!(
            out,
            "\t(bus_entry (at {} {}) (size {} {})\n\t\t(stroke (width 0) (type default))\n\t\t(uuid {}))",
            mm(entry.bus_point.x),
            mm(entry.bus_point.y),
            mm(entry.wire_point.x - entry.bus_point.x),
            mm(entry.wire_point.y - entry.bus_point.y),
            quote_string(&entry.id.to_string()),
        );
        let member_uuid = Uuid::new_v5(&Uuid::NAMESPACE_OID, entry.id.as_bytes());
        let _ = writeln!(
            out,
            "\t(label {} (at {} {} 0)\n\t\t(effects (font (size 1.27 1.27)) (justify left bottom))\n\t\t(uuid {}))",
            quote_string(&entry.member),
            mm(entry.wire_point.x),
            mm(entry.wire_point.y),
            quote_string(&member_uuid.to_string()),
        );
    }
    for t in &doc.text_items {
        let _ = writeln!(
            out,
            "\t(text {} (at {} {} 0)\n\t\t(effects (font (size 1.27 1.27)))\n\t\t(uuid {}))",
            quote_string(&t.text),
            mm(t.position.x),
            mm(t.position.y),
            quote_string(&t.id.to_string()),
        );
    }
    for l in &doc.net_labels {
        let head = match l.kind {
            NetLabelKind::Global => "global_label",
            NetLabelKind::Hierarchical => "hierarchical_label",
            NetLabelKind::Local | NetLabelKind::NetClassDirective => "label",
        };
        let shape = match l.kind {
            NetLabelKind::Global | NetLabelKind::Hierarchical => " (shape input)",
            _ => "",
        };
        let _ = writeln!(
            out,
            "\t({head} {}{shape} (at {} {} 0)\n\t\t(effects (font (size 1.27 1.27)) (justify left bottom))\n\t\t(uuid {}))",
            quote_string(&l.name),
            mm(l.position.x),
            mm(l.position.y),
            quote_string(&l.id.to_string()),
        );
    }
    // Power symbols become global labels — electrically equivalent without
    // requiring KiCad power-symbol library entries.
    for p in &doc.power_symbols {
        let _ = writeln!(
            out,
            "\t(global_label {} (shape input) (at {} {} 0)\n\t\t(effects (font (size 1.27 1.27)) (justify left bottom))\n\t\t(uuid {}))",
            quote_string(&p.name),
            mm(p.position.x),
            mm(p.position.y),
            quote_string(&p.id.to_string()),
        );
    }

    for s in &doc.symbols {
        let lib_id = s
            .symbol_id
            .clone()
            .unwrap_or_else(|| "tokito:generic".into());
        let mirror = match s.mirror {
            tokito::models::MirrorMode::None => String::new(),
            tokito::models::MirrorMode::X => "\n\t\t(mirror x)".to_string(),
            tokito::models::MirrorMode::Y => "\n\t\t(mirror y)".to_string(),
        };
        let _ = writeln!(
            out,
            "\t(symbol\n\t\t(lib_id {})\n\t\t(at {} {} {}){mirror}\n\t\t(unit 1)\n\t\t(exclude_from_sim no)\n\t\t(in_bom yes)\n\t\t(on_board yes)\n\t\t(uuid {})",
            quote_string(&lib_id),
            mm(s.position.x),
            mm(s.position.y),
            kicad_angle(s.rotation),
            quote_string(&s.id.to_string()),
        );
        let _ = writeln!(
            out,
            "\t\t(property \"Reference\" {} (at {} {} 0)\n\t\t\t(effects (font (size 1.27 1.27))))",
            quote_string(&s.ref_des),
            mm(s.position.x),
            mm(s.position.y - 80.0),
        );
        let _ = writeln!(
            out,
            "\t\t(property \"Value\" {} (at {} {} 0)\n\t\t\t(effects (font (size 1.27 1.27))))",
            quote_string(s.value.as_deref().unwrap_or("")),
            mm(s.position.x),
            mm(s.position.y + 80.0),
        );
        if let Some(fp) = s.footprint_ref.as_deref().filter(|f| !f.is_empty()) {
            let _ = writeln!(
                out,
                "\t\t(property \"Footprint\" {} (at 0 0 0)\n\t\t\t(hide yes)\n\t\t\t(effects (font (size 1.27 1.27))))",
                quote_string(fp),
            );
        }
        for pin in &s.pins {
            let num = pin.number.as_deref().unwrap_or(&pin.name);
            let pin_uuid = Uuid::new_v5(&s.id, format!("pin:{num}").as_bytes());
            let _ = writeln!(
                out,
                "\t\t(pin {} (uuid {}))",
                quote_string(num),
                quote_string(&pin_uuid.to_string()),
            );
        }
        let _ = writeln!(
            out,
            "\t\t(instances (project \"tokito\" (path {} (reference {}) (unit 1))))\n\t)",
            quote_string(&format!("/{root_uuid}")),
            quote_string(&s.ref_des),
        );
    }

    // P4 (M1): child-side hierarchical ports export as KiCad hierarchical labels
    // (that IS KiCad's representation of a child-sheet boundary crossing).
    for port in &doc.hierarchical_ports {
        let _ = writeln!(
            out,
            "\t(hierarchical_label {} (shape {}) (at {} {} {})\n\t\t(effects (font (size 1.27 1.27)) (justify left))\n\t\t(uuid {}))",
            quote_string(&port.name),
            kicad_port_shape(port.direction),
            mm(port.position.x),
            mm(port.position.y),
            kicad_hier_label_angle(port.orientation),
            quote_string(&port.id.to_string()),
        );
    }

    // P4 (M1): parent-side sheet symbols export as KiCad `sheet` blocks with a
    // `pin` per sheet pin (name + typed direction), positioned at the pin's
    // absolute connection point.
    for ss in &doc.sheet_symbols {
        let min_x = ss.position.x + ss.body.min.x;
        let min_y = ss.position.y + ss.body.min.y;
        let width = ss.body.max.x - ss.body.min.x;
        let height = ss.body.max.y - ss.body.min.y;
        let child_name = doc
            .sheets
            .iter()
            .find(|s| s.id == ss.child_sheet_id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| ss.child_sheet_id.clone());
        let _ = writeln!(
            out,
            "\t(sheet (at {} {}) (size {} {})\n\t\t(stroke (width 0) (type solid))\n\t\t(fill (color 0 0 0 0.0))\n\t\t(uuid {})",
            mm(min_x),
            mm(min_y),
            mm(width),
            mm(height),
            quote_string(&ss.id.to_string()),
        );
        let _ = writeln!(
            out,
            "\t\t(property \"Sheetname\" {} (at {} {} 0)\n\t\t\t(effects (font (size 1.27 1.27)) (justify left bottom)))",
            quote_string(&child_name),
            mm(min_x),
            mm(min_y - 20.0),
        );
        let _ = writeln!(
            out,
            "\t\t(property \"Sheetfile\" {} (at {} {} 0)\n\t\t\t(effects (font (size 1.27 1.27)) (justify left top)))",
            quote_string(&format!("{}.kicad_sch", ss.child_sheet_id)),
            mm(min_x),
            mm(min_y + height + 20.0),
        );
        for pin in &ss.pins {
            let _ = writeln!(
                out,
                "\t\t(pin {} {} (at {} {} {})\n\t\t\t(effects (font (size 1.27 1.27)) (justify left))\n\t\t\t(uuid {}))",
                quote_string(&pin.name),
                kicad_port_shape(pin.direction),
                mm(ss.position.x + pin.offset.x),
                mm(ss.position.y + pin.offset.y),
                kicad_sheet_pin_angle(pin.side),
                quote_string(&pin.id.to_string()),
            );
        }
        out.push_str("\t)\n");
    }

    let _ = writeln!(out, "\t(sheet_instances (path \"/\" (page \"1\")))\n)");
    out
}

/// KiCad S-expression netlist (`.net`, "export" format) — consumable by
/// KiCad's pcbnew import and most external tools.
pub fn schematic_to_kicad_netlist(s: &ReplaceSchematic, doc: &SchematicDocument) -> String {
    let mut out = String::new();
    out.push_str("(export (version \"E\")\n");
    out.push_str("\t(design\n\t\t(source \"tokito\")\n\t\t(tool \"tokito\"))\n");

    let doc_sym = |ref_des: &str| doc.symbols.iter().find(|d| d.ref_des == ref_des);

    out.push_str("\t(components\n");
    for inst in &s.instances {
        let d = doc_sym(&inst.ref_des);
        let value = d.and_then(|d| d.value.clone()).unwrap_or_default();
        let footprint = d.and_then(|d| d.footprint_ref.clone()).unwrap_or_default();
        let lib_id = d
            .and_then(|d| d.symbol_id.clone())
            .unwrap_or_else(|| "tokito:generic".into());
        let (lib, part) = lib_id
            .rsplit_once(':')
            .unwrap_or(("tokito", lib_id.as_str()));
        let tstamp = d
            .map(|d| d.id.to_string())
            .or_else(|| inst.id.map(|i| i.to_string()))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "\t\t(comp (ref {})\n\t\t\t(value {})\n\t\t\t(footprint {})\n\t\t\t(libsource (lib {}) (part {}) (description \"\"))\n\t\t\t(tstamps {}))",
            quote_string(&inst.ref_des),
            quote_string(&value),
            quote_string(&footprint),
            quote_string(lib),
            quote_string(part),
            quote_string(&tstamp),
        );
    }
    out.push_str("\t)\n");

    out.push_str("\t(nets\n");
    let mut nets: Vec<&str> = s.nets.iter().map(|n| n.name.as_str()).collect();
    nets.sort_unstable();
    for (code, net) in nets.iter().enumerate() {
        let _ = writeln!(
            out,
            "\t\t(net (code {}) (name {})",
            quote_string(&(code + 1).to_string()),
            quote_string(net),
        );
        for pin in s.pins.iter().filter(|p| p.net_name == *net) {
            let _ = writeln!(
                out,
                "\t\t\t(node (ref {}) (pin {}))",
                quote_string(&pin.instance_ref),
                quote_string(&pin.pin_name),
            );
        }
        out.push_str("\t\t)\n");
    }
    out.push_str("\t)\n)\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokito::models::{
        DocumentPoint, DocumentSymbol, DocumentWireSegment, MirrorMode, SchematicInstanceInput,
        SchematicNetInput, SchematicPinInput,
    };

    fn sample_doc() -> SchematicDocument {
        let mut doc = SchematicDocument::empty();
        doc.symbols.push(DocumentSymbol {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            part_id: None,
            symbol_id: Some("Device:R".into()),
            ref_des: "R1".into(),
            value: Some("10k".into()),
            position: DocumentPoint { x: 400.0, y: 400.0 },
            rotation: 90.0,
            mirror: MirrorMode::X,
            fields: Default::default(),
            footprint_ref: Some("R_0603".into()),
            pins: vec![],
        });
        doc.wire_segments.push(DocumentWireSegment {
            start_hier: None,
            end_hier: None,
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            start: DocumentPoint { x: 400.0, y: 280.0 },
            end: DocumentPoint { x: 400.0, y: 160.0 },
            net_name: Some("SIG".into()),
            net_id: None,
            start_pin: None,
            end_pin: None,
        });
        doc.lib_symbols.insert(
            "Device:R".into(),
            std::fs::read_to_string(
                std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/symbols/Device_R.tokito_sym"),
            )
            .unwrap_or_default(),
        );
        doc
    }

    #[test]
    fn kicad_sch_export_is_balanced_and_scaled() {
        let doc = sample_doc();
        let text = document_to_kicad_sch(&doc);
        assert!(text.starts_with("(kicad_sch"));
        assert!(text.contains("(paper \"A4\")"));
        let opens = text.matches('(').count();
        let closes = text.matches(')').count();
        assert_eq!(opens, closes, "unbalanced s-expression");
        // 400 world units = 12.7 mm.
        assert!(text.contains("(at 12.7 12.7"), "{text}");
        assert!(text.contains("(mirror x)"));
        assert!(text.contains("(lib_id \"Device:R\")"));
        // Cache embedded under the full id.
        assert!(text.contains("(symbol \"Device:R\""));
    }

    #[test]
    fn kicad_sch_export_uses_document_paper() {
        let mut doc = sample_doc();
        doc.sheets[0].page_size = tokito::models::PageSize::a3_landscape();
        let text = document_to_kicad_sch(&doc);
        assert!(text.contains("(paper \"A3\")"));

        let mut portrait = tokito::models::PageSize::a4_landscape();
        std::mem::swap(&mut portrait.width, &mut portrait.height);
        doc.sheets[0].page_size = portrait;
        let text = document_to_kicad_sch(&doc);
        assert!(text.contains("(paper \"A4\" portrait)"));

        doc.sheets[0].page_size = tokito::models::PageSize::from_mm(333.0, 222.0);
        let text = document_to_kicad_sch(&doc);
        assert!(text.contains("(paper \"User\" 333 222)"));
    }

    #[test]
    fn kicad_sch_export_writes_title_block() {
        let mut doc = sample_doc();
        doc.sheets[0]
            .title_block
            .insert("title".into(), "Root schematic".into());
        doc.sheets[0]
            .title_block
            .insert("company".into(), "Tokito Labs".into());
        doc.sheets[0].title_block.insert("rev".into(), "A".into());
        doc.sheets[0]
            .title_block
            .insert("date".into(), "2026-06-25".into());
        doc.sheets[0]
            .title_block
            .insert("comment1".into(), "Bring-up".into());

        let text = document_to_kicad_sch(&doc);

        assert!(text.contains("(title_block"));
        assert!(text.contains("(title \"Root schematic\")"));
        assert!(text.contains("(company \"Tokito Labs\")"));
        assert!(text.contains("(rev \"A\")"));
        assert!(text.contains("(date \"2026-06-25\")"));
        assert!(text.contains("(comment 1 \"Bring-up\")"));
    }

    #[test]
    fn kicad_netlist_lists_components_and_nodes() {
        let doc = sample_doc();
        let s = ReplaceSchematic {
            instances: vec![SchematicInstanceInput {
                id: None,
                part_id: None,
                ref_des: "R1".into(),
                position: None,
                rotation: 0.0,
                meta: None,
            }],
            nets: vec![SchematicNetInput {
                id: None,
                name: "SIG".into(),
            }],
            pins: vec![SchematicPinInput {
                instance_ref: "R1".into(),
                pin_name: "1".into(),
                net_name: "SIG".into(),
            }],
        };
        let text = schematic_to_kicad_netlist(&s, &doc);
        assert!(text.contains("(comp (ref \"R1\")"));
        assert!(text.contains("(value \"10k\")"));
        assert!(text.contains("(node (ref \"R1\") (pin \"1\"))"));
        let opens = text.matches('(').count();
        let closes = text.matches(')').count();
        assert_eq!(opens, closes);
    }

    #[test]
    fn multisheet_schematic_and_netlist_exports_are_deterministic() {
        let mut doc = sample_doc();
        doc.sheets.push(SchematicSheet {
            id: "power".into(),
            name: "Power".into(),
            path: "/power".into(),
            page_size: PageSize::a3_landscape(),
            grid: 40.0,
            title_block: Default::default(),
        });
        let mut second = doc.symbols[0].clone();
        second.id = Uuid::from_u128(0xfeed);
        second.sheet_id = "power".into();
        second.ref_des = "R2".into();
        second.position.x += 800.0;
        doc.symbols.push(second);
        let mut second_wire = doc.wire_segments[0].clone();
        second_wire.id = Uuid::from_u128(0xbeef);
        second_wire.sheet_id = "power".into();
        second_wire.start.x += 800.0;
        second_wire.end.x += 800.0;
        second_wire.start_pin = None;
        second_wire.end_pin = None;
        doc.wire_segments.push(second_wire);

        let first_schematic = document_to_kicad_sch(&doc);
        let second_schematic = document_to_kicad_sch(&doc);
        assert_eq!(first_schematic, second_schematic);
        assert!(first_schematic.contains("(property \"Reference\" \"R1\""));
        assert!(first_schematic.contains("(property \"Reference\" \"R2\""));

        let (normalized, diagnostics) = doc.to_replace_schematic();
        assert!(diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != "ERROR"));
        let first_netlist = schematic_to_kicad_netlist(&normalized, &doc);
        let second_netlist = schematic_to_kicad_netlist(&normalized, &doc);
        assert_eq!(first_netlist, second_netlist);
        assert!(first_netlist.contains("(comp (ref \"R1\")"));
        assert!(first_netlist.contains("(comp (ref \"R2\")"));
    }

    #[test]
    fn kicad_sch_export_emits_sheet_symbols_and_hierarchical_ports() {
        use tokito::models::{
            DocumentHierarchicalPort, DocumentRect, DocumentSheetPin, DocumentSheetSymbol,
            PinOrientation, PortDirection, SheetPinSide,
        };
        let mut doc = sample_doc();
        doc.sheets.push(SchematicSheet {
            id: "sub".into(),
            name: "Sub".into(),
            path: "/sub".into(),
            page_size: PageSize::a4_landscape(),
            grid: 40.0,
            title_block: Default::default(),
        });
        // Parent-side sheet symbol referencing "sub" with a "DATA" input pin.
        doc.sheet_symbols.push(DocumentSheetSymbol {
            id: Uuid::from_u128(0x5501),
            sheet_id: "root".into(),
            child_sheet_id: "sub".into(),
            position: DocumentPoint { x: 400.0, y: 400.0 },
            body: DocumentRect {
                min: DocumentPoint { x: 0.0, y: 0.0 },
                max: DocumentPoint { x: 240.0, y: 160.0 },
            },
            pins: vec![DocumentSheetPin {
                id: Uuid::from_u128(0x5502),
                name: "DATA".into(),
                direction: PortDirection::Input,
                side: SheetPinSide::Left,
                offset: DocumentPoint { x: 0.0, y: 80.0 },
            }],
        });
        // Child-side hierarchical port.
        doc.hierarchical_ports.push(DocumentHierarchicalPort {
            id: Uuid::from_u128(0x5503),
            sheet_id: "sub".into(),
            name: "DATA".into(),
            direction: PortDirection::Input,
            position: DocumentPoint { x: 200.0, y: 200.0 },
            orientation: PinOrientation::Right,
        });

        let text = document_to_kicad_sch(&doc);
        // Balanced.
        assert_eq!(text.matches('(').count(), text.matches(')').count());
        // Child port -> hierarchical_label.
        assert!(
            text.contains("(hierarchical_label \"DATA\" (shape input)"),
            "{text}"
        );
        // Parent sheet symbol -> sheet block with name/size + typed pin.
        assert!(text.contains("(sheet (at "), "{text}");
        assert!(text.contains("(property \"Sheetname\" \"Sub\""), "{text}");
        assert!(text.contains("(size 7.62 5.08)"), "{text}"); // 240x160 world = 7.62x5.08mm
        assert!(text.contains("(pin \"DATA\" input (at"), "{text}");
    }

    #[test]
    fn kicad_sch_export_emits_buses_entries_and_member_labels() {
        use tokito::models::{DocumentBusEdge, DocumentBusEntry, DocumentBusPath};
        let mut doc = sample_doc();
        doc.bus_paths.push(DocumentBusPath {
            id: Uuid::from_u128(0xB001),
            sheet_id: "root".into(),
            name: "DATA[0..3]".into(),
            edges: vec![DocumentBusEdge {
                id: Uuid::from_u128(0xB002),
                start: DocumentPoint { x: 200.0, y: 200.0 },
                end: DocumentPoint { x: 600.0, y: 200.0 },
            }],
        });
        doc.bus_entries.push(DocumentBusEntry {
            id: Uuid::from_u128(0xB003),
            sheet_id: "root".into(),
            bus: Uuid::from_u128(0xB001),
            member: "DATA3".into(),
            bus_point: DocumentPoint { x: 280.0, y: 200.0 },
            wire_point: DocumentPoint { x: 280.0, y: 240.0 },
        });

        let text = document_to_kicad_sch(&doc);
        assert_eq!(
            text.matches('(').count(),
            text.matches(')').count(),
            "unbalanced s-expression: {text}"
        );
        // Bus edge -> (bus (pts ...)); 200/600 world = 6.35/19.05 mm.
        assert!(
            text.contains("(bus (pts (xy 6.35 6.35) (xy 19.05 6.35))"),
            "{text}"
        );
        // Ripper -> (bus_entry ...) with the bus->wire delta as size (0 x 40 world = 0 x 1.27 mm).
        assert!(
            text.contains("(bus_entry (at 8.89 6.35) (size 0 1.27)"),
            "{text}"
        );
        // Member label at the wire point.
        assert!(text.contains("(label \"DATA3\" (at 8.89 7.62 0)"), "{text}");
    }
}
