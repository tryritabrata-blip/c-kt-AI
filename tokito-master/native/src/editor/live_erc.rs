//! Live ERC markers on the canvas (light checks from editor connectivity).

use std::collections::{HashMap, HashSet};

use egui::Pos2;
use tokito::models::{
    ElectricalPinType, ReplaceSchematic, SchematicInstanceInput, SchematicNetInput,
    SchematicPinInput,
};
use tokito::services::schematic_validate::erc_light_with_context;

use crate::canvas::{symbol_pin_world, Sym, PIN_ATTACH_RADIUS};

use super::state::{ErcMarkerOnCanvas, SchematicEditor};

/// Rebuild advisory ERC markers from the current sheet geometry and
/// connectivity graph. Carries per-pin electrical types from the editor
/// so SINGLE_PIN_NET only fires for *real* floating stubs — pins typed
/// `no_connect` / `unspecified` / `passive` on auto-named placeholder
/// nets are deliberately unconnected and silently skipped.
pub fn refresh_live_erc_markers(editor: &mut SchematicEditor) {
    let replace = editor_to_replace(editor);
    let pin_types = collect_pin_types(editor);
    let named_endpoint_nets = collect_named_endpoint_nets(editor);
    let violations = erc_light_with_context(&replace, &pin_types, &named_endpoint_nets);
    // Also skip `ERC_MISSING_PART_ID` markers on the canvas — those are
    // the normal state right after a chat-driven design lands (planner
    // emits topology, MPN fill-in is a separate flow). The dedicated
    // ERC panel still tallies them; we just don't pollute the canvas
    // with dots for every freshly-placed instance.
    editor.erc_markers = violations
        .iter()
        .filter(|v| v.code != "ERC_MISSING_PART_ID")
        .map(|v| violation_to_canvas_marker(v, editor))
        .collect();
    editor
        .erc_markers
        .extend(hierarchy_erc_entries(editor).into_iter().filter_map(|e| {
            e.position.map(|position| super::state::ErcMarkerOnCanvas {
                code: e.code.to_string(),
                message: e.message,
                severity: "warning".to_string(),
                position,
                instance_ref: None,
                net_name: e.name,
            })
        }));
}

/// One hierarchy ERC diagnostic mapped to its editor-facing shape: the ONE
/// source of truth for both the messages-panel entries and the canvas markers.
pub struct HierarchyErc {
    pub code: &'static str,
    pub message: String,
    /// Net (pin/port) name — `None` for `MultipleSheetInstances`.
    pub name: Option<String>,
    /// Offender's connection point, `Some` only when it is on the active sheet.
    pub position: Option<egui::Pos2>,
    /// Offender's sheet id (for navigate-to-offender across sheets).
    pub sheet: Option<String>,
}

