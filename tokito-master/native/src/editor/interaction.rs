//! Pointer/keyboard interaction for the schematic editor.

use egui::{Pos2, Rect, Response, Ui, Vec2};
use std::collections::HashSet;

use super::hit_test::{
    hover_at, pick_bus_entry, pick_bus_path, pick_erc_marker, pick_hier_port, pick_junction,
    pick_net_label, pick_no_connect, pick_power_symbol, pick_sheet_symbol, pick_text_item,
    pick_wire_segment, power_symbol_hit_rect, HoverState,
};
use super::state::{AnnotationDragTarget, SchematicEditor};
use super::tools::CanvasTool;
use super::wire_tool::{wire_snap_at, WireSnap};
use crate::canvas::{symbol_hit_half_extents, WireSegment};
use crate::util;

pub struct InteractionResult {
    pub log: Option<String>,
}

impl InteractionResult {
    fn none() -> Self {
        Self { log: None }
    }
    fn msg(s: impl Into<String>) -> Self {
        Self {
            log: Some(s.into()),
        }
    }
}

pub fn handle(
    ui: &mut Ui,
    editor: &mut SchematicEditor,
    canvas_resp: &Response,
    rect: Rect,
    origin: Pos2,
) -> InteractionResult {
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let shift = ui.input(|i| i.modifiers.shift);
    let projection = editor.projection();
    let hover = pointer
        .map(|mp| {
            hover_at(
                mp,
                rect,
                origin,
                &editor.viewport,
                projection.symbols,
                projection.wire_segments,
            )
        })
        .unwrap_or(HoverState {
            symbol: None,
            pin: None,
        });
    editor.hovered_sym = hover.symbol;

    let mut clicked_any = false;
    let mut result = InteractionResult::none();

    // Marquee selection (Select tool, drag on empty canvas). Primary drag no longer pans — use
    // middle mouse or hold Space to pan (see editor::show).
    if matches!(editor.tool, CanvasTool::Select) {
        let box_active = editor.box_select_start.is_some();
        if canvas_resp.drag_started() {
            if let Some(mp) = pointer.filter(|p| rect.contains(*p)) {
                let on_symbol = symbol_hit(editor, mp, origin);
                let on_wire =
                    pick_wire_segment(mp, origin, &editor.viewport, &editor.wire_segments, 12.0)
                        .is_some();
                let on_annotation = annotation_hit(editor, mp, origin);
                if !on_symbol && !on_wire && !on_annotation {
                    editor.box_select_start =
                        Some(editor.snap_world(editor.viewport.screen_to_world(origin, mp)));
                    editor.box_select_current = editor.box_select_start;
                }
            }
        }
        if box_active || editor.box_select_start.is_some() {
            if let (Some(_), Some(mp)) = (editor.box_select_start, pointer) {
                editor.box_select_current =
                    Some(editor.snap_world(editor.viewport.screen_to_world(origin, mp)));
            }
        }
        if canvas_resp.drag_stopped() {
            if let (Some(a), Some(b)) = (editor.box_select_start, editor.box_select_current) {
                if a.distance(b) > 4.0 {
                    apply_box_select(editor, a, b, shift);
                    clicked_any = true;
                }
            }
            editor.box_select_start = None;
            editor.box_select_current = None;
        }
    }

    // Place symbol tool
    if matches!(editor.tool, CanvasTool::PlaceSymbol) {
        if canvas_resp.clicked() {
            if let Some(mp) = pointer.filter(|p| rect.contains(*p)) {
                let world = editor.snap_world(editor.viewport.screen_to_world(origin, mp));
                if let Some(req) = editor.place_request.clone() {
                    editor.before_edit();
                    let ref_des = util::next_refdes(&editor.symbols, &req.prefix);
                    let sym = req.instantiate(uuid::Uuid::new_v4(), ref_des.clone(), world);
                    editor.symbols.push(sym);
                    let committed = editor.commit_projection();
                    editor.clear_selection();
                    if committed {
                        editor.selected_syms.insert(ref_des);
                        editor.selected_sym = editor.selected_syms.iter().next().cloned();
                    }
                    clicked_any = true;
                    result = if committed {
                        InteractionResult::msg("Placed symbol.")
                    } else {
                        InteractionResult::msg(format!(
                            "Symbol placement rejected: {}",
                            editor
                                .last_core_error()
                                .unwrap_or("canonical validation failed")
                        ))
                    };
                }
            }
        }
    }

    // Wire tool: pins, junctions, wire interiors, and free grid route points.
    if matches!(editor.tool, CanvasTool::Wire) {
        if canvas_resp.clicked() {
            if let Some(mp) = pointer.filter(|p| rect.contains(*p)) {
                let snap = wire_snap_at(
                    mp,
                    origin,
                    &editor.viewport,
                    &editor.symbols,
                    &editor.wire_segments,
                    &editor.junctions,
                    &editor.net_labels,
                    &editor.power_symbols,
                    &editor.sheet_symbols,
                    &editor.hier_ports,
                    &editor.bus_entries,
                    &editor.wire_segments,
                );
                let mut net = editor.inherited_wire_net();
                match &snap {
                    Some(WireSnap::NamedTerminal {
                        net: terminal_net, ..
                    })
                    | Some(WireSnap::SheetPin {
                        net: terminal_net, ..
                    })
                    | Some(WireSnap::Port {
                        net: terminal_net, ..
                    })
                    | Some(WireSnap::BusEntry {
                        net: terminal_net, ..
                    }) if !terminal_net.trim().is_empty() => {
                        net = terminal_net.trim().to_string();
                    }
                    Some(WireSnap::WireEnd { segment_index, .. })
                    | Some(WireSnap::WireInterior { segment_index, .. })
                        if !editor.wire_chain_active() =>
                    {
                        if let Some(seg) = editor.wire_segments.get(*segment_index) {
                            if !seg.net.trim().is_empty() {
                                net = seg.net.clone();
                            }
                        }
                    }
                    _ => {}
                }

                clicked_any = true;
                match snap {
                    Some(WireSnap::Pin(pin)) => {
                        editor.before_edit();
                        let was_active = editor.wire_chain_active();
                        editor.finish_wire_at_pin(pin, net);
                        let committed = !was_active || editor.commit_projection();
                        editor.clear_selection();
                        result = if was_active && !committed {
                            InteractionResult::msg(format!(
                                "Wire rejected: {}",
                                editor
                                    .last_core_error()
                                    .unwrap_or("canonical validation failed")
                            ))
                        } else if was_active {
                            InteractionResult::msg("Added wire.")
                        } else {
                            editor.refresh_wire_connectivity();
                            InteractionResult::msg("Started wire.")
                        };
                    }
                    Some(WireSnap::NamedTerminal {
                        world,
                        net: terminal_net,
                    }) => {
                        editor.before_edit();
                        let world = editor.snap_world(world);
                        if !terminal_net.trim().is_empty() {
                            net = terminal_net.trim().to_string();
                        }
                        if editor.wire_chain_active() {
                            editor.finish_wire_at_named_terminal(world, net);
                            result = if editor.commit_projection() {
                                InteractionResult::msg("Added wire.")
                            } else {
                                InteractionResult::msg(format!(
                                    "Wire rejected: {}",
                                    editor
                                        .last_core_error()
                                        .unwrap_or("canonical validation failed")
                                ))
                            };
                        } else {
                            editor.start_wire_from_named_terminal(world, net);
                            editor.clear_selection();
                            result = InteractionResult::msg("Started wire.");
                        }
                    }
                    Some(WireSnap::SheetPin {
                        world,
                        anchor,
                        net: terminal_net,
                    })
                    | Some(WireSnap::Port {
                        world,
                        anchor,
                        net: terminal_net,
                    })
                    | Some(WireSnap::BusEntry {
                        world,
                        anchor,
                        net: terminal_net,
                    }) => {
                        editor.before_edit();
                        let world = editor.snap_world(world);
                        if !terminal_net.trim().is_empty() {
                            net = terminal_net.trim().to_string();
                        }
                        let was_active = editor.wire_chain_active();
                        let committed = editor.finish_wire_at_hier(world, net, anchor);
                        if was_active && committed {
                            result = if editor.commit_projection() {
                                InteractionResult::msg("Added wire to hierarchy terminal.")
                            } else {
                                InteractionResult::msg(format!(
                                    "Wire rejected: {}",
                                    editor
                                        .last_core_error()
                                        .unwrap_or("canonical validation failed")
                                ))
                            };
                        } else {
                            editor.clear_selection();
                            result = InteractionResult::msg("Started wire.");
                        }
                    }
                    Some(WireSnap::Junction(world)) | Some(WireSnap::WireEnd { world, .. }) => {
                        editor.before_edit();
                        let world = editor.snap_world(world);
                        if editor.wire_chain_active() {
                            editor.append_wire_point(world, net);
                            editor.refresh_wire_connectivity();
                            result = InteractionResult::msg("Added wire bend.");
                        } else {
                            editor.start_wire_from_point(world);
                            editor.clear_selection();
                            result = InteractionResult::msg("Started wire.");
                        }
                    }
                    Some(WireSnap::WireInterior {
                        world,
                        segment_index,
                    }) => {
                        editor.before_edit();
                        let world = editor.ensure_wire_attachment_point(segment_index, world);
                        if editor.wire_chain_active() {
                            editor.append_wire_point(world, net);
                            editor.refresh_wire_connectivity();
                            result = InteractionResult::msg("Added wire joint.");
                        } else {
                            editor.start_wire_from_point(world);
                            editor.clear_selection();
                            editor.refresh_wire_connectivity();
                            result = InteractionResult::msg("Started wire.");
                        }
                    }
                    None => {
                        let world = editor.snap_world(editor.viewport.screen_to_world(origin, mp));
                        editor.before_edit();
                        if editor.wire_chain_active() {
                            if editor.append_wire_point(world, net) {
                                editor.refresh_wire_connectivity();
                                result = InteractionResult::msg("Added wire bend.");
                            }
                        } else {
                            editor.start_wire_from_point(world);
                            editor.clear_selection();
                            result = InteractionResult::msg("Started wire.");
                        }
                    }
                }
            }
        }
    }

    // P5 bus tool: click-routed bus polyline. First click needs a valid BusName
    // from the sidebar Net field (else an inline error, no chain started);
    // subsequent clicks add orthogonal corners; double-click finishes the bus.
    if matches!(editor.tool, CanvasTool::Bus) {
        if canvas_resp.double_clicked() && editor.bus_chain_active() {
            editor.before_edit();
            if editor.finish_bus_chain() && editor.commit_projection() {
                result = InteractionResult::msg("Added bus.");
            } else {
                editor.cancel_bus_chain();
                result = InteractionResult::msg(format!(
                    "Bus rejected: {}",
                    editor
                        .last_core_error()
                        .unwrap_or("canonical validation failed")
                ));
            }
            clicked_any = true;
        } else if canvas_resp.clicked() {
            if let Some(mp) = pointer.filter(|p| rect.contains(*p)) {
                let world = editor.viewport.screen_to_world(origin, mp);
                clicked_any = true;
                if editor.bus_chain_active() {
                    editor.append_bus_point(world);
                    result = InteractionResult::msg("Added bus corner.");
                } else if let Some((bus_index, bus_point)) =
                    pick_bus_path(mp, origin, &editor.viewport, &editor.bus_paths)
                {
                    // Clicking an existing bus edge opens the ripper member picker.
                    editor.open_ripper_picker(bus_index, bus_point);
                    result = InteractionResult::msg("Pick a bus member to rip out.");
                } else {
                    match tokito_schematic_core::BusName::parse(editor.new_wire_net.trim()) {
                        Ok(name) => {
                            editor.before_edit();
                            editor.clear_selection();
                            editor.start_bus_chain(world, name.to_string());
                            result = InteractionResult::msg("Started bus.");
                        }
                        Err(err) => {
                            result = InteractionResult::msg(format!(
                                "Invalid bus name '{}': {err}. Use DATA[0..3] or USB{{DP DM}}.",
                                editor.new_wire_net.trim()
                            ));
                        }
                    }
                }
            }
        }
    }

    // Symbol interactions (select, drag).
    for i in 0..editor.symbols.len() {
        let ref_des = editor.symbols[i].ref_des.clone();
        let p = editor
            .viewport
            .world_to_screen(origin, editor.symbols[i].pos);
        let z = editor.viewport.zoom;
        let (hx, hy) = symbol_hit_half_extents(&editor.symbols[i]);
        let size = Vec2::new(hx * 2.0 * z, hy * 2.0 * z);
        let r = Rect::from_center_size(p, size);
        let id = ui.id().with(("sym", ref_des.as_str()));

        let sense = match editor.tool {
            CanvasTool::Wire | CanvasTool::PlaceSymbol => egui::Sense::hover(),
            CanvasTool::Pan => egui::Sense::click(),
            _ => egui::Sense::click_and_drag(),
        };
        let sym_resp = ui.interact(r, id, sense);

        if matches!(editor.tool, CanvasTool::Select)
            && editor.selection_filter.allows_symbols()
            && sym_resp.clicked()
        {
            if !shift {
                editor.clear_selection();
            }
            editor.selected_syms.insert(ref_des.clone());
            editor.selected_sym = Some(ref_des.clone());
            editor.cancel_wire_tool();
            clicked_any = true;
        }

        if matches!(editor.tool, CanvasTool::Select) && sym_resp.drag_started() {
            editor.before_edit();
            editor.cancel_wire_tool();
            let moved_refs =
                if editor.selected_syms.contains(&ref_des) && editor.selected_syms.len() > 1 {
                    editor.dragging_sym = None;
                    editor.selected_syms.clone()
                } else {
                    editor.dragging_sym = Some(ref_des.clone());
                    HashSet::from([ref_des.clone()])
                };
            editor.prepare_wires_for_symbol_move(&moved_refs);
        }
        if matches!(editor.tool, CanvasTool::Select) && sym_resp.dragged() {
            let delta = sym_resp.drag_delta() / editor.viewport.zoom;
            if editor.selected_syms.contains(&ref_des) && editor.selected_syms.len() > 1 {
                let refs: std::collections::HashSet<String> =
                    editor.selected_syms.iter().cloned().collect();
                for rd in &refs {
                    if let Some(idx) = editor.symbols.iter().position(|s| s.ref_des == *rd) {
                        editor.symbols[idx].pos += delta;
                    }
                }
                editor.update_drag_preview();
            } else if editor.dragging_sym.as_deref() == Some(ref_des.as_str()) {
                editor.symbols[i].pos += delta;
                editor.update_drag_preview();
            }
        }
        if sym_resp.drag_stopped() {
            if editor.selected_syms.contains(&ref_des) && editor.selected_syms.len() > 1 {
                let refs: Vec<String> = editor.selected_syms.iter().cloned().collect();
                for rd in refs {
                    if let Some(idx) = editor.symbols.iter().position(|s| s.ref_des == rd) {
                        let pos = editor.snap_world(editor.symbols[idx].pos);
                        editor.symbols[idx].pos = pos;
                    }
                }
            } else if editor.dragging_sym.as_deref() == Some(ref_des.as_str()) {
                editor.symbols[i].pos = editor.snap_world(editor.symbols[i].pos);
            }
            // Re-attach native endpoints to the snapped pin positions so any
            // non-canonical fallback publish sees a coherent projection, then
            // drop the drag-preview overlay before the single committing
            // transaction re-projects the canonical geometry.
            editor.sync_wires_after_symbol_move();
            editor.clear_drag_preview();
            editor.dragging_sym = None;
            editor.commit_symbol_transforms();
        }
    }

    // Placed annotation interactions (select, drag). Power symbols and labels
    // are real canvas objects: moving them must also move any coincident wire
    // endpoint so the visual endpoint stays electrically connected.
    if matches!(editor.tool, CanvasTool::Select) {
        handle_annotation_drag_targets(ui, editor, origin, shift, &mut clicked_any);
        handle_hierarchy_drag_targets(ui, editor, origin, &mut clicked_any);
    }

    // Segment nudge (Select tool): drag a selected wire segment perpendicular;
    // committed as one core `MoveWireEdge` transaction (plan §4.4). Grabbing
    // either endpoint or the midpoint nudges the same edge. Pin-anchored or
    // non-orthogonal edges are rejected by the core and the gesture reverts —
    // that is the never-auto-connect / immovable-pin guarantee.
    if matches!(editor.tool, CanvasTool::Select) {
        if let Some(seg_id) = editor.selected_segment {
            if let Some(seg_idx) = editor
                .wire_segments
                .iter()
                .position(|segment| segment.id == seg_id)
            {
                let seg = editor.wire_segments[seg_idx].clone();
                let mid = seg.start.lerp(seg.end, 0.5);
                for (tag, pt) in [
                    ("seg_ep_a", seg.start),
                    ("seg_ep_b", seg.end),
                    ("seg_mid", mid),
                ] {
                    let p = editor.viewport.world_to_screen(origin, pt);
                    let id = ui.id().with((tag, seg_id));
                    let rect = Rect::from_center_size(p, egui::vec2(14.0, 14.0));
                    let resp = ui.interact(rect, id, egui::Sense::click_and_drag());
                    if resp.drag_started() {
                        editor.before_edit();
                        editor.dragging_segment = Some(seg_idx);
                    }
                }
                if editor.dragging_segment == Some(seg_idx) {
                    if let Some(mp) = pointer {
                        let world = editor.snap_world(editor.viewport.screen_to_world(origin, mp));
                        preview_segment_nudge(editor, seg_idx, world);
                    }
                }
            } else {
                editor.dragging_segment = None;
            }
        }
        if ui.input(|i| i.pointer.any_released()) {
            if let Some(idx) = editor.dragging_segment.take() {
                // The preview mutated the projection for feedback; the committed
                // geometry comes from the core MoveWireEdge. Target it by the
                // segment's stable id + pointer, then let the reproject replace
                // the preview (or revert it if the core rejects the nudge).
                let seg_id = editor.wire_segments.get(idx).map(|segment| segment.id);
                let target = pointer.map(|mp| editor.viewport.screen_to_world(origin, mp));
                match (seg_id, target) {
                    (Some(seg_id), Some(target)) => {
                        if !editor.nudge_wire_segment(seg_id, target) {
                            editor.restore_projection_from_core();
                        }
                    }
                    _ => editor.restore_projection_from_core(),
                }
            }
        }
    }

    // Placement tools on empty canvas click.
    if canvas_resp.clicked() && !clicked_any {
        if let Some(mp) = pointer.filter(|p| rect.contains(*p)) {
            let world = editor.viewport.screen_to_world(origin, mp);
            if matches!(
                editor.tool,
                CanvasTool::NetLabel
                    | CanvasTool::SheetPort
                    | CanvasTool::Junction
                    | CanvasTool::Power
                    | CanvasTool::NoConnect
                    | CanvasTool::Text
            ) && editor.place_sidebar_annotation(editor.tool, world)
            {
                editor.commit_projection();
                clicked_any = true;
            }
        }
    }

    // P4: pending "add sheet symbol" placement (from the design manager).
    if editor.place_sheet_symbol_child.is_some() && canvas_resp.clicked() && !clicked_any {
        if let Some(mp) = pointer.filter(|p| rect.contains(*p)) {
            let child = editor.place_sheet_symbol_child.take().unwrap();
            let world = editor.viewport.screen_to_world(origin, mp);
            let placed = editor.place_sheet_symbol(&child, world);
            clicked_any = true;
            result = if placed {
                InteractionResult::msg(format!("Placed sheet symbol for '{child}'."))
            } else {
                InteractionResult::msg(format!("Could not place sheet symbol for '{child}'."))
            };
        }
    }

    // P4: double-click a sheet symbol to descend into its child sheet.
    if canvas_resp.double_clicked() && !clicked_any {
        if let Some(mp) = pointer {
            if let Some(i) = pick_sheet_symbol(mp, origin, &editor.viewport, &editor.sheet_symbols)
            {
                editor.pending_navigate_to_sheet =
                    Some(editor.sheet_symbols[i].child_sheet_id.clone());
                clicked_any = true;
            }
        }
    }

    // Pick wires and annotations.
    if canvas_resp.clicked() && !clicked_any {
        if let Some(mp) = pointer {
            let mut picked = false;
            if editor.selection_filter.allows_wires() {
                if let Some(si) =
                    pick_wire_segment(mp, origin, &editor.viewport, &editor.wire_segments, 12.0)
                {
                    if !shift {
                        editor.clear_selection();
                    }
                    editor.select_net_for_segment(si);
                    editor.cancel_wire_tool();
                    picked = true;
                }
            }
            if !picked && editor.selection_filter.allows_labels() {
                if let Some(i) = pick_net_label(mp, origin, &editor.viewport, &editor.net_labels) {
                    editor.clear_selection();
                    editor.selected_net_label = Some(i);
                    picked = true;
                }
            }
            if !picked && editor.selection_filter.allows_annotations() {
                if let Some(i) = pick_junction(mp, origin, &editor.viewport, &editor.junctions) {
                    editor.clear_selection();
                    editor.selected_junction = Some(i);
                    picked = true;
                }
            }
            if !picked && editor.selection_filter.allows_annotations() {
                if let Some(i) = pick_no_connect(mp, origin, &editor.viewport, &editor.no_connects)
                {
                    editor.clear_selection();
                    editor.selected_no_connect = Some(i);
                    picked = true;
                }
            }
            if !picked && editor.selection_filter.allows_labels() {
                if let Some(i) =
                    pick_power_symbol(mp, origin, &editor.viewport, &editor.power_symbols)
                {
                    editor.clear_selection();
                    editor.selected_power_symbol = Some(i);
                    picked = true;
                }
            }
            if !picked && editor.selection_filter.allows_wires() {
                // Rippers pick before bus edges (a ripper sits on a bus edge).
                if let Some(i) = pick_bus_entry(mp, origin, &editor.viewport, &editor.bus_entries) {
                    editor.clear_selection();
                    editor.selected_bus_entry = Some(i);
                    editor.cancel_wire_tool();
                    picked = true;
                } else if let Some((i, _)) =
                    pick_bus_path(mp, origin, &editor.viewport, &editor.bus_paths)
                {
                    editor.clear_selection();
                    editor.selected_bus_path = Some(i);
                    editor.cancel_wire_tool();
                    picked = true;
                }
            }
            if !picked && editor.selection_filter.allows_annotations() {
                if let Some(i) = pick_text_item(mp, origin, &editor.viewport, &editor.text_items) {
                    editor.clear_selection();
                    editor.selected_text_item = Some(i);
                    picked = true;
                }
            }
            if !picked && editor.selection_filter.allows_annotations() {
                if let Some(i) = pick_erc_marker(mp, origin, &editor.viewport, &editor.erc_markers)
                {
                    editor.clear_selection();
                    editor.selected_erc_marker = Some(i);
                    editor.erc_marker_index = Some(i);
                    picked = true;
                }
            }
            // P4 hierarchy: ports first (they can sit over a sheet-symbol edge),
            // then sheet-symbol bodies.
            if !picked && editor.selection_filter.allows_annotations() {
                if let Some(i) = pick_hier_port(mp, origin, &editor.viewport, &editor.hier_ports) {
                    editor.clear_selection();
                    editor.selected_hier_ports.insert(i);
                    editor.selected_hier_port = Some(i);
                    editor.cancel_wire_tool();
                    picked = true;
                }
            }
            if !picked && editor.selection_filter.allows_annotations() {
                if let Some(i) =
                    pick_sheet_symbol(mp, origin, &editor.viewport, &editor.sheet_symbols)
                {
                    editor.clear_selection();
                    editor.selected_sheet_symbols.insert(i);
                    editor.selected_sheet_symbol = Some(i);
                    editor.cancel_wire_tool();
                    picked = true;
                }
            }
            if !picked && !shift {
                editor.clear_selection();
                if !matches!(editor.tool, CanvasTool::Wire) {
                    editor.cancel_wire_tool();
                }
            }
        }
    }

    result
}

