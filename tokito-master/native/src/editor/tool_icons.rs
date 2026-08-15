//! Hand-drawn schematic glyphs for the CAD tool rail.
//!
//! These aren't Phosphor glyphs — they're schematic-specific symbols
//! (wire bend, GND triangle, net label, junction dot, …) drawn with raw
//! egui [`Painter`] calls. The shared [`tokito_ui::components::cad_tool_button`]
//! takes a paint closure; [`paint`] is the closure for any [`ToolIcon`].
//!
//! Typical use:
//!
//! ```ignore
//! use tokito_ui::components as c;
//! use crate::editor::tool_icons::{paint, ToolIcon};
//!
//! c::cad_tool_button(ui, &t, 38.0, selected, "Wire", |p, r, ink| {
//!     paint(p, r, ToolIcon::Wire, ink)
//! });
//! ```

use egui::{Painter, Pos2, Rect, Stroke, Vec2};

/// Which schematic glyph to paint.
///
/// One variant per CAD tool / view control in the editor's left rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolIcon {
    Select,
    Place,
    Wire,
    NetLabel,
    SheetPort,
    Power,
    Junction,
    NoConnect,
    Bus,
    Text,
    Pan,
    Focus,
    ZoomFit,
    Grid,
    Snap,
}

/// Paint a [`ToolIcon`] centred inside `rect`, in colour `ink`.
///
/// Glyph geometry is drawn at 80% of the 24-unit design grid so the icons
/// keep breathing room inside the rail while the button hit target stays
/// stable.
pub fn paint(painter: &Painter, rect: Rect, icon: ToolIcon, ink: egui::Color32) {
    const TOOL_ICON_SCALE: f32 = 0.8;

    let c = rect.center();
    let s = rect.width().min(rect.height()) / 24.0 * TOOL_ICON_SCALE;
    let p = |x: f32, y: f32| Pos2::new(c.x + x * s, c.y + y * s);
    let r = |value: f32| value * TOOL_ICON_SCALE;
    let stroke = Stroke::new(r(1.65), ink);

    match icon {
        ToolIcon::Place => {
            painter.rect_stroke(
                Rect::from_center_size(c, egui::vec2(14.0, 10.0) * s),
                0.0,
                stroke,
            );
            painter.line_segment([p(0.0, -10.0), p(0.0, 2.0)], stroke);
            painter.line_segment([p(-5.0, -3.0), p(5.0, -3.0)], stroke);
        }
        ToolIcon::Select => {
            painter.line_segment([p(-6.0, -8.0), p(-2.0, 8.0)], stroke);
            painter.line_segment([p(-6.0, -8.0), p(6.0, 1.0)], stroke);
            painter.line_segment([p(-2.0, 8.0), p(1.0, 3.0)], stroke);
            painter.line_segment([p(1.0, 3.0), p(6.0, 1.0)], stroke);
        }
        ToolIcon::Wire => {
            painter.line_segment([p(-8.0, 5.0), p(-2.0, 5.0)], stroke);
            painter.line_segment([p(-2.0, 5.0), p(-2.0, -5.0)], stroke);
            painter.line_segment([p(-2.0, -5.0), p(8.0, -5.0)], stroke);
            painter.circle_filled(p(-8.0, 5.0), r(2.2), ink);
            painter.circle_filled(p(8.0, -5.0), r(2.2), ink);
        }
        ToolIcon::NetLabel => {
            let pts = [
                p(-8.0, -5.0),
                p(2.0, -5.0),
                p(8.0, 0.0),
                p(2.0, 5.0),
                p(-8.0, 5.0),
            ];
            for pair in pts.windows(2) {
                painter.line_segment([pair[0], pair[1]], stroke);
            }
            painter.line_segment([pts[4], pts[0]], stroke);
            painter.line_segment([p(-5.0, 2.0), p(-5.0, -2.0)], stroke);
            painter.line_segment([p(-5.0, -2.0), p(-1.0, 2.0)], stroke);
            painter.line_segment([p(-1.0, 2.0), p(-1.0, -2.0)], stroke);
        }
        ToolIcon::SheetPort => {
            let pts = [
                p(-9.0, -6.0),
                p(5.0, -6.0),
                p(9.0, 0.0),
                p(5.0, 6.0),
                p(-9.0, 6.0),
            ];
            for pair in pts.windows(2) {
                painter.line_segment([pair[0], pair[1]], stroke);
            }
            painter.line_segment([pts[4], pts[0]], stroke);
            painter.line_segment([p(-6.0, 0.0), p(3.0, 0.0)], stroke);
            painter.line_segment([p(-3.0, -3.0), p(-3.0, 3.0)], stroke);
            painter.line_segment([p(1.0, -3.0), p(1.0, 3.0)], stroke);
        }
        ToolIcon::Junction => {
            painter.line_segment([p(-8.0, 0.0), p(8.0, 0.0)], stroke);
            painter.line_segment([p(0.0, -8.0), p(0.0, 8.0)], stroke);
            painter.circle_filled(c, r(4.0), ink);
        }
        ToolIcon::Power => {
            painter.line_segment([p(0.0, 9.0), p(0.0, -5.0)], stroke);
            painter.line_segment([p(-7.0, -5.0), p(7.0, -5.0)], stroke);
            painter.line_segment([p(-5.0, -9.0), p(0.0, -5.0)], stroke);
            painter.line_segment([p(5.0, -9.0), p(0.0, -5.0)], stroke);
        }
        ToolIcon::NoConnect => {
            painter.line_segment([p(-7.0, -7.0), p(7.0, 7.0)], stroke);
            painter.line_segment([p(-7.0, 7.0), p(7.0, -7.0)], stroke);
            painter.line_segment([p(-10.0, 0.0), p(-5.0, 0.0)], stroke);
        }
        ToolIcon::Bus => {
            painter.line_segment([p(-9.0, 7.0), p(9.0, -7.0)], Stroke::new(r(3.0), ink));
            painter.line_segment([p(-9.0, -2.0), p(-2.0, -2.0)], stroke);
            painter.line_segment([p(2.0, 2.0), p(9.0, 2.0)], stroke);
        }
        ToolIcon::Text => {
            painter.line_segment([p(-8.0, -7.0), p(8.0, -7.0)], stroke);
            painter.line_segment([p(0.0, -7.0), p(0.0, 8.0)], stroke);
            painter.line_segment([p(-4.0, 8.0), p(4.0, 8.0)], stroke);
        }
        ToolIcon::Pan => {
            painter.circle_stroke(c, r(6.5), stroke);
            painter.line_segment([p(0.0, -10.0), p(0.0, 10.0)], stroke);
            painter.line_segment([p(-10.0, 0.0), p(10.0, 0.0)], stroke);
        }
        ToolIcon::Focus => {
            painter.line_segment([p(-9.0, -4.0), p(-9.0, -9.0)], stroke);
            painter.line_segment([p(-9.0, -9.0), p(-4.0, -9.0)], stroke);
            painter.line_segment([p(9.0, -4.0), p(9.0, -9.0)], stroke);
            painter.line_segment([p(9.0, -9.0), p(4.0, -9.0)], stroke);
            painter.line_segment([p(-9.0, 4.0), p(-9.0, 9.0)], stroke);
            painter.line_segment([p(-9.0, 9.0), p(-4.0, 9.0)], stroke);
            painter.line_segment([p(9.0, 4.0), p(9.0, 9.0)], stroke);
            painter.line_segment([p(9.0, 9.0), p(4.0, 9.0)], stroke);
        }
        ToolIcon::ZoomFit => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::new(15.0 * s, 12.0 * s)),
                r(1.0),
                stroke,
            );
            painter.line_segment([p(-10.0, -8.0), p(-5.0, -8.0)], stroke);
            painter.line_segment([p(-10.0, -8.0), p(-10.0, -3.0)], stroke);
            painter.line_segment([p(10.0, 8.0), p(5.0, 8.0)], stroke);
            painter.line_segment([p(10.0, 8.0), p(10.0, 3.0)], stroke);
        }
        ToolIcon::Grid => {
            for x in [-6.0, 0.0, 6.0] {
                painter.line_segment([p(x, -8.0), p(x, 8.0)], stroke);
            }
            for y in [-6.0, 0.0, 6.0] {
                painter.line_segment([p(-8.0, y), p(8.0, y)], stroke);
            }
        }
        ToolIcon::Snap => {
            painter.circle_stroke(c, r(7.0), stroke);
            painter.line_segment([p(-8.0, 0.0), p(8.0, 0.0)], stroke);
            painter.line_segment([p(0.0, -8.0), p(0.0, 8.0)], stroke);
            painter.circle_filled(c, r(2.5), ink);
        }
    }
}
