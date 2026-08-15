//! egui painting for the schematic canvas.

use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2};

use super::hit_test::PIN_HIT_RADIUS;
use super::state::{PartCache, SchematicEditor};
use super::tools::CanvasTool;
use crate::base_symbols::BaseSymbolLibrary;
use crate::canvas::{display_pins_for_symbol, symbol_hit_half_extents, symbol_pin_world};
use crate::symbols_draw;

pub struct RenderCtx<'a> {
    pub editor: &'a SchematicEditor,
    pub origin: Pos2,
    pub view_rect: Rect,
    pub part_cache: PartCache<'a>,
    pub symbol_lib: Option<&'a BaseSymbolLibrary>,
    pub tokens: &'a tokito_ui::Tokens,
}

pub fn paint_grid(
    painter: &Painter,
    rect: Rect,
    editor: &SchematicEditor,
    tokens: &tokito_ui::Tokens,
) {
    if !editor.show_grid {
        return;
    }
    let grid = crate::canvas::GRID_PX * editor.viewport.zoom;
    let grid_color = tokens.canvas_grid_minor;
    let major_grid_color = tokens.canvas_grid_major;
    let grid_multiple = visible_grid_multiple(grid);
    let world_step = crate::canvas::GRID_PX * grid_multiple as f32;

    let sheet = editor.active_sheet_bounds_world();
    let tl = editor.viewport.world_to_screen(rect.min, sheet.min);
    let br = editor.viewport.world_to_screen(rect.min, sheet.max);
    let sheet_screen = Rect::from_min_max(tl, br).intersect(rect);
    if !sheet_screen.is_positive() {
        return;
    }

    let min_ix = (sheet.min.x / world_step).ceil() as i32;
    let max_ix = (sheet.max.x / world_step).floor() as i32;
    for ix in min_ix..=max_ix {
        let world_x = ix as f32 * world_step;
        let x = editor
            .viewport
            .world_to_screen(rect.min, Pos2::new(world_x, 0.0))
            .x;
        if x < sheet_screen.min.x || x > sheet_screen.max.x {
            continue;
        }
        let color = if ix.rem_euclid(5) == 0 {
            major_grid_color
        } else {
            grid_color
        };
        painter.line_segment(
            [
                Pos2::new(x, sheet_screen.min.y),
                Pos2::new(x, sheet_screen.max.y),
            ],
            Stroke::new(1.0, color),
        );
    }

    let min_iy = (sheet.min.y / world_step).ceil() as i32;
    let max_iy = (sheet.max.y / world_step).floor() as i32;
    for iy in min_iy..=max_iy {
        let world_y = iy as f32 * world_step;
        let y = editor
            .viewport
            .world_to_screen(rect.min, Pos2::new(0.0, world_y))
            .y;
        if y < sheet_screen.min.y || y > sheet_screen.max.y {
            continue;
        }
        let color = if iy.rem_euclid(5) == 0 {
            major_grid_color
        } else {
            grid_color
        };
        painter.line_segment(
            [
                Pos2::new(sheet_screen.min.x, y),
                Pos2::new(sheet_screen.max.x, y),
            ],
            Stroke::new(1.0, color),
        );
    }
}

fn visible_grid_multiple(screen_grid: f32) -> i32 {
    const MIN_SCREEN_STEP: f32 = 8.0;
    const MULTIPLES: [i32; 8] = [1, 2, 5, 10, 20, 50, 100, 200];
    MULTIPLES
        .into_iter()
        .find(|m| screen_grid * *m as f32 >= MIN_SCREEN_STEP)
        .unwrap_or(200)
}

pub fn paint_sheet_frame(painter: &Painter, ctx: &RenderCtx<'_>) {
    let vp = &ctx.editor.viewport;
    let origin = ctx.origin;
    let frame = ctx.editor.active_sheet_bounds_world();
    let stroke = Stroke::new(1.0, ctx.tokens.canvas_frame);
    let tl = vp.world_to_screen(origin, frame.min);
    let br = vp.world_to_screen(origin, frame.max);
    let sr = egui::Rect::from_min_max(tl, br);
    painter.rect_stroke(sr, 0.0, stroke);
    let sheet = ctx
        .editor
        .sheets
        .iter()
        .find(|s| s.id == ctx.editor.active_sheet_id);
    painter.text(
        sr.left_top() + Vec2::new(8.0, 6.0),
        egui::Align2::LEFT_TOP,
        sheet.map(|s| s.name.as_str()).unwrap_or("Sheet"),
        egui::FontId::proportional(12.0),
        ctx.tokens.text_3,
    );
    if let Some(sheet) = sheet {
        paint_title_block(painter, ctx, sheet, frame);
    }
}