/// Visual-only perpendicular nudge of a selected wire segment during a drag:
/// translate its two endpoints to the pointer's perpendicular coordinate and
/// drag any coincident neighbour endpoints along, keeping the wire attached.
/// The canonical geometry is produced by the core `MoveWireEdge` at release, so
/// this preview is discarded on the reproject. Skips pin-anchored or
/// non-orthogonal segments (the core would reject the nudge).
fn preview_segment_nudge(editor: &mut SchematicEditor, seg_idx: usize, pointer: Pos2) {
    let Some(seg) = editor.wire_segments.get(seg_idx).cloned() else {
        return;
    };
    if seg.start_pin.is_some() || seg.end_pin.is_some() {
        return;
    }
    let horizontal = (seg.start.y - seg.end.y).abs() < 0.5;
    let vertical = (seg.start.x - seg.end.x).abs() < 0.5;
    if horizontal == vertical {
        return;
    }
    let (new_start, new_end) = if horizontal {
        (
            Pos2::new(seg.start.x, pointer.y),
            Pos2::new(seg.end.x, pointer.y),
        )
    } else {
        (
            Pos2::new(pointer.x, seg.start.y),
            Pos2::new(pointer.x, seg.end.y),
        )
    };
    move_coincident_endpoints(&mut editor.wire_segments, seg.start, new_start);
    move_coincident_endpoints(&mut editor.wire_segments, seg.end, new_end);
}

