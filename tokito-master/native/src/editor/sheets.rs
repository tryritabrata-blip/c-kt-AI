//! Multi-sheet document merge: flush active sheet into `SchematicDocument`, hydrate editor.

use egui::Pos2;
use uuid::Uuid;

use crate::canvas::{
    snap_world_pos, Junction, NetLabel, NoConnect, PowerSymbol, Sym, TextItem, WireSegment,
};
use crate::editor::{ErcMarkerOnCanvas, SchematicEditor, SheetInfo};
use tokito::models::{
    DocumentHierarchicalPort, DocumentJunction, DocumentNetLabel, DocumentNoConnect, DocumentPin,
    DocumentPinAnchor, DocumentPoint, DocumentPowerSymbol, DocumentSheetPin, DocumentSheetSymbol,
    DocumentSymbol, DocumentTextItem, DocumentWireSegment, ElectricalPinType, PinOrientation,
    SchematicDocument, SchematicSheet, DEFAULT_SHEET_ID,
};

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DeleteSheetError {
    #[error("sheet '{0}' does not exist")]
    Missing(String),
    #[error("a design must keep at least one sheet")]
    LastSheet,
}

/// Remove a sheet and every document object that would otherwise retain a
/// dangling reference to it. Returns the deterministic replacement active
/// sheet (the next sheet in document order, or the previous final sheet).
pub fn delete_sheet_from_document(
    doc: &mut SchematicDocument,
    sheet_id: &str,
) -> Result<String, DeleteSheetError> {
    let Some(index) = doc.sheets.iter().position(|sheet| sheet.id == sheet_id) else {
        return Err(DeleteSheetError::Missing(sheet_id.to_string()));
    };
    if doc.sheets.len() == 1 {
        return Err(DeleteSheetError::LastSheet);
    }

    let removed_sheet_symbols: std::collections::HashSet<Uuid> = doc
        .sheet_symbols
        .iter()
        .filter(|symbol| symbol.sheet_id == sheet_id || symbol.child_sheet_id == sheet_id)
        .map(|symbol| symbol.id)
        .collect();
    let uses_removed_sheet_symbol = |anchor: &Option<tokito::models::DocumentHierAnchor>| matches!(anchor, Some(tokito::models::DocumentHierAnchor::SheetPin { sheet_symbol, .. }) if removed_sheet_symbols.contains(sheet_symbol));

    doc.sheets.remove(index);
    doc.symbols.retain(|item| item.sheet_id != sheet_id);
    doc.wire_segments.retain(|item| {
        item.sheet_id != sheet_id
            && !uses_removed_sheet_symbol(&item.start_hier)
            && !uses_removed_sheet_symbol(&item.end_hier)
    });
    doc.junctions.retain(|item| item.sheet_id != sheet_id);
    doc.net_labels.retain(|item| item.sheet_id != sheet_id);
    doc.power_symbols.retain(|item| item.sheet_id != sheet_id);
    doc.no_connects.retain(|item| item.sheet_id != sheet_id);
    doc.text_items.retain(|item| item.sheet_id != sheet_id);
    doc.buses.retain(|item| item.sheet_id != sheet_id);
    doc.bus_paths.retain(|item| item.sheet_id != sheet_id);
    doc.bus_entries.retain(|item| item.sheet_id != sheet_id);
    doc.erc_markers.retain(|item| item.sheet_id != sheet_id);
    doc.sheet_symbols
        .retain(|item| !removed_sheet_symbols.contains(&item.id));
    doc.hierarchical_ports
        .retain(|item| item.sheet_id != sheet_id);

    Ok(doc.sheets[index.min(doc.sheets.len() - 1)].id.clone())
}

/// Stand-in library id for a symbol with no resolved catalog identity — a
/// placeholder, or a legacy symbol that never carried one. It is synthetic: no
/// catalog can ever serve it, so export must not look it up and must not
/// report it as a missing part (tokito#329).
pub const SYNTHETIC_GENERIC_SYMBOL_ID: &str = "tokito:generic";

/// Electrical coordinates are integers by invariant (grid 40, integer pin
/// offsets, exact 90° transforms). Round at the persistence boundary so f32
/// noise can never reach the document or the normalized graph.
fn doc_point(p: Pos2) -> DocumentPoint {
    DocumentPoint {
        x: (p.x as f64).round(),
        y: (p.y as f64).round(),
    }
}