fn paint_title_block(
    painter: &Painter,
    ctx: &RenderCtx<'_>,
    sheet: &super::state::SheetInfo,
    sheet_world: Rect,
) {
    let Some(block_world) = title_block_world_rect(sheet_world) else {
        return;
    };
    let rect = world_rect_to_screen(ctx, block_world);
    if rect.width() < 120.0 || rect.height() < 48.0 {
        return;
    }

    painter.rect_filled(rect, 0.0, ctx.tokens.canvas_bg.gamma_multiply(0.92));
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, ctx.tokens.canvas_frame));
    let rows = 5;
    let row_h = rect.height() / rows as f32;
    for i in 1..rows {
        let y = rect.min.y + row_h * i as f32;
        painter.line_segment(
            [Pos2::new(rect.min.x, y), Pos2::new(rect.max.x, y)],
            Stroke::new(1.0, ctx.tokens.canvas_frame),
        );
    }
    let label_w = (rect.width() * 0.22).clamp(54.0, 82.0);
    painter.line_segment(
        [
            Pos2::new(rect.min.x + label_w, rect.min.y + row_h),
            Pos2::new(rect.min.x + label_w, rect.max.y),
        ],
        Stroke::new(1.0, ctx.tokens.canvas_frame),
    );

    let title = title_field(sheet, "title").unwrap_or(sheet.name.as_str());
    let title_font = egui::FontId::proportional((row_h * 0.68).clamp(8.0, 13.0));
    let value_font = egui::FontId::proportional((row_h * 0.6).clamp(7.0, 11.0));
    draw_title_row(painter, ctx, rect, row_h, label_w, 0, "", title, title_font);
    draw_title_row(
        painter,
        ctx,
        rect,
        row_h,
        label_w,
        1,
        "Sheet",
        &sheet.name,
        value_font.clone(),
    );
    draw_title_row(
        painter,
        ctx,
        rect,
        row_h,
        label_w,
        2,
        "Company",
        title_field(sheet, "company").unwrap_or(""),
        value_font.clone(),
    );
    draw_title_row(
        painter,
        ctx,
        rect,
        row_h,
        label_w,
        3,
        "Rev",
        title_field(sheet, "rev").unwrap_or(""),
        value_font.clone(),
    );
    draw_title_row(
        painter,
        ctx,
        rect,
        row_h,
        label_w,
        4,
        "Date",
        title_field(sheet, "date").unwrap_or(""),
        value_font,
    );
}

fn title_block_world_rect(sheet_world: Rect) -> Option<Rect> {
    if !sheet_world.is_positive() {
        return None;
    }

    let page_w = sheet_world.width();
    let page_h = sheet_world.height();
    let margin =
        (page_w.min(page_h) * 0.012).clamp(crate::canvas::GRID_PX, crate::canvas::GRID_PX * 3.0);
    let max_w = (page_w - margin * 2.0).max(crate::canvas::GRID_PX * 4.0);
    let max_h = (page_h - margin * 2.0).max(crate::canvas::GRID_PX * 3.0);
    let min_w = (page_w * 0.25).min(max_w);
    let min_h = (crate::canvas::GRID_PX * 7.0).min(max_h);
    let block_w = (page_w * 0.42).min(max_w).max(min_w);
    let block_h = (page_h * 0.16).min(max_h).max(min_h);
    Some(Rect::from_min_max(
        Pos2::new(
            sheet_world.max.x - margin - block_w,
            sheet_world.max.y - margin - block_h,
        ),
        Pos2::new(sheet_world.max.x - margin, sheet_world.max.y - margin),
    ))
}

fn world_rect_to_screen(ctx: &RenderCtx<'_>, world: Rect) -> Rect {
    Rect::from_min_max(
        ctx.editor.viewport.world_to_screen(ctx.origin, world.min),
        ctx.editor.viewport.world_to_screen(ctx.origin, world.max),
    )
}

fn draw_title_row(
    painter: &Painter,
    ctx: &RenderCtx<'_>,
    rect: Rect,
    row_h: f32,
    label_w: f32,
    row: usize,
    label: &str,
    value: &str,
    value_font: egui::FontId,
) {
    let y = rect.min.y + row_h * row as f32;
    if !label.is_empty() {
        painter.text(
            Pos2::new(rect.min.x + 6.0, y + row_h / 2.0),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional((row_h * 0.55).clamp(7.0, 10.0)),
            ctx.tokens.text_3,
        );
    }
    let x = if label.is_empty() {
        rect.min.x + 6.0
    } else {
        rect.min.x + label_w + 6.0
    };
    painter.text(
        Pos2::new(x, y + row_h / 2.0),
        egui::Align2::LEFT_CENTER,
        value,
        value_font,
        ctx.tokens.text_2,
    );
}

fn title_field<'a>(sheet: &'a super::state::SheetInfo, key: &str) -> Option<&'a str> {
    sheet
        .title_block
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
}

pub fn paint_box_select(painter: &Painter, ctx: &RenderCtx<'_>) {
    let Some(a) = ctx.editor.box_select_start else {
        return;
    };
    let b = ctx.editor.box_select_current.unwrap_or(a);
    let vp = &ctx.editor.viewport;
    let origin = ctx.origin;
    let sa = vp.world_to_screen(origin, a);
    let sb = vp.world_to_screen(origin, b);
    let r = egui::Rect::from_two_pos(sa, sb);
    let fill = ctx.tokens.accent_soft;
    painter.rect_filled(r, 0.0, fill);
    painter.rect_stroke(r, 0.0, Stroke::new(1.0, ctx.tokens.accent));
}