fn move_coincident_endpoints(segments: &mut [WireSegment], old: Pos2, new: Pos2) {
    for segment in segments.iter_mut() {
        if segment.start.distance(old) < 0.5 {
            segment.start = new;
        }
        if segment.end.distance(old) < 0.5 {
            segment.end = new;
        }
    }
}

fn symbol_hit(editor: &SchematicEditor, pointer: Pos2, origin: Pos2) -> bool {
    for sym in &editor.symbols {
        let center = editor.viewport.world_to_screen(origin, sym.pos);
        let z = editor.viewport.zoom;
        let (hx, hy) = symbol_hit_half_extents(sym);
        let size = Vec2::new(hx * 2.0 * z, hy * 2.0 * z);
        if Rect::from_center_size(center, size).contains(pointer) {
            return true;
        }
    }
    false
}

fn annotation_hit(editor: &SchematicEditor, pointer: Pos2, origin: Pos2) -> bool {
    pick_net_label(pointer, origin, &editor.viewport, &editor.net_labels).is_some()
        || pick_junction(pointer, origin, &editor.viewport, &editor.junctions).is_some()
        || pick_no_connect(pointer, origin, &editor.viewport, &editor.no_connects).is_some()
        || pick_power_symbol(pointer, origin, &editor.viewport, &editor.power_symbols).is_some()
        || pick_bus_entry(pointer, origin, &editor.viewport, &editor.bus_entries).is_some()
        || pick_bus_path(pointer, origin, &editor.viewport, &editor.bus_paths).is_some()
        || pick_text_item(pointer, origin, &editor.viewport, &editor.text_items).is_some()
}