/// P4: map the core connectivity snapshot's hierarchy diagnostics
/// (UnboundSheetPin / UnboundHierarchicalPort / MultipleSheetInstances) into
/// editor-facing ERC entries. Marker + panel + navigate all derive from this so
/// there is a single source of truth (no double markers).
pub fn hierarchy_erc_entries(editor: &SchematicEditor) -> Vec<HierarchyErc> {
    use tokito_schematic_core::ConnectivityDiagnostic as D;
    let document = editor.core.document();
    let mut entries = Vec::new();
    for diag in &editor.core.connectivity().diagnostics {
        let entry = match diag {
            D::UnboundSheetPin {
                sheet_symbol,
                pin,
                name,
                ..
            } => {
                let position = editor.sheet_symbols.iter().find_map(|ss| {
                    (ss.id == sheet_symbol.0)
                        .then(|| {
                            ss.pins
                                .iter()
                                .find(|p| p.id == pin.0)
                                .map(|p| ss.pin_pos(p))
                        })
                        .flatten()
                });
                HierarchyErc {
                    code: "ERC_UNBOUND_SHEET_PIN",
                    message: format!(
                        "Sheet pin '{name}' has no matching hierarchical port in its child sheet"
                    ),
                    name: Some(name.clone()),
                    position,
                    sheet: document
                        .sheet_id_of_sheet_symbol(*sheet_symbol)
                        .map(|s| s.0.clone()),
                }
            }
            D::UnboundHierarchicalPort {
                port, child, name, ..
            } => {
                let position = editor
                    .hier_ports
                    .iter()
                    .find(|p| p.id == port.0)
                    .map(|p| p.pos);
                HierarchyErc {
                    code: "ERC_UNBOUND_HIER_PORT",
                    message: format!(
                        "Hierarchical port '{name}' has no matching pin on the parent sheet symbol"
                    ),
                    name: Some(name.clone()),
                    position,
                    sheet: Some(child.0.clone()),
                }
            }
            D::MultipleSheetInstances { child, instances } => {
                let position = editor
                    .sheet_symbols
                    .iter()
                    .find_map(|ss| instances.iter().any(|id| id.0 == ss.id).then_some(ss.pos));
                HierarchyErc {
                    code: "ERC_MULTIPLE_SHEET_INSTANCES",
                    message: format!(
                        "Child sheet '{}' is instantiated by {} sheet symbols; hierarchy binding skipped",
                        child.0,
                        instances.len()
                    ),
                    name: None,
                    position,
                    sheet: instances
                        .first()
                        .and_then(|id| document.sheet_id_of_sheet_symbol(*id))
                        .map(|s| s.0.clone()),
                }
            }
            D::BusEntryMemberNotInBus {
                sheet,
                entry,
                member,
                ..
            } => {
                let position = editor
                    .bus_entries
                    .iter()
                    .find(|be| be.id == entry.0)
                    .map(|be| be.wire_point);
                HierarchyErc {
                    code: "ERC_BUS_ENTRY_MEMBER_NOT_IN_BUS",
                    message: format!(
                        "Bus ripper taps member '{member}', which is not declared in its bus"
                    ),
                    name: Some(member.clone()),
                    position,
                    sheet: Some(sheet.0.clone()),
                }
            }
            D::BusThroughHierarchyUnsupported { sheet, name } => {
                // Offender: a sheet-symbol pin or hierarchical port named like a bus.
                let position = editor
                    .hier_ports
                    .iter()
                    .find(|p| p.name == *name)
                    .map(|p| p.pos)
                    .or_else(|| {
                        editor.sheet_symbols.iter().find_map(|ss| {
                            ss.pins
                                .iter()
                                .find(|p| p.name == *name)
                                .map(|p| ss.pin_pos(p))
                        })
                    });
                HierarchyErc {
                    code: "ERC_BUS_THROUGH_HIERARCHY_UNSUPPORTED",
                    message: format!(
                        "Bus name '{name}' on a hierarchy boundary is unsupported; \
                         bus members stay sheet-local"
                    ),
                    name: Some(name.clone()),
                    position,
                    sheet: Some(sheet.0.clone()),
                }
            }
            _ => continue,
        };
        entries.push(entry);
    }
    entries
}

/// Flatten editor.symbols' per-pin electrical map into the
/// `(ref_des, pin_name) → ElectricalPinType` shape ERC consumes.
/// Missing pins fall through to `Unspecified` at the ERC layer.
fn collect_pin_types(editor: &SchematicEditor) -> HashMap<(String, String), ElectricalPinType> {
    let mut map = HashMap::new();
    for sym in &editor.symbols {
        for (pin_key, et) in &sym.pin_electrical {
            map.insert((sym.ref_des.clone(), pin_key.clone()), *et);
        }
    }
    map
}

fn collect_named_endpoint_nets(editor: &SchematicEditor) -> HashSet<String> {
    let mut nets = HashSet::new();
    for label in &editor.net_labels {
        let name = label.name.trim();
        if !name.is_empty() {
            nets.insert(name.to_ascii_uppercase());
        }
    }
    for power in &editor.power_symbols {
        let name = power.name.trim();
        if !name.is_empty() {
            nets.insert(name.to_ascii_uppercase());
        }
    }
    nets
}