/// docs/AI_ROADMAP.md §B — paint the staged-suggestion ghost overlay. The
/// chat surface sets `editor.ghost_overlay` whenever the user hovers a row
/// on a [`tokito_ui::components::suggestion_card`]; this draws a translucent
/// rectangle + label at the affected world position so the user can see
/// "this op will touch *that* part of the canvas" without leaving the
/// chat. Full dashed-glyph ghost rendering for Add/Move is a follow-up.
pub fn paint_ghost_overlay(painter: &Painter, ctx: &RenderCtx<'_>) {
    use crate::editor::state::GhostKind;
    let Some(g) = ctx.editor.ghost_overlay.as_ref() else {
        return;
    };
    let vp = &ctx.editor.viewport;
    let origin = ctx.origin;
    let p = vp.world_to_screen(origin, g.world_pos);
    let color = match g.kind {
        GhostKind::Add => egui::Color32::from_rgb(120, 200, 130),
        GhostKind::Remove => egui::Color32::from_rgb(235, 110, 110),
        GhostKind::Modify => egui::Color32::from_rgb(235, 200, 90),
        GhostKind::Net => egui::Color32::from_rgb(140, 180, 235),
    };
    let half = 28.0;
    let rect = egui::Rect::from_center_size(p, egui::Vec2::splat(half * 2.0));
    let fill = egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 40);
    painter.rect_filled(rect, 4.0, fill);
    painter.rect_stroke(rect, 4.0, Stroke::new(1.5, color));
    painter.text(
        p + Vec2::new(half + 6.0, 0.0),
        egui::Align2::LEFT_CENTER,
        util_truncate(&g.label, 64),
        egui::FontId::proportional(12.0),
        color,
    );
}

pub fn paint_erc_markers(painter: &Painter, ctx: &RenderCtx<'_>) {
    let vp = &ctx.editor.viewport;
    let origin = ctx.origin;
    for (i, m) in ctx.editor.erc_markers.iter().enumerate() {
        let p = vp.world_to_screen(origin, m.position);
        let selected = ctx.editor.selected_erc_markers.contains(&i)
            || ctx.editor.selected_erc_marker == Some(i);
        let color = match m.severity.as_str() {
            "error" => egui::Color32::from_rgb(235, 90, 90),
            "warning" => egui::Color32::from_rgb(235, 165, 72),
            _ => egui::Color32::from_rgb(140, 180, 220),
        };
        // Subtle marker: small dot, soft outline. Selection just pulses
        // the size — no giant inline label sprawling across the canvas
        // (the ERC card + tooltip already carry the message text).
        let r = if selected { 5.5 } else { 4.0 };
        painter.circle_filled(p, r, color);
        painter.circle_stroke(
            p,
            r + 1.0,
            Stroke::new(0.8, egui::Color32::from_black_alpha(120)),
        );
    }
}

fn util_truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

fn paint_annotation_terminal_dot(
    painter: &Painter,
    ctx: &RenderCtx<'_>,
    world: Pos2,
    selected: bool,
) {
    let p = ctx.editor.viewport.world_to_screen(ctx.origin, world);
    let t = ctx.tokens;
    let r = crate::canvas::PIN_VIS_RADIUS;
    let fill = if selected { t.selection } else { t.pin_ink };
    painter.circle_filled(p, r + 0.5, t.sym_outline);
    painter.circle_filled(p, r, fill);
    painter.circle_stroke(p, r, Stroke::new(0.85, t.sym_ink));
}