fn handle_annotation_drag_targets(
    ui: &mut Ui,
    editor: &mut SchematicEditor,
    origin: Pos2,
    shift: bool,
    clicked_any: &mut bool,
) {
    if editor.selection_filter.allows_labels() {
        for i in 0..editor.net_labels.len() {
            let p = editor
                .viewport
                .world_to_screen(origin, editor.net_labels[i].pos);
            let rect = Rect::from_center_size(p, Vec2::new(64.0, 48.0));
            handle_annotation_drag_target(
                ui,
                editor,
                AnnotationDragTarget::NetLabel(i),
                rect,
                shift,
                clicked_any,
            );
        }

        for i in 0..editor.power_symbols.len() {
            let p = editor
                .viewport
                .world_to_screen(origin, editor.power_symbols[i].pos);
            let rect = power_symbol_hit_rect(p, &editor.power_symbols[i].name);
            handle_annotation_drag_target(
                ui,
                editor,
                AnnotationDragTarget::PowerSymbol(i),
                rect,
                shift,
                clicked_any,
            );
        }
    }

    if editor.selection_filter.allows_annotations() {
        for i in 0..editor.junctions.len() {
            let p = editor
                .viewport
                .world_to_screen(origin, editor.junctions[i].pos);
            let rect = Rect::from_center_size(p, Vec2::splat(18.0));
            handle_annotation_drag_target(
                ui,
                editor,
                AnnotationDragTarget::Junction(i),
                rect,
                shift,
                clicked_any,
            );
        }

        for i in 0..editor.no_connects.len() {
            let p = editor
                .viewport
                .world_to_screen(origin, editor.no_connects[i].pos);
            let rect = Rect::from_center_size(p, Vec2::splat(22.0));
            handle_annotation_drag_target(
                ui,
                editor,
                AnnotationDragTarget::NoConnect(i),
                rect,
                shift,
                clicked_any,
            );
        }

        for i in 0..editor.text_items.len() {
            let item = &editor.text_items[i];
            let p = editor.viewport.world_to_screen(origin, item.pos);
            let width = (item.text.len() as f32 * 8.0).clamp(32.0, 420.0);
            let rect = Rect::from_min_size(p, Vec2::new(width, 26.0));
            handle_annotation_drag_target(
                ui,
                editor,
                AnnotationDragTarget::TextItem(i),
                rect,
                shift,
                clicked_any,
            );
        }
    }
}

