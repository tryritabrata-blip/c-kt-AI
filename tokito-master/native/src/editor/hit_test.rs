//! Screen-space picking for symbols, pins, wires, and annotations.

use egui::{Pos2, Rect, Vec2};

use crate::canvas::Viewport;
use crate::canvas::{
    display_pins_for_symbol, symbol_hit_half_extents, symbol_pin_world, HierPortProj, Junction,
    NetLabel, NoConnect, PinEndpoint, PowerSymbol, SheetSymbolProj, Sym, TextItem, WireSegment,
};
use crate::util;

/// Pin hit radius in screen pixels.
pub const PIN_HIT_RADIUS: f32 = 12.0;

pub struct HoverState {
    pub symbol: Option<String>,
    pub pin: Option<PinEndpoint>,
}

pub fn hover_at(
    pointer: Pos2,
    canvas_rect: Rect,
    origin: Pos2,
    viewport: &Viewport,
    symbols: &[Sym],
    segments: &[WireSegment],
) -> HoverState {
    if !canvas_rect.contains(pointer) {
        return HoverState {
            symbol: None,
            pin: None,
        };
    }

    let mut symbol = None;
    let mut pin = None;

    for s in symbols {
        let center = viewport.world_to_screen(origin, s.pos);
        let z = viewport.zoom;
        let (hx, hy) = symbol_hit_half_extents(s);
        let size = Vec2::new(hx * 2.0 * z, hy * 2.0 * z);
        let r = Rect::from_center_size(center, size);
        if !r.contains(pointer) {
            continue;
        }
        pin = pick_pin_on_symbol(pointer, origin, viewport, s, segments);
        if pin.is_some() {
            symbol = Some(s.ref_des.clone());
            break;
        }
        symbol = Some(s.ref_des.clone());
    }

    if pin.is_none() {
        for s in symbols {
            if let Some(p) = pick_pin_on_symbol(pointer, origin, viewport, s, segments) {
                symbol = Some(s.ref_des.clone());
                pin = Some(p);
                break;
            }
        }
    }

    HoverState { symbol, pin }
}

pub fn pick_pin_on_symbol(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    sym: &Sym,
    segments: &[WireSegment],
) -> Option<PinEndpoint> {
    let mut best: Option<(PinEndpoint, f32)> = None;
    for pin_name in display_pins_for_symbol(sym, segments) {
        let pin_world = symbol_pin_world(sym, &pin_name);
        let pin_screen = viewport.world_to_screen(origin, pin_world);
        let d = pin_screen.distance(pointer);
        if d <= PIN_HIT_RADIUS && best.as_ref().map(|(_, bd)| d < *bd).unwrap_or(true) {
            best = Some((PinEndpoint::of(sym, pin_name), d));
        }
    }
    best.map(|(pin, _)| pin)
}