pub fn paint_annotations(painter: &Painter, ctx: &RenderCtx<'_>) {
    paint_sheet_frame(painter, ctx);

    let origin = ctx.origin;
    let vp = &ctx.editor.viewport;
    let highlighted_net = ctx.editor.highlighted_net();
    let highlighted_indices = highlighted_net.as_ref().map(|net| {
        crate::editor::wire_indices_for_net(net, &ctx.editor.wire_segments, &ctx.editor.net_labels)
    });

    for (i, seg) in ctx.editor.wire_segments.iter().enumerate() {
        // Hide copper the drag-preview overlay is currently rubber-banding: the
        // core `preview_move` route for this path is drawn instead (plan §3).
        if ctx.editor.drag_preview_suppressed.contains(&seg.id) {
            continue;
        }
        let net_highlighted = highlighted_indices
            .as_ref()
            .map(|ix| ix.contains(&i))
            .unwrap_or(false)
            || highlighted_net.as_deref() == Some(seg.net.as_str());
        let t = ctx.tokens;
        let stroke = if ctx.editor.selected_segments.contains(&seg.id) {
            Stroke::new(2.8, t.wire_selected)
        } else if net_highlighted {
            Stroke::new(2.2, t.wire_highlight)
        } else {
            Stroke::new(1.6, t.wire)
        };
        painter.line_segment(
            [
                vp.world_to_screen(origin, seg.start),
                vp.world_to_screen(origin, seg.end),
            ],
            stroke,
        );
        if ctx.editor.selected_segment == Some(seg.id) {
            for pt in [seg.start, seg.end] {
                let p = vp.world_to_screen(origin, pt);
                painter.circle_filled(p, 4.5, ctx.tokens.selection);
            }
            let mid = seg.start.lerp(seg.end, 0.5);
            let p = vp.world_to_screen(origin, mid);
            painter.circle_stroke(p, 4.0, Stroke::new(1.2, ctx.tokens.selection));
        }
    }

    for (i, label) in ctx.editor.net_labels.iter().enumerate() {
        let p = vp.world_to_screen(origin, label.pos);
        let t = ctx.tokens;
        let selected =
            ctx.editor.selected_net_labels.contains(&i) || ctx.editor.selected_net_label == Some(i);
        let color = if selected {
            t.selection
        } else if highlighted_net.as_deref() == Some(label.name.as_str()) {
            t.wire_highlight
        } else {
            t.label_ink
        };
        if let Some(lib) = ctx.symbol_lib {
            let sym_key = aux_label_symbol_key(label.kind);
            if lib.contains(sym_key) {
                let ctx_paint = crate::base_symbols::CanvasSymbolPaint {
                    painter: &painter,
                    viewport: &ctx.editor.viewport,
                    origin: ctx.origin,
                    sym_pos: label.pos,
                    rot_deg: label.rotation_deg,
                    mirror: tokito::models::MirrorMode::None,
                    ink: color,
                    outline: color,
                    stroke_px: 1.5,
                    body_fill: ctx.tokens.sym_body_fill,
                    pin_text_ink: ctx.tokens.text_3,
                };
                lib.paint_named_on_canvas(
                    ctx_paint,
                    sym_key,
                    crate::symbols_draw::CompKind::Generic,
                    &[],
                    &Default::default(),
                );
                painter.text(
                    p + Vec2::new(8.0, -6.0),
                    egui::Align2::LEFT_BOTTOM,
                    &label.name,
                    egui::FontId::proportional(11.0),
                    color,
                );
                paint_annotation_terminal_dot(painter, ctx, label.pos, selected);
                continue;
            }
        }
        super::annot_graphics::paint_net_label(
            &painter,
            p,
            &label.name,
            label.kind,
            label.rotation_deg,
            color,
        );
        paint_annotation_terminal_dot(painter, ctx, label.pos, selected);
    }

    for (i, junction) in ctx.editor.junctions.iter().enumerate() {
        let p = vp.world_to_screen(origin, junction.pos);
        let t = ctx.tokens;
        let color = if ctx.editor.selected_junctions.contains(&i)
            || ctx.editor.selected_junction == Some(i)
        {
            t.selection
        } else {
            t.wire_highlight
        };
        painter.circle_filled(p, 4.0, color);
    }

    for (i, nc) in ctx.editor.no_connects.iter().enumerate() {
        let p = vp.world_to_screen(origin, nc.pos);
        let t = ctx.tokens;
        let color = if ctx.editor.selected_no_connects.contains(&i)
            || ctx.editor.selected_no_connect == Some(i)
        {
            t.selection
        } else {
            t.danger
        };
        painter.line_segment(
            [p + Vec2::new(-5.0, -5.0), p + Vec2::new(5.0, 5.0)],
            Stroke::new(1.5, color),
        );
        painter.line_segment(
            [p + Vec2::new(-5.0, 5.0), p + Vec2::new(5.0, -5.0)],
            Stroke::new(1.5, color),
        );
    }

    for (i, pwr) in ctx.editor.power_symbols.iter().enumerate() {
        let p = vp.world_to_screen(origin, pwr.pos);
        let t = ctx.tokens;
        let selected = ctx.editor.selected_power_symbols.contains(&i)
            || ctx.editor.selected_power_symbol == Some(i);
        let color = if selected {
            t.selection
        } else {
            Color32::from_rgb(32, 140, 88)
        };
        if let Some(lib) = ctx.symbol_lib {
            if let Some(sym_key) = aux_power_symbol_key(&pwr.name) {
                if lib.contains(sym_key) {
                    let ctx_paint = crate::base_symbols::CanvasSymbolPaint {
                        painter: &painter,
                        viewport: &ctx.editor.viewport,
                        origin: ctx.origin,
                        sym_pos: pwr.pos,
                        rot_deg: 0.0,
                        mirror: tokito::models::MirrorMode::None,
                        ink: color,
                        outline: color,
                        stroke_px: 1.5,
                        body_fill: ctx.tokens.sym_body_fill,
                        pin_text_ink: ctx.tokens.text_3,
                    };
                    lib.paint_named_on_canvas(
                        ctx_paint,
                        sym_key,
                        crate::symbols_draw::CompKind::Generic,
                        &[],
                        &Default::default(),
                    );
                    painter.text(
                        p + Vec2::new(0.0, -6.0),
                        egui::Align2::CENTER_BOTTOM,
                        &pwr.name,
                        egui::FontId::proportional(11.0),
                        color,
                    );
                    paint_annotation_terminal_dot(painter, ctx, pwr.pos, selected);
                    continue;
                }
            }
        }
        super::annot_graphics::paint_power_by_name(&painter, p, &pwr.name, color);
        paint_annotation_terminal_dot(painter, ctx, pwr.pos, selected);
    }

    // P5 buses: real routed buses draw as a thick indigo (design-language
    // accent_2) polyline; rippers draw a KiCad-style 45° entry stub with the
    // tapped member label.
    {
        let t = ctx.tokens;
        let bus_ink = t.accent_2;
        for (i, bus) in ctx.editor.bus_paths.iter().enumerate() {
            let color = if ctx.editor.selected_bus_paths.contains(&i)
                || ctx.editor.selected_bus_path == Some(i)
            {
                t.selection
            } else {
                bus_ink
            };
            for edge in &bus.edges {
                let a = vp.world_to_screen(origin, edge.start);
                let b = vp.world_to_screen(origin, edge.end);
                painter.line_segment([a, b], Stroke::new(5.5, color));
            }
            // Bus name near the first edge's start.
            if let Some(first) = bus.edges.first() {
                let a = vp.world_to_screen(origin, first.start);
                let b = vp.world_to_screen(origin, first.end);
                painter.text(
                    a.lerp(b, 0.5) + Vec2::new(0.0, -10.0),
                    egui::Align2::CENTER_BOTTOM,
                    &bus.name,
                    egui::FontId::monospace(11.0),
                    color,
                );
            }
        }
        for (i, ripper) in ctx.editor.bus_entries.iter().enumerate() {
            let color = if ctx.editor.selected_bus_entries.contains(&i)
                || ctx.editor.selected_bus_entry == Some(i)
            {
                t.selection
            } else {
                bus_ink
            };
            let bus_pt = vp.world_to_screen(origin, ripper.bus_point);
            let wire_pt = vp.world_to_screen(origin, ripper.wire_point);
            painter.line_segment([bus_pt, wire_pt], Stroke::new(3.0, color));
            painter.circle_filled(wire_pt, 2.5, color);
            painter.text(
                wire_pt + Vec2::new(6.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &ripper.member,
                egui::FontId::monospace(10.0),
                color,
            );
        }
        // In-progress bus-tool chain preview + rubber-band to the cursor.
        if ctx.editor.bus_chain_active() {
            for pair in ctx.editor.bus_chain_points.windows(2) {
                let a = vp.world_to_screen(origin, pair[0]);
                let b = vp.world_to_screen(origin, pair[1]);
                painter.line_segment([a, b], Stroke::new(5.5, bus_ink));
            }
            if let (Some(&last), Some(cursor)) =
                (ctx.editor.bus_chain_points.last(), ctx.editor.cursor_world)
            {
                let a = vp.world_to_screen(origin, last);
                let b = vp.world_to_screen(origin, cursor);
                painter.line_segment([a, b], Stroke::new(2.0, bus_ink.gamma_multiply(0.6)));
            }
        }
    }

    for (i, text) in ctx.editor.text_items.iter().enumerate() {
        let p = vp.world_to_screen(origin, text.pos);
        let t = ctx.tokens;
        let color = if ctx.editor.selected_text_items.contains(&i)
            || ctx.editor.selected_text_item == Some(i)
        {
            t.selection
        } else {
            t.text
        };
        painter.text(
            p,
            egui::Align2::LEFT_TOP,
            &text.text,
            egui::FontId::proportional(13.0),
            color,
        );
    }

    paint_hierarchy(painter, ctx);
    paint_drag_preview(painter, ctx);
}

/// P4 hierarchy: paint parent-side sheet symbols (axis-aligned block + edge pins
/// with direction glyphs) and child-side hierarchical ports (KiCad-style flag).
/// Pure read-only projection painting; colours come from `tokito_ui::Tokens`.
pub fn paint_hierarchy(painter: &Painter, ctx: &RenderCtx<'_>) {
    let origin = ctx.origin;
    let vp = &ctx.editor.viewport;
    let t = ctx.tokens;
    let highlighted_net = ctx.editor.highlighted_net();

    for (i, ss) in ctx.editor.sheet_symbols.iter().enumerate() {
        let selected = ctx.editor.selected_sheet_symbols.contains(&i)
            || ctx.editor.selected_sheet_symbol == Some(i);
        let ink = if selected { t.selection } else { t.sym_ink };
        let body = Rect::from_two_pos(
            vp.world_to_screen(origin, ss.pos + ss.body_min),
            vp.world_to_screen(origin, ss.pos + ss.body_max),
        );
        painter.rect(
            body,
            4.0,
            t.sym_body_fill,
            Stroke::new(if selected { 2.2 } else { 1.6 }, ink),
        );
        // Child sheet name as the block title.
        painter.text(
            body.center_top() + Vec2::new(0.0, 6.0),
            egui::Align2::CENTER_TOP,
            &ss.child_name,
            egui::FontId::proportional(12.0),
            t.label_ink,
        );

        for pin in &ss.pins {
            let pin_world = ss.pin_pos(pin);
            let pin_screen = vp.world_to_screen(origin, pin_world);
            // Outward direction (away from the body) in screen space.
            let outward = match pin.side {
                tokito::models::SheetPinSide::Left => Vec2::new(-1.0, 0.0),
                tokito::models::SheetPinSide::Right => Vec2::new(1.0, 0.0),
                tokito::models::SheetPinSide::Top => Vec2::new(0.0, -1.0),
                tokito::models::SheetPinSide::Bottom => Vec2::new(0.0, 1.0),
            };
            let pin_highlighted = highlighted_net.as_deref() == Some(pin.name.as_str());
            let pin_ink = if selected {
                t.selection
            } else if pin_highlighted {
                t.wire_highlight
            } else {
                t.pin_ink
            };
            // Stub from the body edge out to the connection point.
            painter.line_segment(
                [pin_screen - outward * 10.0, pin_screen],
                Stroke::new(1.6, pin_ink),
            );
            painter.circle_filled(pin_screen, 2.6, pin_ink);
            paint_port_direction(painter, pin_screen, outward, pin.direction, pin_ink);
            // Pin name, inside the block near its edge.
            let (anchor, name_at) = match pin.side {
                tokito::models::SheetPinSide::Left => {
                    (egui::Align2::LEFT_CENTER, pin_screen + Vec2::new(6.0, 0.0))
                }
                tokito::models::SheetPinSide::Right => {
                    (egui::Align2::RIGHT_CENTER, pin_screen - Vec2::new(6.0, 0.0))
                }
                tokito::models::SheetPinSide::Top => {
                    (egui::Align2::CENTER_TOP, pin_screen + Vec2::new(0.0, 6.0))
                }
                tokito::models::SheetPinSide::Bottom => (
                    egui::Align2::CENTER_BOTTOM,
                    pin_screen - Vec2::new(0.0, 6.0),
                ),
            };
            painter.text(
                name_at,
                anchor,
                &pin.name,
                egui::FontId::proportional(10.0),
                t.text_3,
            );
        }
    }

    for (i, port) in ctx.editor.hier_ports.iter().enumerate() {
        let selected =
            ctx.editor.selected_hier_ports.contains(&i) || ctx.editor.selected_hier_port == Some(i);
        let highlighted = highlighted_net.as_deref() == Some(port.name.as_str());
        let color = if selected {
            t.selection
        } else if highlighted {
            t.wire_highlight
        } else {
            t.label_ink
        };
        let p = vp.world_to_screen(origin, port.pos);
        // Flag points opposite the port orientation (the body sits behind it).
        let dir = match port.orientation {
            tokito::models::PinOrientation::Right => Vec2::new(1.0, 0.0),
            tokito::models::PinOrientation::Left => Vec2::new(-1.0, 0.0),
            tokito::models::PinOrientation::Up => Vec2::new(0.0, -1.0),
            tokito::models::PinOrientation::Down => Vec2::new(0.0, 1.0),
        };
        paint_hier_port_flag(painter, p, dir, port.direction, color, t.sym_body_fill);
        let perp = Vec2::new(-dir.y, dir.x);
        let text_at = p + dir * 30.0 + perp * 0.0;
        painter.text(
            text_at,
            egui::Align2::CENTER_CENTER,
            &port.name,
            egui::FontId::proportional(11.0),
            color,
        );
        painter.circle_filled(p, 2.6, color);
    }
}

/// A KiCad-style hierarchical-port flag: a pentagon whose nose points `dir`,
/// its tail notched by `direction` (in=notch-in, out=notch-out, bidir=double,
/// passive=flat).
fn paint_hier_port_flag(
    painter: &Painter,
    tip: Pos2,
    dir: Vec2,
    direction: tokito::models::PortDirection,
    color: Color32,
    fill: Color32,
) {
    let perp = Vec2::new(-dir.y, dir.x);
    let len = 26.0;
    let half = 8.0;
    // Nose at `tip`, opening away along `dir`. For Input the nose is notched in.
    let notch = match direction {
        tokito::models::PortDirection::Input => 8.0,
        tokito::models::PortDirection::Output => -2.0,
        tokito::models::PortDirection::Bidirectional => 5.0,
        tokito::models::PortDirection::Passive => 0.0,
    };
    let base = tip + dir * len;
    let points = vec![
        tip + dir * notch,
        tip + perp * half,
        base + perp * half,
        base - perp * half,
        tip - perp * half,
    ];
    painter.add(egui::Shape::convex_polygon(
        points,
        fill,
        Stroke::new(1.5, color),
    ));
}

/// Small direction arrow next to a sheet pin's connection point.
fn paint_port_direction(
    painter: &Painter,
    at: Pos2,
    outward: Vec2,
    direction: tokito::models::PortDirection,
    color: Color32,
) {
    let perp = Vec2::new(-outward.y, outward.x);
    let tip_out = at + outward * 7.0;
    let base = at + outward * 1.0;
    let arrow = |painter: &Painter, forward: Vec2, root: Pos2| {
        let nose = root + forward * 6.0;
        painter.add(egui::Shape::convex_polygon(
            vec![nose, root + perp * 3.5, root - perp * 3.5],
            color,
            Stroke::NONE,
        ));
    };
    match direction {
        tokito::models::PortDirection::Output => arrow(painter, outward, base),
        tokito::models::PortDirection::Input => arrow(painter, -outward, tip_out),
        tokito::models::PortDirection::Bidirectional => {
            painter.circle_stroke(at + outward * 4.0, 3.0, Stroke::new(1.2, color));
        }
        tokito::models::PortDirection::Passive => {}
    }
}

/// Orthogonal drag-preview overlay (plan §3, P2): draws the core `preview_move`
/// rubber-band for the wires attached to the symbols being dragged. The
/// underlying `wire_segments` for these paths are suppressed in the wire loop
/// above, so exactly one route per affected path is on screen during the drag.
pub fn paint_drag_preview(painter: &Painter, ctx: &RenderCtx<'_>) {
    if ctx.editor.drag_preview_routes.is_empty() {
        return;
    }
    let vp = &ctx.editor.viewport;
    let origin = ctx.origin;
    for route in &ctx.editor.drag_preview_routes {
        for pair in route.windows(2) {
            painter.line_segment(
                [
                    vp.world_to_screen(origin, pair[0]),
                    vp.world_to_screen(origin, pair[1]),
                ],
                Stroke::new(1.8, ctx.tokens.pin_hot),
            );
        }
    }
}

pub fn paint_symbols(
    ui: &mut egui::Ui,
    painter: &Painter,
    ctx: &RenderCtx<'_>,
    pointer: Option<Pos2>,
) {
    let origin = ctx.origin;
    let vp = &ctx.editor.viewport;
    let z = vp.zoom;

    for i in 0..ctx.editor.symbols.len() {
        let ref_des = ctx.editor.symbols[i].ref_des.clone();
        let sym = &ctx.editor.symbols[i];
        let p = vp.world_to_screen(origin, sym.pos);
        let (hx, hy) = symbol_hit_half_extents(sym);
        let size = Vec2::new(hx * 2.0 * z, hy * 2.0 * z);
        let r = Rect::from_center_size(p, size);

        let selected = ctx.editor.selected_syms.contains(&ref_des)
            || ctx.editor.selected_sym.as_deref() == Some(ref_des.as_str());
        let hovered = ctx.editor.hovered_sym.as_deref() == Some(ref_des.as_str());
        let t = ctx.tokens;
        let ink = if selected {
            t.sym_ink_selected
        } else if hovered {
            t.sym_ink_hover
        } else {
            t.sym_ink
        };

        if selected || hovered {
            let ring = if selected {
                t.sym_sel_ring
            } else {
                t.accent.gamma_multiply(0.55)
            };
            painter.rect_stroke(r.expand(5.0), 0.0, Stroke::new(1.4, ring));
        }

        let kind = symbols_draw::kind_from_refdes(&ref_des);
        let stroke_px = (1.65 * z).clamp(1.25, 3.0);
        let canvas_paint = crate::base_symbols::CanvasSymbolPaint {
            painter,
            viewport: vp,
            origin,
            sym_pos: sym.pos,
            rot_deg: sym.rotation_deg,
            mirror: sym.mirror,
            ink,
            outline: t.sym_outline,
            stroke_px,
            body_fill: t.sym_body_fill,
            pin_text_ink: t.text_3,
        };
        if let Some(lib) = ctx.symbol_lib {
            if let Some(id) = sym.symbol_id.as_deref().filter(|s| !s.is_empty()) {
                lib.paint_named_on_canvas(canvas_paint, id, kind, &sym.pin_layout, &sym.fields);
            } else {
                crate::base_symbols::paint_fallback_on_canvas(&canvas_paint, kind);
                crate::base_symbols::paint_pin_stubs_from_layout(&canvas_paint, &sym.pin_layout);
            }
        } else {
            crate::base_symbols::paint_fallback_on_canvas(&canvas_paint, kind);
            crate::base_symbols::paint_pin_stubs_from_layout(&canvas_paint, &sym.pin_layout);
        }

        let lib_sym = sym
            .symbol_id
            .as_deref()
            .and_then(|id| ctx.symbol_lib.and_then(|lib| lib.symbol_ref(id)));
        let field_paint = crate::base_symbols::CanvasSymbolPaint {
            painter,
            viewport: vp,
            origin,
            sym_pos: sym.pos,
            rot_deg: sym.rotation_deg,
            mirror: sym.mirror,
            ink,
            outline: t.sym_outline,
            stroke_px,
            body_fill: t.sym_body_fill,
            pin_text_ink: t.text_3,
        };
        let bounds_half = symbol_hit_half_extents(sym);
        crate::base_symbols::paint_symbol_fields(
            &field_paint,
            lib_sym.as_deref(),
            &ref_des,
            &sym.value,
            t.refdes_ink,
            bounds_half,
        );
        if let Some(mpn) = sym.part_id.and_then(|pid| ctx.part_cache.get(&pid)) {
            if !mpn.is_empty() && mpn != &sym.value {
                painter.text(
                    r.center_bottom() + Vec2::new(0.0, 6.0 * z),
                    egui::Align2::CENTER_TOP,
                    mpn,
                    egui::FontId::proportional((9.0 * z).clamp(8.0, 14.0)),
                    t.text_3,
                );
            }
        }

        let lib_draws_pin_text = lib_sym.as_deref().is_some_and(|s| !s.pins.is_empty());
        let pins = display_pins_for_symbol(sym, &ctx.editor.wire_segments);
        for pin_name in pins {
            let pin_world = symbol_pin_world(sym, &pin_name);
            let pin_screen = vp.world_to_screen(origin, pin_world);
            let pin_hover = pointer
                .map(|mp| pin_screen.distance(mp) <= PIN_HIT_RADIUS)
                .unwrap_or(false);
            let wiring_active = ctx.editor.wire_chain_active();
            let pin_color =
                if pin_hover && (wiring_active || matches!(ctx.editor.tool, CanvasTool::Wire)) {
                    t.pin_hot
                } else if pin_hover {
                    t.wire_highlight
                } else {
                    t.pin_ink
                };
            let pr = if pin_hover {
                crate::canvas::PIN_VIS_RADIUS_HOVER
            } else {
                crate::canvas::PIN_VIS_RADIUS
            };
            painter.circle_filled(pin_screen, pr + 0.5, t.sym_outline);
            painter.circle_filled(pin_screen, pr, pin_color);
            painter.circle_stroke(pin_screen, pr, Stroke::new(0.85, t.sym_ink));
            if z >= 0.85 && !lib_draws_pin_text {
                let label = sym.pin_display_name(&pin_name);
                painter.text(
                    pin_screen + Vec2::new(0.0, -7.0),
                    egui::Align2::CENTER_BOTTOM,
                    label,
                    egui::FontId::monospace((8.5 * z).clamp(8.0, 12.0)),
                    t.text_3,
                );
            }
        }

        let _ = ui;
    }
}

pub fn paint_wire_rubber_band(painter: &Painter, ctx: &RenderCtx<'_>, pointer: Pos2) {
    let Some(start) = ctx.editor.wire_chain_last else {
        return;
    };
    if !ctx.view_rect.contains(pointer) {
        return;
    }
    let end = ctx
        .editor
        .snap_world(ctx.editor.viewport.screen_to_world(ctx.origin, pointer));
    let starts_from_pin =
        ctx.editor.wire_chain_segment_start == Some(ctx.editor.wire_segments.len());
    let start_pin = if starts_from_pin {
        ctx.editor.wire_drag_from.as_ref()
    } else {
        None
    };
    // Orthogonal-and-legible preview from the core router (plan §3, §8), not the
    // deleted native manhattan routing. Read-only borrow, no mutation.
    let points = ctx.editor.preview_route_points(start, end, start_pin);
    for pair in points.windows(2) {
        painter.line_segment(
            [
                ctx.editor.viewport.world_to_screen(ctx.origin, pair[0]),
                ctx.editor.viewport.world_to_screen(ctx.origin, pair[1]),
            ],
            Stroke::new(1.8, ctx.tokens.pin_hot),
        );
    }
    let p0 = ctx.editor.viewport.world_to_screen(ctx.origin, start);
    painter.circle_filled(p0, 5.0, ctx.tokens.sym_outline);
    painter.circle_filled(p0, 4.0, ctx.tokens.pin_hot);
}

fn aux_label_symbol_key(kind: tokito::models::NetLabelKind) -> &'static str {
    match kind {
        tokito::models::NetLabelKind::Global => "aux:Label_Global",
        tokito::models::NetLabelKind::Hierarchical => "aux:Label_Hierarchical",
        tokito::models::NetLabelKind::Local | tokito::models::NetLabelKind::NetClassDirective => {
            "aux:Label_Local"
        }
    }
}

fn aux_power_symbol_key(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("gnd") || lower == "ground" || lower == "vss" {
        Some("aux:Power_GND")
    } else if lower.contains("3v3") || lower.contains("3.3") {
        Some("aux:Power_VCC_3V3")
    } else {
        Some("aux:Power_VCC")
    }
}

#[cfg(test)]
mod tests {
    use super::title_block_world_rect;

    #[test]
    fn title_block_stays_inside_page_coordinates() {
        let page = egui::Rect::from_center_size(egui::Pos2::ZERO, egui::vec2(9360.0, 6620.0));
        let block = title_block_world_rect(page).expect("positive page");

        assert!(page.contains_rect(block));
        assert!(block.width() < page.width() * 0.5);
        assert!(block.height() < page.height() * 0.25);
        assert!(block.max.x < page.max.x);
        assert!(block.max.y < page.max.y);
    }
}