fn handle_annotation_drag_target(
    ui: &mut Ui,
    editor: &mut SchematicEditor,
    target: AnnotationDragTarget,
    rect: Rect,
    shift: bool,
    clicked_any: &mut bool,
) {
    let resp = ui.interact(
        rect,
        ui.id().with(("annotation_drag", target)),
        egui::Sense::click_and_drag(),
    );
    if resp.clicked() {
        editor.select_annotation_target(target, shift);
        *clicked_any = true;
    }
    if resp.drag_started() {
        if !editor.annotation_target_selected(target) {
            editor.select_annotation_target(target, shift);
        }
        editor.before_edit();
        editor.dragging_annotation = Some(target);
        editor.prepare_annotation_move(target);
        *clicked_any = true;
    }
    if resp.dragged() {
        editor.drag_annotation_by_delta(target, resp.drag_delta() / editor.viewport.zoom);
        *clicked_any = true;
    }
    if resp.drag_stopped() {
        editor.finish_annotation_drag(target);
        editor.commit_projection();
        *clicked_any = true;
    }
}

/// P4: drag sheet symbols (by body) and hierarchical ports (by connection
/// point). Preview mutates only the projection object position (anchored wires
/// follow via sync); the single core transaction lands at release
/// (commit_projection), matching the annotation-drag preview→commit pattern.
fn handle_hierarchy_drag_targets(
    ui: &mut Ui,
    editor: &mut SchematicEditor,
    origin: Pos2,
    clicked_any: &mut bool,
) {
    if !editor.selection_filter.allows_annotations() {
        return;
    }
    for i in 0..editor.sheet_symbols.len() {
        let ss = &editor.sheet_symbols[i];
        let rect = Rect::from_two_pos(
            editor
                .viewport
                .world_to_screen(origin, ss.pos + ss.body_min),
            editor
                .viewport
                .world_to_screen(origin, ss.pos + ss.body_max),
        );
        // click_and_drag, not drag: a drag-only sense still claims the pointer
        // press over its rect, so a plain click would be swallowed — neither
        // selecting the object nor reaching the canvas pick pass behind it.
        let resp = ui.interact(
            rect,
            ui.id().with(("sheet_symbol_drag", i)),
            egui::Sense::click_and_drag(),
        );
        if resp.clicked() {
            editor.clear_selection();
            editor.selected_sheet_symbols.insert(i);
            editor.selected_sheet_symbol = Some(i);
            *clicked_any = true;
        }
        if resp.drag_started() {
            editor.before_edit();
            editor.clear_selection();
            editor.selected_sheet_symbols.insert(i);
            editor.selected_sheet_symbol = Some(i);
            editor.dragging_sheet_symbol = Some(i);
            *clicked_any = true;
        }
        if resp.dragged() && editor.dragging_sheet_symbol == Some(i) {
            editor.drag_sheet_symbol_by_delta(i, resp.drag_delta() / editor.viewport.zoom);
            *clicked_any = true;
        }
        if resp.drag_stopped() && editor.dragging_sheet_symbol == Some(i) {
            editor.finish_sheet_symbol_drag(i);
            editor.commit_projection();
            editor.dragging_sheet_symbol = None;
            *clicked_any = true;
        }
    }
    for i in 0..editor.hier_ports.len() {
        let p = editor
            .viewport
            .world_to_screen(origin, editor.hier_ports[i].pos);
        let rect = Rect::from_center_size(p, Vec2::splat(24.0));
        let resp = ui.interact(
            rect,
            ui.id().with(("hier_port_drag", i)),
            egui::Sense::click_and_drag(),
        );
        if resp.clicked() {
            editor.clear_selection();
            editor.selected_hier_ports.insert(i);
            editor.selected_hier_port = Some(i);
            *clicked_any = true;
        }
        if resp.drag_started() {
            editor.before_edit();
            editor.clear_selection();
            editor.selected_hier_ports.insert(i);
            editor.selected_hier_port = Some(i);
            editor.dragging_hier_port = Some(i);
            *clicked_any = true;
        }
        if resp.dragged() && editor.dragging_hier_port == Some(i) {
            editor.drag_hier_port_by_delta(i, resp.drag_delta() / editor.viewport.zoom);
            *clicked_any = true;
        }
        if resp.drag_stopped() && editor.dragging_hier_port == Some(i) {
            editor.finish_hier_port_drag(i);
            editor.commit_projection();
            editor.dragging_hier_port = None;
            *clicked_any = true;
        }
    }
    // P5 buses: drag a ripper (grabbed by its wire point) — it slides along its
    // bus; the anchored wire follows. The single core MoveBusEntry lands at
    // release (commit inside move_ripper), matching the hierarchy-drag pattern.
    if editor.selection_filter.allows_wires() {
        for i in 0..editor.bus_entries.len() {
            let p = editor
                .viewport
                .world_to_screen(origin, editor.bus_entries[i].wire_point);
            let rect = Rect::from_center_size(p, Vec2::splat(20.0));
            let resp = ui.interact(
                rect,
                ui.id().with(("ripper_drag", i)),
                egui::Sense::click_and_drag(),
            );
            if resp.clicked() {
                editor.clear_selection();
                editor.selected_bus_entries.insert(i);
                editor.selected_bus_entry = Some(i);
                *clicked_any = true;
            }
            if resp.drag_started() {
                editor.before_edit();
                editor.clear_selection();
                editor.selected_bus_entries.insert(i);
                editor.selected_bus_entry = Some(i);
                editor.dragging_ripper = Some(i);
                *clicked_any = true;
            }
            if resp.dragged() && editor.dragging_ripper == Some(i) {
                if let Some(mp) = ui.input(|input| input.pointer.interact_pos()) {
                    let cursor = editor.viewport.screen_to_world(origin, mp);
                    editor.preview_ripper_drag(i, cursor);
                }
                *clicked_any = true;
            }
            if resp.drag_stopped() && editor.dragging_ripper == Some(i) {
                if let Some(mp) = ui.input(|input| input.pointer.interact_pos()) {
                    let cursor = editor.viewport.screen_to_world(origin, mp);
                    editor.move_ripper(i, cursor);
                }
                editor.dragging_ripper = None;
                *clicked_any = true;
            }
        }
    }
}