fn editor_to_replace(editor: &SchematicEditor) -> ReplaceSchematic {
    let mut net_id_to_name = editor.connectivity_net_names.clone();
    for seg in &editor.wire_segments {
        net_id_to_name
            .entry(seg.net_id)
            .or_insert_with(|| seg.net.clone());
    }
    let mut nets: Vec<SchematicNetInput> = net_id_to_name
        .values()
        .map(|name| SchematicNetInput {
            id: None,
            name: name.clone(),
        })
        .collect();
    for label in &editor.net_labels {
        let name = label.name.trim();
        if !name.is_empty() && !nets.iter().any(|n| n.name == name) {
            nets.push(SchematicNetInput {
                id: None,
                name: name.to_string(),
            });
        }
    }
    for power in &editor.power_symbols {
        let name = power.name.trim();
        if !name.is_empty() && !nets.iter().any(|n| n.name == name) {
            nets.push(SchematicNetInput {
                id: None,
                name: name.to_string(),
            });
        }
    }
    nets.sort_by(|a, b| a.name.cmp(&b.name));

    let instances: Vec<SchematicInstanceInput> = editor
        .symbols
        .iter()
        .map(|s| SchematicInstanceInput {
            id: None,
            part_id: s.part_id,
            ref_des: s.ref_des.clone(),
            position: Some(tokito::models::Position {
                x: s.pos.x as f64,
                y: s.pos.y as f64,
            }),
            rotation: s.rotation_deg as f64,
            meta: s
                .symbol_id
                .as_ref()
                .map(|id| serde_json::json!({ "symbol_id": id, "value": s.value })),
        })
        .collect();

    let mut pins = Vec::new();
    for ((ref_des, pin_name), net_id) in &editor.connectivity_pin_net {
        let net_name = net_id_to_name
            .get(net_id)
            .cloned()
            .unwrap_or_else(|| "NET".to_string());
        pins.push(SchematicPinInput {
            instance_ref: ref_des.clone(),
            pin_name: pin_name.clone(),
            net_name,
        });
    }

    ReplaceSchematic {
        instances,
        nets,
        pins,
    }
}

/// Map one ERC violation to a canvas marker at a sensible position.
pub fn violation_to_canvas_marker(
    v: &tokito::models::ErcViolation,
    editor: &SchematicEditor,
) -> ErcMarkerOnCanvas {
    let position = marker_position(v, editor);
    ErcMarkerOnCanvas {
        code: v.code.clone(),
        message: v.message.clone(),
        severity: format!("{:?}", v.severity).to_ascii_lowercase(),
        position,
        instance_ref: v.instance_ref.clone(),
        net_name: v.net_name.clone(),
    }
}

fn marker_position(v: &tokito::models::ErcViolation, editor: &SchematicEditor) -> Pos2 {
    if let Some(refdes) = &v.instance_ref {
        if let Some(sym) = editor.symbols.iter().find(|s| s.ref_des == *refdes) {
            if let Some(pin) = &v.pin_name {
                return symbol_pin_world(sym, pin);
            }
            return sym.pos;
        }
    }
    if let Some(net) = &v.net_name {
        if let Some(seg) = editor
            .wire_segments
            .iter()
            .find(|s| s.net.eq_ignore_ascii_case(net))
        {
            return Pos2::new(
                (seg.start.x + seg.end.x) * 0.5,
                (seg.start.y + seg.end.y) * 0.5,
            );
        }
        if let Some(label) = editor.net_labels.iter().find(|l| l.name == *net) {
            return label.pos;
        }
    }
    editor
        .screen_rect
        .map(|r| Pos2::new(r.min.x + 80.0, r.min.y + 80.0))
        .unwrap_or(Pos2::new(120.0, 80.0))
}

