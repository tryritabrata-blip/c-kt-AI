//! Wire-tool gesture controller: snap-target picking for the click-to-click
//! wire tool (pins, named terminals, junctions, existing copper). This is the
//! gesture-layer half of the wire tool; the click-to-click chain state machine
//! lives on `SchematicEditor` and the routed geometry comes from the core
//! engine (`EditorCore::route_orthogonal`).

use egui::{Pos2, Rect, Vec2};

use super::hit_test::{pick_junction, pick_wire_segment, power_symbol_hit_rect, PIN_HIT_RADIUS};
use crate::canvas::{
    snap_world_pos, symbol_pin_world, BusEntryProj, HierAnchorRef, HierPortProj, Junction,
    NetLabel, PinEndpoint, PowerSymbol, SheetSymbolProj, Sym, Viewport, WireSegment,
};

/// Where the wire tool may start or bend.
#[derive(Debug, Clone, PartialEq)]
pub enum WireSnap {
    Pin(PinEndpoint),
    NamedTerminal {
        world: Pos2,
        net: String,
    },
    /// P4: a sheet-symbol pin (parent-side hierarchy terminal).
    SheetPin {
        world: Pos2,
        anchor: HierAnchorRef,
        net: String,
    },
    /// P4: a hierarchical port (child-side hierarchy terminal).
    Port {
        world: Pos2,
        anchor: HierAnchorRef,
        net: String,
    },
    /// P5: a bus ripper's wire point (taps a bus member).
    BusEntry {
        world: Pos2,
        anchor: HierAnchorRef,
        net: String,
    },
    Junction(Pos2),
    WireEnd {
        world: Pos2,
        segment_index: usize,
        is_end: bool,
    },
    WireInterior {
        world: Pos2,
        segment_index: usize,
    },
}

/// Nearest legal wire attachment at `pointer` (screen space).
pub fn wire_snap_at(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    symbols: &[Sym],
    segments: &[WireSegment],
    junctions: &[Junction],
    labels: &[NetLabel],
    power_symbols: &[PowerSymbol],
    sheet_symbols: &[SheetSymbolProj],
    hier_ports: &[HierPortProj],
    bus_entries: &[BusEntryProj],
    wire_segments_for_pins: &[WireSegment],
) -> Option<WireSnap> {
    if let Some(pin) = pick_pin_at(pointer, origin, viewport, symbols, wire_segments_for_pins) {
        return Some(WireSnap::Pin(pin));
    }
    // P4: sheet-symbol pins and hierarchical ports are hard terminals, picked
    // right after symbol pins and before named-terminal bodies.
    if let Some((world, anchor, net)) = pick_sheet_pin_at(pointer, origin, viewport, sheet_symbols)
    {
        return Some(WireSnap::SheetPin { world, anchor, net });
    }
    if let Some((world, anchor, net)) = pick_port_at(pointer, origin, viewport, hier_ports) {
        return Some(WireSnap::Port { world, anchor, net });
    }
    // P5: bus rippers are hard terminals too — a wire binds to the ripper's wire
    // point via Anchor::BusEntry and joins the tapped member's net.
    if let Some((world, anchor, net)) = pick_bus_entry_at(pointer, origin, viewport, bus_entries) {
        return Some(WireSnap::BusEntry { world, anchor, net });
    }
    if let Some((world, net)) =
        pick_named_terminal_at(pointer, origin, viewport, labels, power_symbols)
    {
        return Some(WireSnap::NamedTerminal { world, net });
    }
    if let Some(i) = pick_junction(pointer, origin, viewport, junctions) {
        return Some(WireSnap::Junction(junctions[i].pos));
    }
    if let Some(i) = pick_wire_segment(pointer, origin, viewport, segments, 12.0) {
        let seg = &segments[i];
        let a = viewport.world_to_screen(origin, seg.start);
        let b = viewport.world_to_screen(origin, seg.end);
        let da = pointer.distance(a);
        let db = pointer.distance(b);
        if da <= 14.0 || db <= 14.0 {
            let (world, is_end) = if da <= db {
                (seg.start, false)
            } else {
                (seg.end, true)
            };
            return Some(WireSnap::WireEnd {
                world,
                segment_index: i,
                is_end,
            });
        }
        let pointer_world = viewport.screen_to_world(origin, pointer);
        return Some(WireSnap::WireInterior {
            world: nearest_point_on_wire(seg, pointer_world),
            segment_index: i,
        });
    }
    None
}