fn pin_anchor_to_document(p: &crate::canvas::PinEndpoint) -> DocumentPinAnchor {
    DocumentPinAnchor {
        ref_des: p.ref_des.clone(),
        pin_name: p.pin_name.clone(),
        symbol_id: (!p.sym_uid.is_nil()).then_some(p.sym_uid),
    }
}

fn hier_anchor_to_document(a: &crate::canvas::HierAnchorRef) -> tokito::models::DocumentHierAnchor {
    match a {
        crate::canvas::HierAnchorRef::SheetPin { sheet_symbol, pin } => {
            tokito::models::DocumentHierAnchor::SheetPin {
                sheet_symbol: *sheet_symbol,
                pin: *pin,
            }
        }
        crate::canvas::HierAnchorRef::Port(port) => {
            tokito::models::DocumentHierAnchor::Port { port: *port }
        }
        crate::canvas::HierAnchorRef::BusEntry(entry) => {
            tokito::models::DocumentHierAnchor::BusEntry { entry: *entry }
        }
    }
}

/// Write the active sheet from `editor` into `doc`, replacing prior geometry for that sheet id.
pub fn flush_active_sheet(
    editor: &SchematicEditor,
    doc: &mut SchematicDocument,
    _part_cache: &std::collections::HashMap<Uuid, String>,
) {
    match editor.core.export_v2() {
        Ok(canonical) => *doc = canonical,
        Err(error) => tracing::error!(%error, "could not export canonical schematic core"),
    }
}