fn apply_box_select(editor: &mut SchematicEditor, a: Pos2, b: Pos2, add: bool) {
    use super::geometry::{segment_in_marquee, symbol_in_marquee};

    let r = Rect::from_two_pos(a, b);
    let enclosed = a.x <= b.x;
    if !add {
        editor.clear_selection();
    }
    if editor.selection_filter.allows_symbols() {
        for sym in &editor.symbols {
            if symbol_in_marquee(sym, r, enclosed) {
                editor.selected_syms.insert(sym.ref_des.clone());
                editor.selected_sym = Some(sym.ref_des.clone());
            }
        }
    }
    if editor.selection_filter.allows_wires() {
        for seg in &editor.wire_segments {
            if segment_in_marquee(seg, r, enclosed) {
                editor.selected_segments.insert(seg.id);
                editor.selected_segment = Some(seg.id);
            }
        }
        for (i, bus) in editor.bus_paths.iter().enumerate() {
            let hit = bus.edges.iter().any(|edge| {
                if enclosed {
                    r.contains(edge.start) && r.contains(edge.end)
                } else {
                    segment_in_marquee(
                        &crate::canvas::WireSegment::new(edge.start, edge.end, ""),
                        r,
                        false,
                    )
                }
            });
            if hit {
                editor.selected_bus_paths.insert(i);
                editor.selected_bus_path = Some(i);
            }
        }
        for (i, entry) in editor.bus_entries.iter().enumerate() {
            if r.contains(entry.wire_point) {
                editor.selected_bus_entries.insert(i);
                editor.selected_bus_entry = Some(i);
            }
        }
    }
    if editor.selection_filter.allows_labels() {
        for (i, label) in editor.net_labels.iter().enumerate() {
            if r.contains(label.pos) {
                editor.selected_net_labels.insert(i);
                editor.selected_net_label = Some(i);
            }
        }
        for (i, pwr) in editor.power_symbols.iter().enumerate() {
            if r.contains(pwr.pos) {
                editor.selected_power_symbols.insert(i);
                editor.selected_power_symbol = Some(i);
            }
        }
    }
    if editor.selection_filter.allows_annotations() {
        for (i, j) in editor.junctions.iter().enumerate() {
            if r.contains(j.pos) {
                editor.selected_junctions.insert(i);
                editor.selected_junction = Some(i);
            }
        }
        for (i, nc) in editor.no_connects.iter().enumerate() {
            if r.contains(nc.pos) {
                editor.selected_no_connects.insert(i);
                editor.selected_no_connect = Some(i);
            }
        }
        for (i, t) in editor.text_items.iter().enumerate() {
            if r.contains(t.pos) {
                editor.selected_text_items.insert(i);
                editor.selected_text_item = Some(i);
            }
        }
        for (i, marker) in editor.erc_markers.iter().enumerate() {
            if r.contains(marker.position) {
                editor.selected_erc_markers.insert(i);
                editor.selected_erc_marker = Some(i);
            }
        }
    }
}