fn nearest_point_on_wire(seg: &WireSegment, point: Pos2) -> Pos2 {
    let min_x = seg.start.x.min(seg.end.x);
    let max_x = seg.start.x.max(seg.end.x);
    let min_y = seg.start.y.min(seg.end.y);
    let max_y = seg.start.y.max(seg.end.y);
    if (seg.start.x - seg.end.x).abs() <= 0.5 {
        snap_world_pos(Pos2::new(seg.start.x, point.y.clamp(min_y, max_y)))
    } else if (seg.start.y - seg.end.y).abs() <= 0.5 {
        snap_world_pos(Pos2::new(point.x.clamp(min_x, max_x), seg.start.y))
    } else {
        snap_world_pos(point)
    }
}

/// P4: nearest sheet-symbol pin connection point within the pin hit radius.
fn pick_sheet_pin_at(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    sheet_symbols: &[SheetSymbolProj],
) -> Option<(Pos2, HierAnchorRef, String)> {
    let mut best: Option<(Pos2, HierAnchorRef, String, f32)> = None;
    for ss in sheet_symbols {
        for pin in &ss.pins {
            let world = ss.pin_pos(pin);
            let d = viewport.world_to_screen(origin, world).distance(pointer);
            if d <= PIN_HIT_RADIUS && best.as_ref().is_none_or(|(_, _, _, bd)| d < *bd) {
                best = Some((
                    world,
                    HierAnchorRef::SheetPin {
                        sheet_symbol: ss.id,
                        pin: pin.id,
                    },
                    pin.name.clone(),
                    d,
                ));
            }
        }
    }
    best.map(|(w, a, n, _)| (w, a, n))
}

/// P5: nearest bus-ripper wire point within the pin hit radius.
fn pick_bus_entry_at(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    bus_entries: &[BusEntryProj],
) -> Option<(Pos2, HierAnchorRef, String)> {
    let mut best: Option<(Pos2, HierAnchorRef, String, f32)> = None;
    for entry in bus_entries {
        let d = viewport
            .world_to_screen(origin, entry.wire_point)
            .distance(pointer);
        if d <= PIN_HIT_RADIUS && best.as_ref().is_none_or(|(_, _, _, bd)| d < *bd) {
            best = Some((
                entry.wire_point,
                HierAnchorRef::BusEntry(entry.id),
                entry.member.clone(),
                d,
            ));
        }
    }
    best.map(|(w, a, n, _)| (w, a, n))
}

/// P4: nearest hierarchical-port connection point within the pin hit radius.
fn pick_port_at(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    hier_ports: &[HierPortProj],
) -> Option<(Pos2, HierAnchorRef, String)> {
    let mut best: Option<(Pos2, HierAnchorRef, String, f32)> = None;
    for port in hier_ports {
        let d = viewport.world_to_screen(origin, port.pos).distance(pointer);
        if d <= PIN_HIT_RADIUS && best.as_ref().is_none_or(|(_, _, _, bd)| d < *bd) {
            best = Some((port.pos, HierAnchorRef::Port(port.id), port.name.clone(), d));
        }
    }
    best.map(|(w, a, n, _)| (w, a, n))
}

fn pick_pin_at(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    symbols: &[Sym],
    wire_segments: &[WireSegment],
) -> Option<PinEndpoint> {
    let mut best: Option<(PinEndpoint, f32)> = None;
    for sym in symbols {
        if let Some(pin) =
            super::hit_test::pick_pin_on_symbol(pointer, origin, viewport, sym, wire_segments)
        {
            let pin_world = symbol_pin_world(sym, &pin.pin_name);
            let d = viewport
                .world_to_screen(origin, pin_world)
                .distance(pointer);
            if d <= PIN_HIT_RADIUS && best.as_ref().map(|(_, bd)| d < *bd).unwrap_or(true) {
                best = Some((pin, d));
            }
        }
    }
    best.map(|(p, _)| p)
}

fn pick_named_terminal_at(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    labels: &[NetLabel],
    power_symbols: &[PowerSymbol],
) -> Option<(Pos2, String)> {
    let mut best: Option<(Pos2, String, f32)> = None;

    for label in labels {
        consider_named_terminal_candidate(
            &mut best,
            pointer,
            origin,
            viewport,
            label.pos,
            &label.name,
            Some(PIN_HIT_RADIUS),
        );
    }
    for power in power_symbols {
        consider_named_terminal_candidate(
            &mut best,
            pointer,
            origin,
            viewport,
            power.pos,
            &power.name,
            Some(PIN_HIT_RADIUS),
        );
    }
    if best.is_some() {
        return best.map(|(world, net, _)| (world, net));
    }

    for label in labels {
        let p = viewport.world_to_screen(origin, label.pos);
        if Rect::from_center_size(p, Vec2::new(64.0, 48.0)).contains(pointer) {
            consider_named_terminal_candidate(
                &mut best,
                pointer,
                origin,
                viewport,
                label.pos,
                &label.name,
                None,
            );
        }
    }
    for power in power_symbols {
        let p = viewport.world_to_screen(origin, power.pos);
        if power_symbol_hit_rect(p, &power.name).contains(pointer) {
            consider_named_terminal_candidate(
                &mut best,
                pointer,
                origin,
                viewport,
                power.pos,
                &power.name,
                None,
            );
        }
    }

    best.map(|(world, net, _)| (world, net))
}