/// Migration-only staging adapter. Native gesture code writes its active-sheet
/// projection here, then `EditorCore::commit_v2` validates and publishes it.
pub(crate) fn flush_projection_to_v2(
    editor: &SchematicEditor,
    doc: &mut SchematicDocument,
    part_cache: &std::collections::HashMap<Uuid, String>,
) {
    let sheet_id = editor.active_sheet_id.clone();
    let existing_paths: std::collections::BTreeMap<String, String> = doc
        .sheets
        .iter()
        .map(|s| (s.id.clone(), s.path.clone()))
        .collect();

    doc.sheets = editor
        .sheets
        .iter()
        .map(|s| SchematicSheet {
            id: s.id.clone(),
            name: s.name.clone(),
            path: existing_paths.get(&s.id).cloned().unwrap_or_else(|| {
                if s.id == DEFAULT_SHEET_ID {
                    "/".to_string()
                } else {
                    s.id.clone()
                }
            }),
            page_size: s.page_size.clone(),
            grid: s.grid,
            title_block: s.title_block.clone(),
        })
        .collect();

    doc.symbols.retain(|s| s.sheet_id != sheet_id);
    doc.wire_segments.retain(|w| w.sheet_id != sheet_id);
    doc.net_labels.retain(|l| l.sheet_id != sheet_id);
    doc.junctions.retain(|j| j.sheet_id != sheet_id);
    doc.no_connects.retain(|n| n.sheet_id != sheet_id);
    doc.power_symbols.retain(|p| p.sheet_id != sheet_id);
    doc.text_items.retain(|t| t.sheet_id != sheet_id);
    // Legacy `doc.buses` are migration input only; the editor never projects
    // them (skipped stubs stay in core and pass through export_v2 untouched), so
    // flush must not retain/re-emit them here.
    doc.bus_paths.retain(|b| b.sheet_id != sheet_id);
    doc.bus_entries.retain(|e| e.sheet_id != sheet_id);
    doc.erc_markers.retain(|m| m.sheet_id != sheet_id);
    doc.sheet_symbols.retain(|s| s.sheet_id != sheet_id);
    doc.hierarchical_ports.retain(|p| p.sheet_id != sheet_id);

    doc.symbols.extend(
        editor
            .symbols
            .iter()
            .map(|s| symbol_to_document(s, &sheet_id, part_cache)),
    );
    doc.wire_segments
        .extend(editor.wire_segments.iter().map(|seg| DocumentWireSegment {
            id: seg.id,
            sheet_id: sheet_id.clone(),
            start: doc_point(seg.start),
            end: doc_point(seg.end),
            net_name: Some(seg.net.clone()),
            net_id: Some(seg.net_id),
            start_pin: seg.start_pin.as_ref().map(pin_anchor_to_document),
            end_pin: seg.end_pin.as_ref().map(pin_anchor_to_document),
            start_hier: seg.start_hier.as_ref().map(hier_anchor_to_document),
            end_hier: seg.end_hier.as_ref().map(hier_anchor_to_document),
        }));
    doc.net_labels
        .extend(editor.net_labels.iter().map(|l| DocumentNetLabel {
            id: l.id,
            sheet_id: sheet_id.clone(),
            name: l.name.clone(),
            kind: l.kind,
            position: doc_point(l.pos),
            orientation: PinOrientation::Right,
        }));
    doc.junctions
        .extend(editor.junctions.iter().map(|j| DocumentJunction {
            id: j.id,
            sheet_id: sheet_id.clone(),
            position: doc_point(j.pos),
        }));
    doc.no_connects
        .extend(editor.no_connects.iter().map(|n| DocumentNoConnect {
            id: n.id,
            sheet_id: sheet_id.clone(),
            position: doc_point(n.pos),
        }));
    doc.power_symbols
        .extend(editor.power_symbols.iter().map(|p| DocumentPowerSymbol {
            id: p.id,
            sheet_id: sheet_id.clone(),
            name: p.name.clone(),
            position: doc_point(p.pos),
        }));
    doc.text_items
        .extend(editor.text_items.iter().map(|t| DocumentTextItem {
            id: t.id,
            sheet_id: sheet_id.clone(),
            text: t.text.clone(),
            position: doc_point(t.pos),
            rotation: 0.0,
        }));
    doc.bus_paths.extend(editor.bus_paths.iter().map(|b| {
        tokito::models::DocumentBusPath {
            id: b.id,
            sheet_id: sheet_id.clone(),
            name: b.name.clone(),
            edges: b
                .edges
                .iter()
                .map(|e| tokito::models::DocumentBusEdge {
                    id: e.id,
                    start: doc_point(e.start),
                    end: doc_point(e.end),
                })
                .collect(),
        }
    }));
    doc.bus_entries.extend(
        editor
            .bus_entries
            .iter()
            .map(|e| tokito::models::DocumentBusEntry {
                id: e.id,
                sheet_id: sheet_id.clone(),
                bus: e.bus,
                member: e.member.clone(),
                bus_point: doc_point(e.bus_point),
                wire_point: doc_point(e.wire_point),
            }),
    );
    doc.sheet_symbols
        .extend(editor.sheet_symbols.iter().map(|s| {
            DocumentSheetSymbol {
                id: s.id,
                sheet_id: sheet_id.clone(),
                child_sheet_id: s.child_sheet_id.clone(),
                position: doc_point(s.pos),
                body: tokito::models::DocumentRect {
                    min: DocumentPoint {
                        x: s.body_min.x as f64,
                        y: s.body_min.y as f64,
                    },
                    max: DocumentPoint {
                        x: s.body_max.x as f64,
                        y: s.body_max.y as f64,
                    },
                },
                pins: s
                    .pins
                    .iter()
                    .map(|p| DocumentSheetPin {
                        id: p.id,
                        name: p.name.clone(),
                        direction: p.direction,
                        side: p.side,
                        offset: DocumentPoint {
                            x: p.offset.x as f64,
                            y: p.offset.y as f64,
                        },
                    })
                    .collect(),
            }
        }));
    doc.hierarchical_ports
        .extend(editor.hier_ports.iter().map(|p| DocumentHierarchicalPort {
            id: p.id,
            sheet_id: sheet_id.clone(),
            name: p.name.clone(),
            direction: p.direction,
            position: doc_point(p.pos),
            orientation: p.orientation,
        }));
    // Live ERC markers are a derived render projection. Persistence regenerates
    // and publishes them after validation; they are not part of user commands.
}

/// Load one sheet from `doc` into live editor geometry (clears prior editor
/// content).
///
/// Returns the conversion error when the document cannot be made canonical. On
/// failure the editor is left provably EMPTY rather than holding whatever was
/// loaded before: a load that silently keeps the previous design on screen
/// reads as a successful open, and the next commit writes that stale document
/// into this design (tokito#327). Callers must surface the returned error.
pub fn hydrate_active_sheet(
    editor: &mut SchematicEditor,
    doc: &SchematicDocument,
    sheet_id: &str,
) -> Result<(), String> {
    match super::core_runtime::EditorCore::from_v2(doc) {
        Ok(core) => editor.core = core,
        Err(error) => {
            tracing::error!(%error, "could not load schematic into canonical core");
            editor.reset_for_design_open();
            return Err(error.to_string());
        }
    }
    hydrate_projection_from_v2(editor, doc, sheet_id);
    editor.core.clear_history();
    Ok(())
}