/// Snap a dragged wire endpoint to the nearest pin, if within attach radius.
pub fn snap_segment_endpoint_to_pin(
    world: Pos2,
    symbols: &[Sym],
) -> Option<(Pos2, crate::canvas::PinEndpoint)> {
    let mut best: Option<(Pos2, crate::canvas::PinEndpoint, f32)> = None;
    for sym in symbols {
        for (pin_name, _, _) in &sym.pin_layout {
            let pw = symbol_pin_world(sym, pin_name);
            let d = pw.distance(world);
            if d <= PIN_ATTACH_RADIUS && best.as_ref().map(|(_, _, bd)| d < *bd).unwrap_or(true) {
                best = Some((pw, crate::canvas::PinEndpoint::of(sym, pin_name.clone()), d));
            }
        }
        if sym.pin_layout.is_empty() {
            for pin_name in &sym.pins {
                let pw = symbol_pin_world(sym, pin_name);
                let d = pw.distance(world);
                if d <= PIN_ATTACH_RADIUS && best.as_ref().map(|(_, _, bd)| d < *bd).unwrap_or(true)
                {
                    best = Some((pw, crate::canvas::PinEndpoint::of(sym, pin_name.clone()), d));
                }
            }
        }
    }
    best.map(|(p, ep, _)| (p, ep))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::{PowerSymbol, Sym};
    use tokito::models::MirrorMode;

    #[test]
    fn empty_editor_has_no_erc_markers() {
        let mut ed = SchematicEditor::default();
        refresh_live_erc_markers(&mut ed);
        assert!(ed.erc_markers.is_empty());
    }

    #[test]
    fn off_member_ripper_surfaces_bus_erc_entry_at_the_ripper() {
        use crate::canvas::WireSegment;
        use crate::canvas::{BusEdgeProj, BusEntryProj, BusPathProj, HierAnchorRef};

        let mut editor = SchematicEditor::default();
        let bus_id = uuid::Uuid::new_v4();
        editor.bus_paths.push(BusPathProj {
            id: bus_id,
            name: "DATA[0..3]".to_string(),
            edges: vec![BusEdgeProj {
                id: uuid::Uuid::new_v4(),
                start: Pos2::new(200.0, 200.0),
                end: Pos2::new(600.0, 200.0),
            }],
        });
        let ripper_id = uuid::Uuid::new_v4();
        editor.bus_entries.push(BusEntryProj {
            id: ripper_id,
            bus: bus_id,
            member: "DATA9".to_string(), // out of range 0..3
            bus_point: Pos2::new(280.0, 200.0),
            wire_point: Pos2::new(280.0, 240.0),
        });
        let mut wire = WireSegment::new(Pos2::new(280.0, 240.0), Pos2::new(280.0, 320.0), "DATA9");
        wire.start_hier = Some(HierAnchorRef::BusEntry(ripper_id));
        editor.wire_segments.push(wire);
        assert!(editor.commit_projection());

        let entries = hierarchy_erc_entries(&editor);
        let entry = entries
            .iter()
            .find(|e| e.code == "ERC_BUS_ENTRY_MEMBER_NOT_IN_BUS")
            .expect("off-member ripper surfaces a bus ERC entry");
        assert_eq!(entry.name.as_deref(), Some("DATA9"));
        assert_eq!(
            entry.position,
            Some(Pos2::new(280.0, 240.0)),
            "the marker frames the ripper's wire point"
        );
    }

    #[test]
    fn direct_power_terminal_flattens_pin_as_power_net() {
        let sym = Sym {
            uid: uuid::Uuid::new_v4(),
            ref_des: "U1".into(),
            part_id: None,
            pos: Pos2::ZERO,
            rotation_deg: 0.0,
            mirror: MirrorMode::None,
            pins: vec!["VCC".into()],
            footprint_ref: None,
            symbol_id: None,
            pin_layout: vec![("VCC".into(), 0.0, 0.0)],
            pin_electrical: Default::default(),
            value: String::new(),
            fields: Default::default(),
        };
        let pin = symbol_pin_world(&sym, "VCC");
        let mut editor = SchematicEditor::default();
        editor.symbols = vec![sym];
        editor.power_symbols = vec![PowerSymbol {
            id: uuid::Uuid::new_v4(),
            name: "VCC".into(),
            pos: pin,
        }];

        editor.refresh_wire_connectivity();
        let replace = editor_to_replace(&editor);

        assert!(replace.nets.iter().any(|net| net.name == "VCC"));
        assert!(replace.pins.iter().any(|pin| {
            pin.instance_ref == "U1" && pin.pin_name == "VCC" && pin.net_name == "VCC"
        }));
    }
}
