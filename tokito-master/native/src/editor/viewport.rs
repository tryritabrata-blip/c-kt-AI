//! Pan/zoom viewport and fit-to-content.

use egui::{Pos2, Rect, Vec2};

use super::geometry::{content_bounds, FIT_PADDING};
use crate::canvas::{CanvasSnapshot, Viewport};

const MIN_ZOOM: f32 = 0.04;
const MAX_ZOOM: f32 = 4.0;
/// Minimum framed world extent (~12 grid cells at 40 world units/cell) so a
/// point-like ERC target is shown with surrounding context, not zoomed to a dot.
const FRAME_MIN_WORLD: f32 = 480.0;
/// Cap the frame zoom so a small offending item lands at a comfortable scale
/// rather than filling the viewport.
const FRAME_MAX_ZOOM: f32 = 1.5;

impl Viewport {
    /// Fit schematic content and the active sheet into `view_rect` (screen space).
    pub fn fit_content(
        &mut self,
        view_rect: Rect,
        origin: Pos2,
        snap: &CanvasSnapshot,
        empty_bounds: Rect,
    ) {
        let bounds = content_bounds(snap)
            .map(|content| content.union(empty_bounds))
            .unwrap_or(empty_bounds);
        let w = bounds.width().max(80.0);
        let h = bounds.height().max(80.0);
        let margin = FIT_PADDING * 0.5;
        let zw = (view_rect.width() - margin * 2.0) / w;
        let zh = (view_rect.height() - margin * 2.0) / h;
        self.zoom = zw.min(zh).clamp(MIN_ZOOM, MAX_ZOOM);

        let center_world = bounds.center();
        let target_screen = view_rect.center();
        self.pan = target_screen - origin - center_world.to_vec2() * self.zoom;
    }

    /// Center and zoom on a specific world-space `target` rect at a legible
    /// scale — used to frame a single ERC violation rather than the whole sheet.
    /// A point-like target (a pin, a junction) is padded to a minimum extent so
    /// it lands in context instead of zooming to infinity, and the zoom is
    /// capped so a small object never fills the whole viewport.
    pub fn frame_rect(&mut self, view_rect: Rect, origin: Pos2, target: Rect) {
        let w = target.width().max(FRAME_MIN_WORLD);
        let h = target.height().max(FRAME_MIN_WORLD);
        let margin = FIT_PADDING * 0.5;
        let zw = (view_rect.width() - margin * 2.0) / w;
        let zh = (view_rect.height() - margin * 2.0) / h;
        self.zoom = zw.min(zh).clamp(MIN_ZOOM, FRAME_MAX_ZOOM);

        let center_world = target.center();
        let target_screen = view_rect.center();
        self.pan = target_screen - origin - center_world.to_vec2() * self.zoom;
    }

    pub fn zoom_at_pointer(&mut self, origin: Pos2, pointer: Pos2, scroll_delta_y: f32) {
        if scroll_delta_y.abs() <= f32::EPSILON {
            return;
        }
        let before = self.screen_to_world(origin, pointer);
        self.zoom = (self.zoom * (1.0 + scroll_delta_y * 0.0015)).clamp(MIN_ZOOM, MAX_ZOOM);
        let after = self.world_to_screen(origin, before);
        self.pan += pointer - after;
    }

    pub fn pan_by(&mut self, delta: Vec2) {
        self.pan += delta;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_snapshot() -> CanvasSnapshot {
        CanvasSnapshot {
            symbols: vec![],
            wire_segments: vec![],
            net_labels: vec![],
            junctions: vec![],
            no_connects: vec![],
            power_symbols: vec![],
            text_items: vec![],
            bus_paths: vec![],
            bus_entries: vec![],
            sheet_symbols: vec![],
            hier_ports: vec![],
        }
    }

    #[test]
    fn frame_rect_centers_and_zooms_into_a_small_target() {
        let mut viewport = Viewport::default();
        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        // A point-like target far from the origin (a pin/junction ERC hit).
        let target = Rect::from_center_size(Pos2::new(4000.0, 3000.0), Vec2::splat(1.0));
        viewport.frame_rect(view_rect, Pos2::ZERO, target);

        // Zoomed in well past a whole-sheet fit, but capped (not infinite).
        assert!(
            viewport.zoom > 0.5,
            "framing a small item zooms in, got {}",
            viewport.zoom
        );
        assert!(
            viewport.zoom <= 1.5 + 1e-3,
            "frame zoom is capped, got {}",
            viewport.zoom
        );

        // The target's world center lands at the view center.
        let center = viewport.world_to_screen(Pos2::ZERO, Pos2::new(4000.0, 3000.0));
        assert!(
            (center - view_rect.center()).length() < 1.0,
            "target is centered"
        );
    }

    #[test]
    fn fit_content_can_zoom_out_to_a4_sheet_scale() {
        let mut viewport = Viewport::default();
        let view_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        viewport.fit_content(
            view_rect,
            Pos2::ZERO,
            &empty_snapshot(),
            crate::canvas::sheet_bounds_world(),
        );

        assert!(
            viewport.zoom < 0.2,
            "A4 page fit needs to zoom below old floor, got {}",
            viewport.zoom
        );
    }
}