pub(crate) fn hydrate_projection_from_v2(
    editor: &mut SchematicEditor,
    doc: &SchematicDocument,
    sheet_id: &str,
) {
    let resolved_sheet_id = if doc.sheets.iter().any(|s| s.id == sheet_id) {
        sheet_id.to_string()
    } else if doc.sheets.iter().any(|s| s.id == DEFAULT_SHEET_ID) {
        DEFAULT_SHEET_ID.to_string()
    } else {
        doc.sheets
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| sheet_id.to_string())
    };

    editor.active_sheet_id = resolved_sheet_id.clone();
    editor.sheets = doc.sheets.iter().map(SheetInfo::from_document).collect();
    if editor.sheets.is_empty() {
        editor.sheets.push(SheetInfo::new_named(
            resolved_sheet_id.clone(),
            "Root".to_string(),
            tokito::models::PageSize::a4_landscape(),
        ));
    }

    editor.symbols = doc
        .symbols
        .iter()
        .filter(|s| s.sheet_id == resolved_sheet_id)
        .map(document_symbol_to_sym)
        .collect();
    // Legacy anchor upgrade: map refdes → uid for anchors saved before uid tracking.
    let uid_by_ref: std::collections::HashMap<String, Uuid> = editor
        .symbols
        .iter()
        .map(|s| (s.ref_des.clone(), s.uid))
        .collect();
    let anchor_from_doc = |p: &tokito::models::DocumentPinAnchor| crate::canvas::PinEndpoint {
        sym_uid: p
            .symbol_id
            .or_else(|| uid_by_ref.get(&p.ref_des).copied())
            .unwrap_or_else(Uuid::nil),
        ref_des: p.ref_des.clone(),
        pin_name: p.pin_name.clone(),
    };
    let hier_from_doc = |a: &tokito::models::DocumentHierAnchor| match a {
        tokito::models::DocumentHierAnchor::SheetPin { sheet_symbol, pin } => {
            crate::canvas::HierAnchorRef::SheetPin {
                sheet_symbol: *sheet_symbol,
                pin: *pin,
            }
        }
        tokito::models::DocumentHierAnchor::Port { port } => {
            crate::canvas::HierAnchorRef::Port(*port)
        }
        tokito::models::DocumentHierAnchor::BusEntry { entry } => {
            crate::canvas::HierAnchorRef::BusEntry(*entry)
        }
    };
    editor.wire_segments = doc
        .wire_segments
        .iter()
        .filter(|w| w.sheet_id == resolved_sheet_id)
        .map(|w| WireSegment {
            id: w.id,
            start: Pos2::new(w.start.x as f32, w.start.y as f32),
            end: Pos2::new(w.end.x as f32, w.end.y as f32),
            net_id: w.net_id.unwrap_or_else(uuid::Uuid::new_v4),
            net: w.net_name.clone().unwrap_or_else(|| "NET".to_string()),
            start_pin: w.start_pin.as_ref().map(anchor_from_doc),
            end_pin: w.end_pin.as_ref().map(anchor_from_doc),
            start_hier: w.start_hier.as_ref().map(hier_from_doc),
            end_hier: w.end_hier.as_ref().map(hier_from_doc),
        })
        .collect();
    editor.net_labels = doc
        .net_labels
        .iter()
        .filter(|l| l.sheet_id == resolved_sheet_id)
        .map(|l| NetLabel {
            id: l.id,
            name: l.name.clone(),
            pos: Pos2::new(l.position.x as f32, l.position.y as f32),
            kind: l.kind,
            rotation_deg: orientation_to_deg(l.orientation),
        })
        .collect();
    editor.junctions = doc
        .junctions
        .iter()
        .filter(|j| j.sheet_id == resolved_sheet_id)
        .map(|j| Junction {
            id: j.id,
            pos: Pos2::new(j.position.x as f32, j.position.y as f32),
        })
        .collect();
    editor.no_connects = doc
        .no_connects
        .iter()
        .filter(|n| n.sheet_id == resolved_sheet_id)
        .map(|n| NoConnect {
            id: n.id,
            pos: Pos2::new(n.position.x as f32, n.position.y as f32),
        })
        .collect();
    editor.power_symbols = doc
        .power_symbols
        .iter()
        .filter(|p| p.sheet_id == resolved_sheet_id)
        .map(|p| PowerSymbol {
            id: p.id,
            name: p.name.clone(),
            pos: Pos2::new(p.position.x as f32, p.position.y as f32),
        })
        .collect();
    editor.text_items = doc
        .text_items
        .iter()
        .filter(|t| t.sheet_id == resolved_sheet_id)
        .map(|t| TextItem {
            id: t.id,
            text: t.text.clone(),
            pos: Pos2::new(t.position.x as f32, t.position.y as f32),
        })
        .collect();
    editor.bus_paths = doc
        .bus_paths
        .iter()
        .filter(|b| b.sheet_id == resolved_sheet_id)
        .map(|b| crate::canvas::BusPathProj {
            id: b.id,
            name: b.name.clone(),
            edges: b
                .edges
                .iter()
                .map(|e| crate::canvas::BusEdgeProj {
                    id: e.id,
                    start: Pos2::new(e.start.x as f32, e.start.y as f32),
                    end: Pos2::new(e.end.x as f32, e.end.y as f32),
                })
                .collect(),
        })
        .collect();
    editor.bus_entries = doc
        .bus_entries
        .iter()
        .filter(|e| e.sheet_id == resolved_sheet_id)
        .map(|e| crate::canvas::BusEntryProj {
            id: e.id,
            bus: e.bus,
            member: e.member.clone(),
            bus_point: Pos2::new(e.bus_point.x as f32, e.bus_point.y as f32),
            wire_point: Pos2::new(e.wire_point.x as f32, e.wire_point.y as f32),
        })
        .collect();
    editor.erc_markers = doc
        .erc_markers
        .iter()
        .filter(|m| m.sheet_id == resolved_sheet_id)
        .map(|m| ErcMarkerOnCanvas {
            code: m.code.clone(),
            message: m.message.clone(),
            severity: m.severity.clone(),
            position: Pos2::new(m.position.x as f32, m.position.y as f32),
            instance_ref: m.instance_ref.clone(),
            net_name: m.net_name.clone(),
        })
        .collect();
    let sheet_name_by_id: std::collections::HashMap<String, String> = doc
        .sheets
        .iter()
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();
    editor.sheet_symbols = doc
        .sheet_symbols
        .iter()
        .filter(|s| s.sheet_id == resolved_sheet_id)
        .map(|s| crate::canvas::SheetSymbolProj {
            id: s.id,
            child_sheet_id: s.child_sheet_id.clone(),
            child_name: sheet_name_by_id
                .get(&s.child_sheet_id)
                .cloned()
                .unwrap_or_else(|| s.child_sheet_id.clone()),
            pos: Pos2::new(s.position.x as f32, s.position.y as f32),
            body_min: egui::vec2(s.body.min.x as f32, s.body.min.y as f32),
            body_max: egui::vec2(s.body.max.x as f32, s.body.max.y as f32),
            pins: s
                .pins
                .iter()
                .map(|p| crate::canvas::SheetPinProj {
                    id: p.id,
                    name: p.name.clone(),
                    direction: p.direction,
                    side: p.side,
                    offset: egui::vec2(p.offset.x as f32, p.offset.y as f32),
                })
                .collect(),
        })
        .collect();
    editor.hier_ports = doc
        .hierarchical_ports
        .iter()
        .filter(|p| p.sheet_id == resolved_sheet_id)
        .map(|p| crate::canvas::HierPortProj {
            id: p.id,
            name: p.name.clone(),
            direction: p.direction,
            pos: Pos2::new(p.position.x as f32, p.position.y as f32),
            orientation: p.orientation,
        })
        .collect();
    editor.sync_anchored_wire_endpoints();
    editor.apply_core_connectivity_projection();
    editor.clear_selection();
}