fn consider_named_terminal_candidate(
    best: &mut Option<(Pos2, String, f32)>,
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    world: Pos2,
    net: &str,
    max_dist: Option<f32>,
) {
    let distance = viewport.world_to_screen(origin, world).distance(pointer);
    if max_dist.is_some_and(|max| distance > max) {
        return;
    }
    if best
        .as_ref()
        .map(|(_, _, best_distance)| distance < *best_distance)
        .unwrap_or(true)
    {
        *best = Some((world, net.to_string(), distance));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Vec2;

    #[test]
    fn wire_end_snap_marks_start_and_end_correctly() {
        let viewport = Viewport {
            pan: Vec2::ZERO,
            zoom: 1.0,
        };
        let origin = Pos2::ZERO;
        let seg = WireSegment::new(Pos2::new(0.0, 0.0), Pos2::new(80.0, 0.0), "N");
        let segments = vec![seg];

        let start = wire_snap_at(
            Pos2::new(1.0, 0.0),
            origin,
            &viewport,
            &[],
            &segments,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
        );
        assert!(matches!(
            start,
            Some(WireSnap::WireEnd { is_end: false, .. })
        ));

        let end = wire_snap_at(
            Pos2::new(79.0, 0.0),
            origin,
            &viewport,
            &[],
            &segments,
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
        );
        assert!(matches!(end, Some(WireSnap::WireEnd { is_end: true, .. })));
    }

    #[test]
    fn named_terminal_snap_prefers_power_pin_point() {
        let viewport = Viewport {
            pan: Vec2::ZERO,
            zoom: 1.0,
        };
        let origin = Pos2::ZERO;
        let power = vec![PowerSymbol {
            id: uuid::Uuid::new_v4(),
            name: "GND".into(),
            pos: Pos2::new(80.0, 0.0),
        }];

        let snap = wire_snap_at(
            Pos2::new(82.0, 3.0),
            origin,
            &viewport,
            &[],
            &[],
            &[],
            &[],
            &power,
            &[],
            &[],
            &[],
            &[],
        );

        assert!(matches!(
            snap,
            Some(WireSnap::NamedTerminal { world, net })
                if world == Pos2::new(80.0, 0.0) && net == "GND"
        ));
    }

    #[test]
    fn named_terminal_snap_maps_power_body_to_pin_point() {
        let viewport = Viewport {
            pan: Vec2::ZERO,
            zoom: 1.0,
        };
        let origin = Pos2::ZERO;
        let power = vec![PowerSymbol {
            id: uuid::Uuid::new_v4(),
            name: "GND".into(),
            pos: Pos2::new(80.0, 0.0),
        }];

        let snap = wire_snap_at(
            Pos2::new(80.0, 22.0),
            origin,
            &viewport,
            &[],
            &[],
            &[],
            &[],
            &power,
            &[],
            &[],
            &[],
            &[],
        );

        assert!(matches!(
            snap,
            Some(WireSnap::NamedTerminal { world, net })
                if world == Pos2::new(80.0, 0.0) && net == "GND"
        ));
    }

    #[test]
    fn named_terminal_snap_maps_label_body_to_pin_point() {
        let viewport = Viewport {
            pan: Vec2::ZERO,
            zoom: 1.0,
        };
        let origin = Pos2::ZERO;
        let labels = vec![NetLabel {
            id: uuid::Uuid::new_v4(),
            name: "SCL".into(),
            pos: Pos2::new(80.0, 0.0),
            kind: tokito::models::NetLabelKind::Local,
            rotation_deg: 0.0,
        }];

        let snap = wire_snap_at(
            Pos2::new(106.0, 14.0),
            origin,
            &viewport,
            &[],
            &[],
            &[],
            &labels,
            &[],
            &[],
            &[],
            &[],
            &[],
        );

        assert!(matches!(
            snap,
            Some(WireSnap::NamedTerminal { world, net })
                if world == Pos2::new(80.0, 0.0) && net == "SCL"
        ));
    }
}