pub fn pick_wire_segment(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    segments: &[WireSegment],
    threshold: f32,
) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, seg) in segments.iter().enumerate() {
        let a = viewport.world_to_screen(origin, seg.start);
        let b = viewport.world_to_screen(origin, seg.end);
        let d = util::dist_point_to_segment_px(pointer, a, b);
        if d < threshold && best.as_ref().map(|(_, bd)| d < *bd).unwrap_or(true) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

pub fn pick_net_label(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    labels: &[NetLabel],
) -> Option<usize> {
    for (i, label) in labels.iter().enumerate() {
        let p = viewport.world_to_screen(origin, label.pos);
        let hw = 32.0_f32;
        let hh = 24.0_f32;
        let rect = Rect::from_center_size(p, Vec2::new(hw * 2.0, hh * 2.0));
        if rect.contains(pointer) {
            return Some(i);
        }
    }
    None
}

pub fn pick_junction(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    junctions: &[Junction],
) -> Option<usize> {
    for (i, j) in junctions.iter().enumerate() {
        let p = viewport.world_to_screen(origin, j.pos);
        if p.distance(pointer) <= 10.0 {
            return Some(i);
        }
    }
    None
}

pub fn pick_no_connect(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    items: &[NoConnect],
) -> Option<usize> {
    for (i, nc) in items.iter().enumerate() {
        let p = viewport.world_to_screen(origin, nc.pos);
        if p.distance(pointer) <= 10.0 {
            return Some(i);
        }
    }
    None
}

pub fn pick_power_symbol(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    items: &[PowerSymbol],
) -> Option<usize> {
    for (i, pwr) in items.iter().enumerate() {
        if power_symbol_hit_rect(viewport.world_to_screen(origin, pwr.pos), &pwr.name)
            .contains(pointer)
        {
            return Some(i);
        }
    }
    None
}

/// P4: pick a sheet symbol by its body rectangle (topmost first).
pub fn pick_sheet_symbol(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    items: &[SheetSymbolProj],
) -> Option<usize> {
    for (i, ss) in items.iter().enumerate().rev() {
        let rect = Rect::from_two_pos(
            viewport.world_to_screen(origin, ss.pos + ss.body_min),
            viewport.world_to_screen(origin, ss.pos + ss.body_max),
        );
        if rect.expand(2.0).contains(pointer) {
            return Some(i);
        }
    }
    None
}

/// P4: pick a hierarchical port near its connection point.
pub fn pick_hier_port(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    items: &[HierPortProj],
) -> Option<usize> {
    for (i, port) in items.iter().enumerate().rev() {
        let p = viewport.world_to_screen(origin, port.pos);
        // The flag body extends ~26px along the orientation; a generous box picks
        // both the connection point and the flag/name.
        if Rect::from_center_size(p, Vec2::new(64.0, 32.0)).contains(pointer) {
            return Some(i);
        }
    }
    None
}

pub fn power_symbol_hit_rect(anchor: Pos2, name: &str) -> Rect {
    let lower = name.trim().to_ascii_lowercase();
    let is_ground = lower.contains("gnd") || lower == "ground" || lower == "vss";
    let center_y = if is_ground { 18.0 } else { -18.0 };
    Rect::from_center_size(anchor + Vec2::new(0.0, center_y), Vec2::new(56.0, 56.0))
}

/// P5 buses: nearest bus path whose any edge is within pick distance, and the
/// world point on that edge (used to place a ripper).
pub fn pick_bus_path(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    bus_paths: &[crate::canvas::BusPathProj],
) -> Option<(usize, Pos2)> {
    let mut best: Option<(usize, Pos2, f32)> = None;
    for (i, bus) in bus_paths.iter().enumerate() {
        for edge in &bus.edges {
            let a = viewport.world_to_screen(origin, edge.start);
            let b = viewport.world_to_screen(origin, edge.end);
            let d = util::dist_point_to_segment_px(pointer, a, b);
            if d <= 12.0 && best.as_ref().is_none_or(|(_, _, bd)| d < *bd) {
                let world = nearest_point_on_segment(
                    viewport.screen_to_world(origin, pointer),
                    edge.start,
                    edge.end,
                );
                best = Some((i, world, d));
            }
        }
    }
    best.map(|(i, w, _)| (i, w))
}

/// P5 buses: nearest bus ripper (by its wire point) within pick distance.
pub fn pick_bus_entry(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    bus_entries: &[crate::canvas::BusEntryProj],
) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, entry) in bus_entries.iter().enumerate() {
        let bus_pt = viewport.world_to_screen(origin, entry.bus_point);
        let wire_pt = viewport.world_to_screen(origin, entry.wire_point);
        let d = util::dist_point_to_segment_px(pointer, bus_pt, wire_pt);
        if d <= 12.0 && best.as_ref().is_none_or(|(_, bd)| d < *bd) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

/// Clamp `point` to the orthogonal segment `a`-`b` (world space).
fn nearest_point_on_segment(point: Pos2, a: Pos2, b: Pos2) -> Pos2 {
    if (a.x - b.x).abs() <= 0.5 {
        Pos2::new(a.x, point.y.clamp(a.y.min(b.y), a.y.max(b.y)))
    } else if (a.y - b.y).abs() <= 0.5 {
        Pos2::new(point.x.clamp(a.x.min(b.x), a.x.max(b.x)), a.y)
    } else {
        point
    }
}

pub fn pick_text_item(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    items: &[TextItem],
) -> Option<usize> {
    for (i, text) in items.iter().enumerate() {
        let p = viewport.world_to_screen(origin, text.pos);
        let width = (text.text.len() as f32 * 8.0).max(36.0);
        if Rect::from_min_size(p, Vec2::new(width, 22.0)).contains(pointer) {
            return Some(i);
        }
    }
    None
}

pub fn pick_erc_marker(
    pointer: Pos2,
    origin: Pos2,
    viewport: &Viewport,
    markers: &[super::ErcMarkerOnCanvas],
) -> Option<usize> {
    for (i, m) in markers.iter().enumerate() {
        let p = viewport.world_to_screen(origin, m.position);
        if Rect::from_center_size(p, Vec2::new(24.0, 24.0)).contains(pointer) {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_symbol_hit_rect_tracks_ground_and_supply_geometry() {
        let anchor = Pos2::ZERO;
        assert!(power_symbol_hit_rect(anchor, "GND").contains(Pos2::new(0.0, 18.0)));
        assert!(!power_symbol_hit_rect(anchor, "GND").contains(Pos2::new(0.0, -42.0)));

        assert!(power_symbol_hit_rect(anchor, "VCC").contains(Pos2::new(0.0, -18.0)));
        assert!(!power_symbol_hit_rect(anchor, "VCC").contains(Pos2::new(0.0, 42.0)));
    }
}