fn document_symbol_to_sym(s: &DocumentSymbol) -> Sym {
    let pins: Vec<String> = s
        .pins
        .iter()
        .map(|p| {
            p.number
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| p.name.clone())
        })
        .collect();
    let pin_layout = s
        .pins
        .iter()
        .map(|p| {
            let name = p
                .number
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| p.name.clone());
            // Integer world units — keeps pins grid-exact (see library_pins_to_world).
            (
                name,
                (p.offset.x as f32).round(),
                (p.offset.y as f32).round(),
            )
        })
        .collect();
    let value = s
        .value
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            s.symbol_id
                .as_deref()
                .map(crate::component_value::default_value_for_library_id)
                .unwrap_or_default()
        });
    // Carry pin electrical types from the persisted DocumentPin records
    // so ERC keeps working after reload (no need to re-fetch from the
    // catalog). Key by pin name when present, else pin number — matches
    // the convention in `pin_electrical_for` / `pin_layout`.
    let pin_electrical: std::collections::HashMap<String, ElectricalPinType> = s
        .pins
        .iter()
        .map(|p| {
            let key = if p.name.trim().is_empty() {
                p.number.clone().unwrap_or_default()
            } else {
                p.name.trim().to_string()
            };
            (key, p.electrical_type)
        })
        .filter(|(k, _)| !k.is_empty())
        .collect();
    let mut fields = s.fields.clone();
    for pin in &s.pins {
        let key = pin
            .key
            .clone()
            .or_else(|| pin.number.clone())
            .unwrap_or_else(|| pin.name.clone());
        let number = pin.number.clone().unwrap_or_default();
        if number != key {
            fields.insert(format!("tokito_pin_number:{key}"), number);
        }
        if pin.name != key {
            fields.insert(format!("tokito_pin_name:{key}"), pin.name.clone());
        }
    }
    Sym {
        uid: s.id,
        ref_des: s.ref_des.clone(),
        part_id: s.part_id,
        pos: snap_world_pos(Pos2::new(s.position.x as f32, s.position.y as f32)),
        rotation_deg: s.rotation as f32,
        mirror: s.mirror,
        pins,
        footprint_ref: s.footprint_ref.clone(),
        symbol_id: s.symbol_id.clone(),
        pin_layout,
        pin_electrical,
        value,
        fields,
    }
}

fn symbol_to_document(
    s: &Sym,
    sheet_id: &str,
    _part_cache: &std::collections::HashMap<Uuid, String>,
) -> DocumentSymbol {
    let pins: Vec<DocumentPin> = if s.pin_layout.is_empty() {
        // Persist a SPREAD layout, never one offset per side: the old
        // name-based rule put every unrecognized pin on the same point, so a
        // layout-less symbol was saved with all its pins coincident — wires
        // unanchored and every net label stacked on one coordinate
        // (tokito#323). Same synthesis the canvas uses, so screen and document
        // agree.
        crate::canvas::placeholder_pin_layout(&s.pins)
            .into_iter()
            .map(|(name, x, y)| DocumentPin {
                key: Some(name.clone()),
                number: Some(name.clone()),
                name: s
                    .fields
                    .get(&format!("tokito_pin_name:{name}"))
                    .cloned()
                    .unwrap_or_else(|| name.clone()),
                electrical_type: ElectricalPinType::Unspecified,
                offset: DocumentPoint {
                    x: f64::from(x),
                    y: f64::from(y),
                },
                orientation: if x >= 0.0 {
                    PinOrientation::Right
                } else {
                    PinOrientation::Left
                },
                visible: true,
            })
            .collect()
    } else {
        s.pin_layout
            .iter()
            .map(|(name, x, y)| DocumentPin {
                key: Some(name.clone()),
                number: s
                    .fields
                    .get(&format!("tokito_pin_number:{name}"))
                    .cloned()
                    .filter(|value| !value.is_empty())
                    .or_else(|| Some(name.clone())),
                name: s
                    .fields
                    .get(&format!("tokito_pin_name:{name}"))
                    .cloned()
                    .unwrap_or_else(|| name.clone()),
                // Real electrical type from the catalog when known; falls
                // back to Unspecified for symbols loaded before the
                // pin_electrical wiring landed. ERC consumers handle
                // Unspecified as "don't know — skip type-driven checks".
                electrical_type: s
                    .pin_electrical
                    .get(name)
                    .copied()
                    .unwrap_or(ElectricalPinType::Unspecified),
                offset: DocumentPoint {
                    x: *x as f64,
                    y: *y as f64,
                },
                orientation: PinOrientation::Right,
                visible: true,
            })
            .collect()
    };

    let fields = s
        .fields
        .iter()
        .filter(|(key, _)| {
            !key.starts_with("tokito_pin_number:") && !key.starts_with("tokito_pin_name:")
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();

    DocumentSymbol {
        id: s.uid,
        sheet_id: sheet_id.to_string(),
        part_id: s.part_id,
        symbol_id: s
            .symbol_id
            .clone()
            .or_else(|| Some(SYNTHETIC_GENERIC_SYMBOL_ID.to_string())),
        ref_des: s.ref_des.clone(),
        value: Some(s.value.clone()).filter(|v| !v.is_empty()),
        position: doc_point(s.pos),
        rotation: s.rotation_deg as f64,
        mirror: s.mirror,
        fields,
        footprint_ref: s.footprint_ref.clone(),
        pins,
    }
}

fn default_document_pin(pin_name: &str) -> DocumentPin {
    let right_side = matches!(
        pin_name.trim().to_ascii_lowercase().as_str(),
        "2" | "b" | "out" | "vout" | "sda" | "scl" | "tx" | "miso"
    ) || pin_name.ends_with("_b");
    DocumentPin {
        key: Some(pin_name.to_string()),
        number: Some(pin_name.to_string()),
        name: pin_name.to_string(),
        electrical_type: ElectricalPinType::Unspecified,
        offset: DocumentPoint {
            x: if right_side {
                f64::from(crate::canvas::pin_pitch_world())
            } else {
                f64::from(-crate::canvas::pin_pitch_world())
            },
            y: 0.0,
        },
        orientation: if right_side {
            PinOrientation::Right
        } else {
            PinOrientation::Left
        },
        visible: true,
    }
}

fn orientation_to_deg(o: PinOrientation) -> f32 {
    match o {
        PinOrientation::Right => 0.0,
        PinOrientation::Up => 90.0,
        PinOrientation::Left => 180.0,
        PinOrientation::Down => 270.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tokito::models::{DocumentHierAnchor, DocumentRect, DocumentSheetSymbol};

    #[test]
    fn flush_preserves_sheet_page_metadata() {
        let mut editor = SchematicEditor::default();
        let page = tokito::models::PageSize::a3_landscape();
        editor.set_active_page_size(page.clone());
        if let Some(sheet) = editor.active_sheet_mut() {
            sheet
                .title_block
                .insert("title".into(), "Power tree".into());
        }
        assert!(editor.commit_projection());

        let mut doc = SchematicDocument::empty();
        flush_active_sheet(&editor, &mut doc, &HashMap::new());

        let sheet = doc
            .sheets
            .iter()
            .find(|s| s.id == editor.active_sheet_id)
            .unwrap();
        assert_eq!(sheet.path, "/");
        assert!((sheet.page_size.width - page.width).abs() <= 1.0);
        assert!((sheet.page_size.height - page.height).abs() <= 1.0);
        assert_eq!(
            sheet.title_block.get("title").map(String::as_str),
            Some("Power tree")
        );
    }

    #[test]
    fn delete_sheet_removes_contents_references_and_anchored_wires() {
        let mut doc = SchematicDocument::empty();
        doc.sheets.push(tokito::models::SchematicSheet {
            id: "child".into(),
            name: "Child".into(),
            path: "/child".into(),
            page_size: tokito::models::PageSize::a4_landscape(),
            grid: 40.0,
            title_block: Default::default(),
        });
        let sheet_symbol = Uuid::new_v4();
        doc.sheet_symbols.push(DocumentSheetSymbol {
            id: sheet_symbol,
            sheet_id: DEFAULT_SHEET_ID.into(),
            child_sheet_id: "child".into(),
            position: DocumentPoint { x: 0.0, y: 0.0 },
            body: DocumentRect {
                min: DocumentPoint { x: -40.0, y: -40.0 },
                max: DocumentPoint { x: 40.0, y: 40.0 },
            },
            pins: vec![],
        });
        doc.wire_segments.push(DocumentWireSegment {
            id: Uuid::new_v4(),
            sheet_id: DEFAULT_SHEET_ID.into(),
            start: DocumentPoint { x: 0.0, y: 0.0 },
            end: DocumentPoint { x: 40.0, y: 0.0 },
            net_name: Some("N".into()),
            net_id: Some(Uuid::new_v4()),
            start_pin: None,
            end_pin: None,
            start_hier: Some(DocumentHierAnchor::SheetPin {
                sheet_symbol,
                pin: Uuid::new_v4(),
            }),
            end_hier: None,
        });

        assert_eq!(
            delete_sheet_from_document(&mut doc, "child"),
            Ok(DEFAULT_SHEET_ID.into())
        );
        assert_eq!(doc.sheets.len(), 1);
        assert!(doc.sheet_symbols.is_empty());
        assert!(doc.wire_segments.is_empty());
    }

    #[test]
    fn delete_sheet_refuses_the_last_sheet_without_mutation() {
        let mut doc = SchematicDocument::empty();
        let before = serde_json::to_value(&doc).unwrap();

        assert_eq!(
            delete_sheet_from_document(&mut doc, DEFAULT_SHEET_ID),
            Err(DeleteSheetError::LastSheet)
        );
        assert_eq!(serde_json::to_value(&doc).unwrap(), before);
    }

    #[test]
    fn editor_sheet_delete_is_one_undoable_transaction() {
        let mut doc = SchematicDocument::empty();
        doc.sheets.push(tokito::models::SchematicSheet {
            id: "child".into(),
            name: "Child".into(),
            path: "/child".into(),
            page_size: tokito::models::PageSize::a4_landscape(),
            grid: 40.0,
            title_block: Default::default(),
        });
        let mut editor = SchematicEditor::default();
        hydrate_active_sheet(&mut editor, &doc, "child").unwrap();

        assert_eq!(editor.delete_sheet("child").unwrap(), DEFAULT_SHEET_ID);
        assert_eq!(editor.core.document().sheets.len(), 1);
        assert!(editor.core.can_undo());

        editor.undo();
        assert_eq!(editor.core.document().sheets.len(), 2);
        assert!(editor
            .core
            .document()
            .sheets
            .contains_key(&tokito_schematic_core::SheetId::new("child")));

        editor.redo();
        assert_eq!(editor.core.document().sheets.len(), 1);
    }

    #[test]
    fn pin_metadata_override_preserves_anchor_identity_and_round_trips() {
        let mut editor = SchematicEditor::default();
        let mut symbol = Sym::new_placed(
            "U1".into(),
            Some("MCU:Example".into()),
            "Example".into(),
            Pos2::ZERO,
            vec!["1".into()],
            vec![("1".into(), 40.0, 0.0)],
        );
        symbol
            .fields
            .insert("tokito_pin_number:1".into(), "A1".into());
        symbol
            .fields
            .insert("tokito_pin_name:1".into(), "VDD_IO".into());
        let uid = symbol.uid;
        editor.symbols.push(symbol);
        editor.wire_segments.push(WireSegment {
            id: Uuid::new_v4(),
            start: Pos2::new(40.0, 0.0),
            end: Pos2::new(80.0, 0.0),
            net_id: Uuid::new_v4(),
            net: "VDD".into(),
            start_pin: Some(crate::canvas::PinEndpoint {
                sym_uid: uid,
                ref_des: "U1".into(),
                pin_name: "1".into(),
            }),
            end_pin: None,
            start_hier: None,
            end_hier: None,
        });
        assert!(editor.commit_projection());

        let doc = editor.core.export_v2().unwrap();
        let pin = &doc.symbols[0].pins[0];
        assert_eq!(pin.key.as_deref(), Some("1"));
        assert_eq!(pin.number.as_deref(), Some("A1"));
        assert_eq!(pin.name, "VDD_IO");
        assert_eq!(doc.symbols[0].symbol_id.as_deref(), Some("MCU:Example"));
        assert_eq!(
            doc.wire_segments[0].start_pin.as_ref().unwrap().pin_name,
            "1"
        );

        let mut reopened = SchematicEditor::default();
        hydrate_active_sheet(&mut reopened, &doc, DEFAULT_SHEET_ID).unwrap();
        assert_eq!(reopened.symbols[0].pin_number("1"), "A1");
        assert_eq!(reopened.symbols[0].pin_display_name("1"), "VDD_IO");
        assert_eq!(
            reopened.wire_segments[0]
                .start_pin
                .as_ref()
                .unwrap()
                .pin_name,
            "1"
        );
    }
}
