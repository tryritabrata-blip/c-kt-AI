//! Shared schematic plot geometry for SVG and PDF export.

use std::collections::BTreeMap;

use crate::models::{
    DocumentBusSegment, DocumentNetLabel, DocumentPoint, DocumentPowerSymbol, DocumentSymbol,
    DocumentWireSegment, MirrorMode, NetLabelKind, SchematicDocument,
};
use tokito_catalog::symbol_format::{
    FillMode, Symbol, SymbolGraphic, SymbolLibFile, SymbolPin, SymbolProperty,
};

const GRID: f64 = 40.0;
const SCH_MM_PER_GRID: f64 = 1.27;
const WORLD_PER_MM: f64 = GRID / SCH_MM_PER_GRID;

pub struct PlotTransform {
    pub min_x: f64,
    pub min_y: f64,
    pub scale: f64,
    pub margin: f64,
    pub page_h: f64,
}

impl PlotTransform {
    pub fn from_document(doc: &SchematicDocument, page_w: f64, page_h: f64, margin: f64) -> Self {
        let symbols = EmbeddedSymbolLibrary::from_document(doc);
        Self::from_document_with_symbols(doc, &symbols, page_w, page_h, margin)
    }

    pub fn from_document_with_symbols(
        doc: &SchematicDocument,
        symbols: &EmbeddedSymbolLibrary,
        page_w: f64,
        page_h: f64,
        margin: f64,
    ) -> Self {
        Self::from_bounds(bounds_with_symbols(doc, symbols), page_w, page_h, margin)
    }

    fn from_bounds(
        (min_x, min_y, max_x, max_y): (f64, f64, f64, f64),
        page_w: f64,
        page_h: f64,
        margin: f64,
    ) -> Self {
        let span_x = (max_x - min_x).max(1.0);
        let span_y = (max_y - min_y).max(1.0);
        let scale = ((page_w - 2.0 * margin) / span_x).min((page_h - 2.0 * margin) / span_y);
        Self {
            min_x,
            min_y,
            scale,
            margin,
            page_h,
        }
    }

    pub fn tx(&self, p: DocumentPoint) -> (f64, f64) {
        let x = self.margin + (p.x - self.min_x) * self.scale;
        let y = self.page_h - self.margin - (p.y - self.min_y) * self.scale;
        (x, y)
    }
}

#[derive(Default)]
pub struct EmbeddedSymbolLibrary {
    by_id: BTreeMap<String, Symbol>,
}

impl EmbeddedSymbolLibrary {
    pub fn from_document(doc: &SchematicDocument) -> Self {
        let mut by_id = BTreeMap::new();
        for (id, text) in &doc.lib_symbols {
            let Ok(parsed) = SymbolLibFile::parse(text) else {
                continue;
            };
            let Some(symbol) = parsed.symbols().first() else {
                continue;
            };
            by_id.insert(id.clone(), symbol.clone());
        }
        Self { by_id }
    }

    fn symbol_for_instance(&self, sym: &DocumentSymbol) -> Option<&Symbol> {
        self.by_id.get(sym.symbol_id.as_deref()?)
    }
}

pub fn bounds(doc: &SchematicDocument) -> (f64, f64, f64, f64) {
    let symbols = EmbeddedSymbolLibrary::from_document(doc);
    bounds_with_symbols(doc, &symbols)
}

pub fn bounds_with_symbols(
    doc: &SchematicDocument,
    symbols: &EmbeddedSymbolLibrary,
) -> (f64, f64, f64, f64) {
    let mut min_x = 0.0;
    let mut min_y = 0.0;
    let mut max_x = 400.0;
    let mut max_y = 300.0;
    let mut any = false;
    let mut expand = |x: f64, y: f64| {
        if !any {
            min_x = x;
            min_y = y;
            max_x = x;
            max_y = y;
            any = true;
        } else {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    };
    for seg in &doc.wire_segments {
        expand(seg.start.x, seg.start.y);
        expand(seg.end.x, seg.end.y);
    }
    for sym in &doc.symbols {
        expand_symbol_bounds(sym, symbols.symbol_for_instance(sym), &mut expand);
    }
    for label in &doc.net_labels {
        expand(label.position.x, label.position.y);
    }
    for pwr in &doc.power_symbols {
        expand_power_bounds(pwr, &mut expand);
    }
    for bus in &doc.buses {
        expand(bus.start.x, bus.start.y);
        expand(bus.end.x, bus.end.y);
    }
    if !any {
        return (-100.0, -100.0, 500.0, 400.0);
    }
    (min_x - 40.0, min_y - 40.0, max_x + 40.0, max_y + 40.0)
}

fn expand_power_bounds<F>(pwr: &DocumentPowerSymbol, expand: &mut F)
where
    F: FnMut(f64, f64),
{
    // The KiCad-style review plotter draws power symbols directly in plot
    // space, scaled from one schematic grid step. Reserve the same schematic
    // world envelope here so the later plot transform has room for the glyph
    // and the centered value field.
    let x = pwr.position.x;
    let y = pwr.position.y;
    expand(x - GRID * 1.4, y - GRID * 3.6);
    expand(x + GRID * 1.4, y + GRID * 3.6);
}

pub fn wire_svg(seg: &DocumentWireSegment, t: &PlotTransform) -> String {
    let a = t.tx(seg.start);
    let b = t.tx(seg.end);
    format!(
        "<line class=\"wire\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\"/>\n",
        a.0, a.1, b.0, b.1
    )
}

pub fn wire_pdf(seg: &DocumentWireSegment, t: &PlotTransform) -> String {
    let a = t.tx(seg.start);
    let b = t.tx(seg.end);
    format!("{:.2} {:.2} m {:.2} {:.2} l S\n", a.0, a.1, b.0, b.1)
}

pub fn symbol_svg(
    sym: &DocumentSymbol,
    t: &PlotTransform,
    symbols: &EmbeddedSymbolLibrary,
) -> String {
    if let Some(lib_sym) = symbols.symbol_for_instance(sym) {
        if !lib_sym.graphics.is_empty() || !lib_sym.pins.is_empty() {
            return library_symbol_svg(sym, lib_sym, t);
        }
    }
    fallback_symbol_svg(sym, t)
}

fn fallback_symbol_svg(sym: &DocumentSymbol, t: &PlotTransform) -> String {
    let c = t.tx(sym.position);
    let mut s = format!(
        "<rect class=\"sym\" x=\"{:.1}\" y=\"{:.1}\" width=\"72\" height=\"32\" rx=\"2\"/>\n\
<text class=\"ref\" x=\"{:.1}\" y=\"{:.1}\">{}</text>\n",
        c.0 - 36.0,
        c.1 - 16.0,
        c.0,
        c.1 - 20.0,
        xml_escape(&sym.ref_des),
    );
    for pin in &sym.pins {
        let p = sym.absolute_pin_position(pin);
        let ps = t.tx(p);
        s.push_str(&format!(
            "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"2.5\" fill=\"#3a6ea5\"/>\n",
            ps.0, ps.1
        ));
    }
    s
}

pub fn symbol_pdf(
    sym: &DocumentSymbol,
    t: &PlotTransform,
    symbols: &EmbeddedSymbolLibrary,
) -> String {
    if let Some(lib_sym) = symbols.symbol_for_instance(sym) {
        if !lib_sym.graphics.is_empty() || !lib_sym.pins.is_empty() {
            return library_symbol_pdf(sym, lib_sym, t);
        }
    }
    fallback_symbol_pdf(sym, t)
}

fn fallback_symbol_pdf(sym: &DocumentSymbol, t: &PlotTransform) -> String {
    let c = t.tx(sym.position);
    let w = 36.0;
    let h = 16.0;
    let mut s = format!(
        "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l S\n",
        c.0 - w,
        c.1 - h,
        c.0 + w,
        c.1 - h,
        c.0 + w,
        c.1 + h,
        c.0 - w,
        c.1 + h,
        c.0 - w,
        c.1 - h,
    );
    s.push_str(&format!(
        "BT /F1 9 Tf {:.2} {:.2} Td ({}) Tj ET\n",
        c.0 - w + 4.0,
        c.1 + 4.0,
        pdf_escape(&sym.ref_des)
    ));
    for pin in &sym.pins {
        let p = sym.absolute_pin_position(pin);
        let ps = t.tx(p);
        s.push_str(&format!(
            "{:.2} {:.2} m {:.2} {:.2} l S\n",
            ps.0 - 2.0,
            ps.1,
            ps.0 + 2.0,
            ps.1
        ));
    }
    s
}

fn library_symbol_svg(sym: &DocumentSymbol, lib_sym: &Symbol, t: &PlotTransform) -> String {
    let mut s = String::from("<g class=\"symbol\">\n");
    for graphic in &lib_sym.graphics {
        s.push_str(&graphic_fill_svg(sym, graphic, t));
    }
    for graphic in &lib_sym.graphics {
        s.push_str(&graphic_stroke_svg(sym, graphic, t));
    }
    for pin in &lib_sym.pins {
        s.push_str(&pin_svg(sym, lib_sym, pin, t));
    }
    s.push_str(&symbol_fields_svg(sym, lib_sym, t));
    s.push_str("</g>\n");
    s
}

fn library_symbol_pdf(sym: &DocumentSymbol, lib_sym: &Symbol, t: &PlotTransform) -> String {
    let mut s = String::new();
    for graphic in &lib_sym.graphics {
        s.push_str(&graphic_fill_pdf(sym, graphic, t));
    }
    for graphic in &lib_sym.graphics {
        s.push_str(&graphic_stroke_pdf(sym, graphic, t));
    }
    for pin in &lib_sym.pins {
        s.push_str(&pin_pdf(sym, lib_sym, pin, t));
    }
    s.push_str(&symbol_fields_pdf(sym, lib_sym, t));
    s
}

fn graphic_fill_svg(sym: &DocumentSymbol, graphic: &SymbolGraphic, t: &PlotTransform) -> String {
    let Some(class) = svg_fill_class(graphic.fill) else {
        return String::new();
    };
    match graphic.kind.as_str() {
        "rectangle" => rectangle_points(graphic)
            .map(|pts| {
                format!(
                    "<polygon class=\"{class}\" points=\"{}\"/>\n",
                    svg_points(sym, t, &pts)
                )
            })
            .unwrap_or_default(),
        "circle" => circle_center_radius(graphic)
            .map(|(c, r)| {
                let center = t.tx(transform_file_mm(sym, c[0], c[1]));
                let radius = (r * WORLD_PER_MM * t.scale).abs();
                format!(
                    "<circle class=\"{class}\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"{:.1}\"/>\n",
                    center.0, center.1, radius
                )
            })
            .unwrap_or_default(),
        "polyline" if graphic.points.len() >= 3 => format!(
            "<polygon class=\"{class}\" points=\"{}\"/>\n",
            svg_points(sym, t, &graphic.points)
        ),
        "arc" => {
            let pts = sample_arc_points(graphic);
            if pts.len() >= 3 {
                format!(
                    "<polygon class=\"{class}\" points=\"{}\"/>\n",
                    svg_points(sym, t, &pts)
                )
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

fn graphic_stroke_svg(sym: &DocumentSymbol, graphic: &SymbolGraphic, t: &PlotTransform) -> String {
    let width = stroke_width_svg(graphic, t);
    match graphic.kind.as_str() {
        "line" => line_points(graphic)
            .map(|pts| {
                format!(
                    "<polyline class=\"sym\" stroke-width=\"{width:.2}\" points=\"{}\"/>\n",
                    svg_points(sym, t, &pts)
                )
            })
            .unwrap_or_default(),
        "polyline" => {
            if graphic.points.len() < 2 {
                String::new()
            } else {
                format!(
                    "<polyline class=\"sym\" stroke-width=\"{width:.2}\" points=\"{}\"/>\n",
                    svg_points(sym, t, &graphic.points)
                )
            }
        }
        "rectangle" => rectangle_points(graphic)
            .map(|pts| {
                format!(
                    "<polyline class=\"sym\" stroke-width=\"{width:.2}\" points=\"{}\"/>\n",
                    svg_points(sym, t, &pts)
                )
            })
            .unwrap_or_default(),
        "circle" => circle_center_radius(graphic)
            .map(|(c, r)| {
                let center = t.tx(transform_file_mm(sym, c[0], c[1]));
                let radius = (r * WORLD_PER_MM * t.scale).abs();
                format!(
                    "<circle class=\"sym\" stroke-width=\"{width:.2}\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"{:.1}\"/>\n",
                    center.0, center.1, radius
                )
            })
            .unwrap_or_default(),
        "arc" => {
            let pts = sample_arc_points(graphic);
            if pts.len() < 2 {
                String::new()
            } else {
                format!(
                    "<polyline class=\"sym\" stroke-width=\"{width:.2}\" points=\"{}\"/>\n",
                    svg_points(sym, t, &pts)
                )
            }
        }
        "text" => graphic_text_svg(sym, graphic, t),
        _ => String::new(),
    }
}

fn pin_svg(sym: &DocumentSymbol, lib_sym: &Symbol, pin: &SymbolPin, t: &PlotTransform) -> String {
    if pin.hidden {
        return String::new();
    }

    let conn = t.tx(transform_pin_mm(sym, pin.x, pin.y));
    let body = t.tx(transform_pin_mm(sym, pin.body_x, pin.body_y));
    let Some(dir) = normalized((body.0 - conn.0, body.1 - conn.1)) else {
        return String::new();
    };

    let mut s = String::new();
    let mut line_end = body;
    if pin.style.has_invert_bubble() {
        let r = 3.2;
        let bubble = (body.0 - dir.0 * r, body.1 - dir.1 * r);
        s.push_str(&format!(
            "<circle class=\"pin\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"{r:.1}\"/>\n",
            bubble.0, bubble.1
        ));
        line_end = (body.0 - dir.0 * 2.0 * r, body.1 - dir.1 * 2.0 * r);
    }
    if distance(conn, line_end) > 0.5 {
        s.push_str(&svg_line("pin", conn, line_end));
    }

    if pin.style.has_clock_wedge() {
        let size = 5.0;
        let perp = (-dir.1, dir.0);
        let a = (body.0 + perp.0 * size, body.1 + perp.1 * size);
        let b = (body.0 + dir.0 * size, body.1 + dir.1 * size);
        let c = (body.0 - perp.0 * size, body.1 - perp.1 * size);
        s.push_str(&svg_line("pin", a, b));
        s.push_str(&svg_line("pin", c, b));
    }

    if lib_sym.pins.len() <= 48 {
        let perp = pin_text_perp(dir);
        if !lib_sym.pin_numbers_hidden && !pin.number.is_empty() {
            let mid = (
                conn.0 + (body.0 - conn.0) * 0.55 + perp.0 * 8.0,
                conn.1 + (body.1 - conn.1) * 0.55 + perp.1 * 8.0,
            );
            s.push_str(&svg_text("pin-text", mid, 6.5, &pin.number));
        }
        if !lib_sym.pin_names_hidden && !pin.name.is_empty() {
            let name_pos = if lib_sym.pin_name_offset_mm > 0.01 {
                let inset = 2.0 + f64::from(lib_sym.pin_name_offset_mm) * WORLD_PER_MM * t.scale;
                (body.0 + dir.0 * inset, body.1 + dir.1 * inset)
            } else {
                (
                    conn.0 + (body.0 - conn.0) * 0.5 - perp.0 * 8.0,
                    conn.1 + (body.1 - conn.1) * 0.5 - perp.1 * 8.0,
                )
            };
            s.push_str(&svg_text("pin-text", name_pos, 7.0, &pin.name));
        }
    }

    s
}

fn symbol_fields_svg(sym: &DocumentSymbol, lib_sym: &Symbol, t: &PlotTransform) -> String {
    let mut s = String::new();
    s.push_str(&field_svg(
        sym,
        lib_sym,
        t,
        "Reference",
        &sym.ref_des,
        (0.0, -5.2),
    ));
    if let Some(value) = sym.value.as_deref().filter(|v| !v.trim().is_empty()) {
        s.push_str(&field_svg(sym, lib_sym, t, "Value", value, (0.0, 5.2)));
    }
    s
}

fn field_svg(
    sym: &DocumentSymbol,
    lib_sym: &Symbol,
    t: &PlotTransform,
    name: &str,
    text: &str,
    fallback_mm: (f64, f64),
) -> String {
    let (pos, font_mm) = field_anchor(sym, lib_sym, name, fallback_mm);
    let point = t.tx(pos);
    let size = (font_mm * WORLD_PER_MM * t.scale).clamp(7.0, 13.0);
    svg_text("sym-field", point, size, text)
}

fn graphic_fill_pdf(sym: &DocumentSymbol, graphic: &SymbolGraphic, t: &PlotTransform) -> String {
    if graphic.fill == FillMode::None {
        return String::new();
    }
    let fill_rgb = match graphic.fill {
        FillMode::Outline => "0.10 0.10 0.10",
        FillMode::Background | FillMode::None => "0.97 0.96 0.94",
    };
    let path = match graphic.kind.as_str() {
        "rectangle" => rectangle_points(graphic).map(|pts| pdf_path(sym, t, &pts, true)),
        "circle" => circle_points(graphic).map(|pts| pdf_path(sym, t, &pts, true)),
        "polyline" if graphic.points.len() >= 3 => Some(pdf_path(sym, t, &graphic.points, true)),
        "arc" => {
            let pts = sample_arc_points(graphic);
            (pts.len() >= 3).then(|| pdf_path(sym, t, &pts, true))
        }
        _ => None,
    };
    path.map(|p| format!("q {fill_rgb} rg\n{p}f\nQ\n"))
        .unwrap_or_default()
}

fn graphic_stroke_pdf(sym: &DocumentSymbol, graphic: &SymbolGraphic, t: &PlotTransform) -> String {
    match graphic.kind.as_str() {
        "line" => line_points(graphic)
            .map(|pts| format!("{}S\n", pdf_path(sym, t, &pts, false)))
            .unwrap_or_default(),
        "polyline" => {
            if graphic.points.len() < 2 {
                String::new()
            } else {
                format!("{}S\n", pdf_path(sym, t, &graphic.points, false))
            }
        }
        "rectangle" => rectangle_points(graphic)
            .map(|pts| format!("{}S\n", pdf_path(sym, t, &pts, true)))
            .unwrap_or_default(),
        "circle" => circle_points(graphic)
            .map(|pts| format!("{}S\n", pdf_path(sym, t, &pts, true)))
            .unwrap_or_default(),
        "arc" => {
            let pts = sample_arc_points(graphic);
            if pts.len() < 2 {
                String::new()
            } else {
                format!("{}S\n", pdf_path(sym, t, &pts, false))
            }
        }
        "text" => graphic_text_pdf(sym, graphic, t),
        _ => String::new(),
    }
}

fn pin_pdf(sym: &DocumentSymbol, lib_sym: &Symbol, pin: &SymbolPin, t: &PlotTransform) -> String {
    if pin.hidden {
        return String::new();
    }
    let conn = t.tx(transform_pin_mm(sym, pin.x, pin.y));
    let body = t.tx(transform_pin_mm(sym, pin.body_x, pin.body_y));
    let Some(dir) = normalized((body.0 - conn.0, body.1 - conn.1)) else {
        return String::new();
    };
    let mut s = String::new();
    let mut line_end = body;
    if pin.style.has_invert_bubble() {
        let r = 3.0;
        let bubble = (body.0 - dir.0 * r, body.1 - dir.1 * r);
        s.push_str(&format!(
            "{}S\n",
            pdf_path_points(&circle_points_xy(bubble, r, 20), true)
        ));
        line_end = (body.0 - dir.0 * 2.0 * r, body.1 - dir.1 * 2.0 * r);
    }
    if distance(conn, line_end) > 0.5 {
        s.push_str(&format!(
            "{:.2} {:.2} m {:.2} {:.2} l S\n",
            conn.0, conn.1, line_end.0, line_end.1
        ));
    }
    if pin.style.has_clock_wedge() {
        let size = 5.0;
        let perp = (-dir.1, dir.0);
        let a = (body.0 + perp.0 * size, body.1 + perp.1 * size);
        let b = (body.0 + dir.0 * size, body.1 + dir.1 * size);
        let c = (body.0 - perp.0 * size, body.1 - perp.1 * size);
        s.push_str(&format!(
            "{:.2} {:.2} m {:.2} {:.2} l S\n{:.2} {:.2} m {:.2} {:.2} l S\n",
            a.0, a.1, b.0, b.1, c.0, c.1, b.0, b.1
        ));
    }

    if lib_sym.pins.len() <= 48 {
        let perp = pin_text_perp(dir);
        if !lib_sym.pin_numbers_hidden && !pin.number.is_empty() {
            let mid = (
                conn.0 + (body.0 - conn.0) * 0.55 + perp.0 * 8.0,
                conn.1 + (body.1 - conn.1) * 0.55 + perp.1 * 8.0,
            );
            s.push_str(&pdf_text(mid, 5.5, &pin.number));
        }
        if !lib_sym.pin_names_hidden && !pin.name.is_empty() {
            let mid = (
                conn.0 + (body.0 - conn.0) * 0.5 - perp.0 * 8.0,
                conn.1 + (body.1 - conn.1) * 0.5 - perp.1 * 8.0,
            );
            s.push_str(&pdf_text(mid, 6.0, &pin.name));
        }
    }

    s
}

fn symbol_fields_pdf(sym: &DocumentSymbol, lib_sym: &Symbol, t: &PlotTransform) -> String {
    let mut s = String::new();
    s.push_str(&field_pdf(
        sym,
        lib_sym,
        t,
        "Reference",
        &sym.ref_des,
        (0.0, -5.2),
    ));
    if let Some(value) = sym.value.as_deref().filter(|v| !v.trim().is_empty()) {
        s.push_str(&field_pdf(sym, lib_sym, t, "Value", value, (0.0, 5.2)));
    }
    s
}

fn field_pdf(
    sym: &DocumentSymbol,
    lib_sym: &Symbol,
    t: &PlotTransform,
    name: &str,
    text: &str,
    fallback_mm: (f64, f64),
) -> String {
    let (pos, font_mm) = field_anchor(sym, lib_sym, name, fallback_mm);
    let point = t.tx(pos);
    let size = (font_mm * WORLD_PER_MM * t.scale).clamp(6.0, 10.0);
    pdf_text(point, size, text)
}

pub fn label_svg(label: &DocumentNetLabel, t: &PlotTransform) -> String {
    let p = t.tx(label.position);
    let flag = match label.kind {
        NetLabelKind::Global => format!(
            "<polygon class=\"label\" points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"none\" stroke=\"#2a4a6a\"/>\n",
            p.0, p.1, p.0 - 14.0, p.1 - 6.0, p.0 - 14.0, p.1 + 6.0
        ),
        NetLabelKind::Hierarchical => format!(
            "<rect class=\"label\" x=\"{:.1}\" y=\"{:.1}\" width=\"28\" height=\"16\" fill=\"none\" stroke=\"#2a4a6a\"/>\n",
            p.0, p.1 - 8.0
        ),
        _ => format!(
            "<polygon class=\"label\" points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"none\" stroke=\"#2a4a6a\"/>\n",
            p.0, p.1, p.0 - 18.0, p.1 - 8.0, p.0 - 18.0, p.1
        ),
    };
    format!(
        "{flag}<text class=\"label\" x=\"{:.1}\" y=\"{:.1}\">{name}</text>\n",
        p.0 + 6.0,
        p.1 + 4.0,
        name = xml_escape(&label.name)
    )
}

pub fn power_svg(pwr: &DocumentPowerSymbol, t: &PlotTransform) -> String {
    let p = t.tx(pwr.position);
    let u = power_symbol_unit(t);
    let font = power_symbol_font(t);
    if is_bar_ground_power_name(&pwr.name) {
        let y1 = p.1 + u;
        let y2 = p.1 + u * 1.5;
        let y3 = p.1 + u * 2.0;
        format!(
            "<g class=\"symbol power-symbol\">\n\
<line class=\"sym\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\"/>\n\
<line class=\"sym\" x1=\"{:.1}\" y1=\"{y1:.1}\" x2=\"{:.1}\" y2=\"{y1:.1}\"/>\n\
<line class=\"sym\" x1=\"{:.1}\" y1=\"{y2:.1}\" x2=\"{:.1}\" y2=\"{y2:.1}\"/>\n\
<line class=\"sym\" x1=\"{:.1}\" y1=\"{y3:.1}\" x2=\"{:.1}\" y2=\"{y3:.1}\"/>\n\
<text class=\"sym-field\" x=\"{:.1}\" y=\"{:.1}\" font-size=\"{font:.1}\" text-anchor=\"middle\" dominant-baseline=\"middle\">{name}</text>\n\
</g>\n",
            p.0,
            p.1,
            p.0,
            y1,
            p.0 - u,
            p.0 + u,
            p.0 - u * 0.55,
            p.0 + u * 0.55,
            p.0 - u * 0.18,
            p.0 + u * 0.18,
            p.0,
            p.1 + u * 3.0,
            name = xml_escape(&pwr.name)
        )
    } else if is_ground_power_name(&pwr.name) {
        let pts = [
            (p.0, p.1),
            (p.0, p.1 + u),
            (p.0 + u, p.1 + u),
            (p.0, p.1 + u * 2.0),
            (p.0 - u, p.1 + u),
            (p.0, p.1 + u),
        ];
        format!(
            "<g class=\"symbol power-symbol\">\n\
<polyline class=\"sym\" points=\"{}\"/>\n\
<text class=\"sym-field\" x=\"{:.1}\" y=\"{:.1}\" font-size=\"{font:.1}\" text-anchor=\"middle\" dominant-baseline=\"middle\">{name}</text>\n\
</g>\n",
            svg_points_xy(&pts),
            p.0,
            p.1 + u * 3.0,
            name = xml_escape(&pwr.name)
        )
    } else {
        let tip = (p.0, p.1 - u * 2.0);
        format!(
            "<g class=\"symbol power-symbol\">\n\
<line class=\"sym\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\"/>\n\
<polyline class=\"sym\" points=\"{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\"/>\n\
<text class=\"sym-field\" x=\"{:.1}\" y=\"{:.1}\" font-size=\"{font:.1}\" text-anchor=\"middle\" dominant-baseline=\"middle\">{name}</text>\n\
</g>\n",
            p.0,
            p.1,
            tip.0,
            tip.1,
            tip.0 - u * 0.6,
            tip.1 + u,
            tip.0,
            tip.1,
            tip.0 + u * 0.6,
            tip.1 + u,
            p.0,
            p.1 - u * 3.1,
            name = xml_escape(&pwr.name)
        )
    }
}

pub fn label_pdf(label: &DocumentNetLabel, t: &PlotTransform) -> String {
    let p = t.tx(label.position);
    let mut s = String::new();
    match label.kind {
        NetLabelKind::Global => {
            s.push_str(&format!(
                "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l S\n",
                p.0,
                p.1,
                p.0 - 14.0,
                p.1 - 6.0,
                p.0 - 14.0,
                p.1 + 6.0,
                p.0,
                p.1
            ));
        }
        NetLabelKind::Hierarchical => {
            s.push_str(&format!(
                "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l S\n",
                p.0,
                p.1 - 8.0,
                p.0 + 28.0,
                p.1 - 8.0,
                p.0 + 28.0,
                p.1 + 8.0,
                p.0,
                p.1 + 8.0,
                p.0,
                p.1 - 8.0
            ));
        }
        _ => {
            s.push_str(&format!(
                "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l S\n",
                p.0,
                p.1,
                p.0 - 18.0,
                p.1 - 8.0,
                p.0 - 18.0,
                p.1,
                p.0,
                p.1
            ));
        }
    }
    s.push_str(&format!(
        "BT /F1 8 Tf {:.2} {:.2} Td ({}) Tj ET\n",
        p.0 + 4.0,
        p.1 + 4.0,
        pdf_escape(&label.name)
    ));
    s
}

pub fn power_pdf(pwr: &DocumentPowerSymbol, t: &PlotTransform) -> String {
    let p = t.tx(pwr.position);
    let u = power_symbol_unit(t);
    let font = power_symbol_font(t);
    let mut s = String::new();
    s.push_str("q 0.15 0.2 0.25 RG 0.85 w\n");
    if is_bar_ground_power_name(&pwr.name) {
        let y1 = p.1 + u;
        let y2 = p.1 + u * 1.5;
        let y3 = p.1 + u * 2.0;
        s.push_str(&format!(
            "{:.2} {:.2} m {:.2} {:.2} l S\n\
{:.2} {:.2} m {:.2} {:.2} l S\n\
{:.2} {:.2} m {:.2} {:.2} l S\n\
{:.2} {:.2} m {:.2} {:.2} l S\n",
            p.0,
            p.1,
            p.0,
            y1,
            p.0 - u,
            y1,
            p.0 + u,
            y1,
            p.0 - u * 0.55,
            y2,
            p.0 + u * 0.55,
            y2,
            p.0 - u * 0.18,
            y3,
            p.0 + u * 0.18,
            y3,
        ));
        s.push_str(&pdf_text_centered((p.0, p.1 + u * 3.0), font, &pwr.name));
    } else if is_ground_power_name(&pwr.name) {
        let pts = [
            (p.0, p.1),
            (p.0, p.1 + u),
            (p.0 + u, p.1 + u),
            (p.0, p.1 + u * 2.0),
            (p.0 - u, p.1 + u),
            (p.0, p.1 + u),
        ];
        s.push_str(&format!("{}S\n", pdf_path_points(&pts, false)));
        s.push_str(&pdf_text_centered((p.0, p.1 + u * 3.0), font, &pwr.name));
    } else {
        let tip = (p.0, p.1 - u * 2.0);
        s.push_str(&format!(
            "{:.2} {:.2} m {:.2} {:.2} l S\n\
{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l S\n",
            p.0,
            p.1,
            tip.0,
            tip.1,
            tip.0 - u * 0.6,
            tip.1 + u,
            tip.0,
            tip.1,
            tip.0 + u * 0.6,
            tip.1 + u,
        ));
        s.push_str(&pdf_text_centered((p.0, p.1 - u * 3.1), font, &pwr.name));
    }
    s.push_str("Q\n");
    s
}

pub fn bus_svg(bus: &DocumentBusSegment, t: &PlotTransform) -> String {
    let a = t.tx(bus.start);
    let b = t.tx(bus.end);
    let mut s = format!(
        "<line class=\"wire\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke-width=\"4\" stroke=\"#584898\"/>\n",
        a.0, a.1, b.0, b.1
    );
    if let Some(name) = &bus.name {
        let mid_x = (a.0 + b.0) / 2.0;
        let mid_y = (a.1 + b.1) / 2.0 - 8.0;
        s.push_str(&format!(
            "<text class=\"label\" x=\"{mid_x:.1}\" y=\"{mid_y:.1}\">{name}</text>\n",
            name = xml_escape(name)
        ));
    }
    s
}

pub fn bus_pdf(bus: &DocumentBusSegment, t: &PlotTransform) -> String {
    let a = t.tx(bus.start);
    let b = t.tx(bus.end);
    let mut s = format!(
        "0.35 0.28 0.47 RG\n3 w\n{:.2} {:.2} m {:.2} {:.2} l S\n",
        a.0, a.1, b.0, b.1
    );
    if let Some(name) = &bus.name {
        s.push_str(&format!(
            "BT /F1 8 Tf {:.2} {:.2} Td ({}) Tj ET\n",
            (a.0 + b.0) / 2.0,
            (a.1 + b.1) / 2.0 - 8.0,
            pdf_escape(name)
        ));
    }
    s
}

pub fn title_block_pdf(design_name: &str, t: &PlotTransform, page_w: f64, _page_h: f64) -> String {
    let x = page_w - t.margin - 160.0;
    let y = t.margin + 8.0;
    format!(
        "0.7 w\n{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l {:.2} {:.2} l h S\n\
BT /F1 10 Tf {:.2} {:.2} Td ({}) Tj ET\n\
BT /F1 8 Tf {:.2} {:.2} Td (Tokito review plot) Tj ET\n",
        x,
        y,
        x + 150.0,
        y,
        x + 150.0,
        y + 48.0,
        x,
        y + 48.0,
        x + 4.0,
        y + 14.0,
        pdf_escape(design_name),
        x + 4.0,
        y + 28.0,
    )
}

pub fn title_block_svg(design_name: &str, t: &PlotTransform, page_w: f64) -> String {
    let x = page_w - t.margin - 160.0;
    let y = t.margin + 8.0;
    format!(
        "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"150\" height=\"48\" fill=\"#fff\" stroke=\"#bbb\"/>\n\
<text class=\"ref\" x=\"{x:.1}\" y=\"{y:.1}\" font-size=\"10\">{name}</text>\n\
<text class=\"label\" x=\"{x:.1}\" y=\"{y2:.1}\" font-size=\"9\">Tokito review plot</text>\n",
        x = x,
        y = y + 14.0,
        name = xml_escape(design_name),
        y2 = y + 28.0,
    )
}

fn expand_symbol_bounds<F>(sym: &DocumentSymbol, lib_sym: Option<&Symbol>, expand: &mut F)
where
    F: FnMut(f64, f64),
{
    expand(sym.position.x, sym.position.y);
    let Some(lib_sym) = lib_sym else {
        expand(sym.position.x - 40.0, sym.position.y - 24.0);
        expand(sym.position.x + 40.0, sym.position.y + 24.0);
        for pin in &sym.pins {
            let p = sym.absolute_pin_position(pin);
            expand(p.x, p.y);
        }
        return;
    };

    for graphic in &lib_sym.graphics {
        for p in graphic_bounds_points(graphic) {
            let p = transform_file_mm(sym, p[0], p[1]);
            expand(p.x, p.y);
        }
    }
    for pin in &lib_sym.pins {
        if pin.hidden {
            continue;
        }
        let conn = transform_pin_mm(sym, pin.x, pin.y);
        let body = transform_pin_mm(sym, pin.body_x, pin.body_y);
        expand(conn.x, conn.y);
        expand(body.x, body.y);
    }
    for prop in lib_sym
        .properties
        .iter()
        .filter(|p| !p.hide && (p.name == "Reference" || p.name == "Value"))
    {
        let p = transform_file_mm(sym, f64::from(prop.x_mm), f64::from(prop.y_mm));
        expand(p.x - 50.0, p.y - 18.0);
        expand(p.x + 50.0, p.y + 18.0);
    }
}

fn transform_file_mm(sym: &DocumentSymbol, x_mm: f64, y_mm: f64) -> DocumentPoint {
    transform_local_world(sym, x_mm * WORLD_PER_MM, -y_mm * WORLD_PER_MM)
}

fn transform_pin_mm(sym: &DocumentSymbol, x_mm: f32, y_mm: f32) -> DocumentPoint {
    transform_local_world(
        sym,
        f64::from(x_mm) * WORLD_PER_MM,
        f64::from(y_mm) * WORLD_PER_MM,
    )
}

fn transform_local_world(sym: &DocumentSymbol, mut x: f64, mut y: f64) -> DocumentPoint {
    match sym.mirror {
        MirrorMode::None => {}
        MirrorMode::X => y = -y,
        MirrorMode::Y => x = -x,
    }

    let turns = ((sym.rotation / 90.0).round() as i32).rem_euclid(4);
    let (rx, ry) = match turns {
        1 => (-y, x),
        2 => (-x, -y),
        3 => (y, -x),
        _ => (x, y),
    };
    DocumentPoint {
        x: sym.position.x + rx,
        y: sym.position.y + ry,
    }
}

fn svg_fill_class(fill: FillMode) -> Option<&'static str> {
    match fill {
        FillMode::None => None,
        FillMode::Outline => Some("sym-fill-outline"),
        FillMode::Background => Some("sym-fill-bg"),
    }
}

fn stroke_width_svg(graphic: &SymbolGraphic, t: &PlotTransform) -> f64 {
    if graphic.stroke_width_mm > 0.0 {
        (f64::from(graphic.stroke_width_mm) * WORLD_PER_MM * t.scale).clamp(0.65, 2.4)
    } else {
        1.15
    }
}

fn line_points(graphic: &SymbolGraphic) -> Option<Vec<[f64; 2]>> {
    Some(vec![graphic.start?, graphic.end?])
}

fn rectangle_points(graphic: &SymbolGraphic) -> Option<Vec<[f64; 2]>> {
    let a = graphic.start?;
    let b = graphic.end?;
    Some(vec![
        [a[0], a[1]],
        [b[0], a[1]],
        [b[0], b[1]],
        [a[0], b[1]],
        [a[0], a[1]],
    ])
}

fn circle_points(graphic: &SymbolGraphic) -> Option<Vec<[f64; 2]>> {
    let (center, radius) = circle_center_radius(graphic)?;
    Some(
        (0..=40)
            .map(|i| {
                let a = std::f64::consts::TAU * (i as f64 / 40.0);
                [center[0] + radius * a.cos(), center[1] + radius * a.sin()]
            })
            .collect(),
    )
}

fn graphic_bounds_points(graphic: &SymbolGraphic) -> Vec<[f64; 2]> {
    match graphic.kind.as_str() {
        "line" => line_points(graphic).unwrap_or_default(),
        "rectangle" => rectangle_points(graphic).unwrap_or_default(),
        "circle" => circle_points(graphic).unwrap_or_default(),
        "arc" => sample_arc_points(graphic),
        "polyline" => graphic.points.clone(),
        "text" => graphic.start.into_iter().collect(),
        _ => Vec::new(),
    }
}

fn svg_points(sym: &DocumentSymbol, t: &PlotTransform, points: &[[f64; 2]]) -> String {
    points
        .iter()
        .map(|p| {
            let p = t.tx(transform_file_mm(sym, p[0], p[1]));
            format!("{:.1},{:.1}", p.0, p.1)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn svg_points_xy(points: &[(f64, f64)]) -> String {
    points
        .iter()
        .map(|p| format!("{:.1},{:.1}", p.0, p.1))
        .collect::<Vec<_>>()
        .join(" ")
}

fn svg_line(class: &str, a: (f64, f64), b: (f64, f64)) -> String {
    format!(
        "<line class=\"{class}\" x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\"/>\n",
        a.0, a.1, b.0, b.1
    )
}

fn svg_text(class: &str, p: (f64, f64), font_size: f64, text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    format!(
        "<text class=\"{class}\" x=\"{:.1}\" y=\"{:.1}\" font-size=\"{:.1}\" text-anchor=\"middle\" dominant-baseline=\"middle\">{}</text>\n",
        p.0,
        p.1,
        font_size,
        xml_escape(text)
    )
}

fn graphic_text_svg(sym: &DocumentSymbol, graphic: &SymbolGraphic, t: &PlotTransform) -> String {
    let (Some(at), Some(text)) = (graphic.start, graphic.text.as_deref()) else {
        return String::new();
    };
    let p = t.tx(transform_file_mm(sym, at[0], at[1]));
    let size = (f64::from(graphic.text_size_mm) * WORLD_PER_MM * t.scale).clamp(6.0, 12.0);
    svg_text("sym-text", p, size, text)
}

fn field_anchor(
    sym: &DocumentSymbol,
    lib_sym: &Symbol,
    name: &str,
    fallback_mm: (f64, f64),
) -> (DocumentPoint, f64) {
    if let Some(prop) = visible_property(lib_sym, name) {
        return (
            transform_file_mm(sym, f64::from(prop.x_mm), f64::from(prop.y_mm)),
            f64::from(prop.font_h_mm.max(0.9)),
        );
    }
    (
        transform_file_mm(sym, fallback_mm.0, fallback_mm.1),
        1.27_f64,
    )
}

fn visible_property<'a>(lib_sym: &'a Symbol, name: &str) -> Option<&'a SymbolProperty> {
    lib_sym
        .properties
        .iter()
        .find(|p| !p.hide && p.name == name)
}

fn pdf_path(sym: &DocumentSymbol, t: &PlotTransform, points: &[[f64; 2]], close: bool) -> String {
    let points: Vec<(f64, f64)> = points
        .iter()
        .map(|p| t.tx(transform_file_mm(sym, p[0], p[1])))
        .collect();
    pdf_path_points(&points, close)
}

fn pdf_path_points(points: &[(f64, f64)], close: bool) -> String {
    let Some(first) = points.first() else {
        return String::new();
    };
    let mut s = format!("{:.2} {:.2} m ", first.0, first.1);
    for p in &points[1..] {
        s.push_str(&format!("{:.2} {:.2} l ", p.0, p.1));
    }
    if close {
        s.push_str("h ");
    }
    s
}

fn circle_points_xy(center: (f64, f64), radius: f64, steps: usize) -> Vec<(f64, f64)> {
    (0..=steps)
        .map(|i| {
            let a = std::f64::consts::TAU * (i as f64 / steps as f64);
            (center.0 + radius * a.cos(), center.1 + radius * a.sin())
        })
        .collect()
}

fn graphic_text_pdf(sym: &DocumentSymbol, graphic: &SymbolGraphic, t: &PlotTransform) -> String {
    let (Some(at), Some(text)) = (graphic.start, graphic.text.as_deref()) else {
        return String::new();
    };
    let p = t.tx(transform_file_mm(sym, at[0], at[1]));
    let size = (f64::from(graphic.text_size_mm) * WORLD_PER_MM * t.scale).clamp(5.0, 9.0);
    pdf_text(p, size, text)
}

fn pdf_text(p: (f64, f64), font_size: f64, text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    format!(
        "BT /F1 {:.2} Tf {:.2} {:.2} Td ({}) Tj ET\n",
        font_size,
        p.0,
        p.1,
        pdf_escape(text)
    )
}

fn pdf_text_centered(p: (f64, f64), font_size: f64, text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    let approx_width = text.chars().count() as f64 * font_size * 0.52;
    pdf_text(
        (p.0 - approx_width / 2.0, p.1 - font_size * 0.35),
        font_size,
        text,
    )
}

fn power_symbol_unit(t: &PlotTransform) -> f64 {
    // KiCad power symbols use a 1.27 mm base step. In Tokito world units that
    // is exactly one grid step, so scale it with the same transform as library
    // symbols and clamp only to keep review plots legible at extreme zooms.
    (GRID * t.scale).clamp(7.0, 26.0)
}

fn power_symbol_font(t: &PlotTransform) -> f64 {
    power_symbol_unit(t).clamp(7.0, 10.5)
}

fn is_bar_ground_power_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    n.contains("earth") || n.contains("gndref") || n == "pe"
}

fn is_ground_power_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    is_bar_ground_power_name(&n)
        || n == "gnd"
        || n == "ground"
        || n == "vss"
        || n.starts_with("gnd")
        || n.ends_with("gnd")
        || n.contains("_gnd")
        || n.contains("-gnd")
}

fn circle_center_radius(g: &SymbolGraphic) -> Option<([f64; 2], f64)> {
    let c = g.center?;
    if let Some(r) = g.radius {
        return Some((c, r));
    }
    let a = g.start?;
    Some((c, ((a[0] - c[0]).powi(2) + (a[1] - c[1]).powi(2)).sqrt()))
}

/// Sample an arc into a point chain in file-space mm. Supports the KiCad
/// three-point form (`start`/`mid`/`end`) and the legacy center form.
fn sample_arc_points(g: &SymbolGraphic) -> Vec<[f64; 2]> {
    let (Some(start), Some(end)) = (g.start, g.end) else {
        return Vec::new();
    };

    let (center, use_mid) = if let Some(mid) = g.mid {
        match circumcenter(start, mid, end) {
            Some(c) => (c, Some(mid)),
            None => return vec![start, end],
        }
    } else if let Some(c) = g.center {
        (c, None)
    } else {
        return vec![start, end];
    };

    let r = ((start[0] - center[0]).powi(2) + (start[1] - center[1]).powi(2))
        .sqrt()
        .max(1e-6);
    let a0 = (start[1] - center[1]).atan2(start[0] - center[0]);
    let a1 = (end[1] - center[1]).atan2(end[0] - center[0]);

    let mut sweep = a1 - a0;
    if let Some(mid) = use_mid {
        let am = (mid[1] - center[1]).atan2(mid[0] - center[0]);
        let norm = |a: f64| a.rem_euclid(std::f64::consts::TAU);
        let ccw_mid = norm(am - a0);
        let ccw_end = norm(a1 - a0);
        sweep = if ccw_mid <= ccw_end + 1e-9 {
            if ccw_end == 0.0 {
                std::f64::consts::TAU
            } else {
                ccw_end
            }
        } else {
            ccw_end - std::f64::consts::TAU
        };
    } else {
        while sweep > std::f64::consts::PI {
            sweep -= std::f64::consts::TAU;
        }
        while sweep < -std::f64::consts::PI {
            sweep += std::f64::consts::TAU;
        }
    }

    let steps = ((sweep.abs() * 14.0).clamp(8.0, 72.0)) as usize;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let a = a0 + sweep * (i as f64 / steps as f64);
        pts.push([center[0] + r * a.cos(), center[1] + r * a.sin()]);
    }
    pts
}

fn circumcenter(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> Option<[f64; 2]> {
    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if d.abs() < 1e-9 {
        return None;
    }
    let a2 = a[0] * a[0] + a[1] * a[1];
    let b2 = b[0] * b[0] + b[1] * b[1];
    let c2 = c[0] * c[0] + c[1] * c[1];
    let ux = (a2 * (b[1] - c[1]) + b2 * (c[1] - a[1]) + c2 * (a[1] - b[1])) / d;
    let uy = (a2 * (c[0] - b[0]) + b2 * (a[0] - c[0]) + c2 * (b[0] - a[0])) / d;
    Some([ux, uy])
}

fn normalized(v: (f64, f64)) -> Option<(f64, f64)> {
    let len = (v.0 * v.0 + v.1 * v.1).sqrt();
    (len > 1e-9).then(|| (v.0 / len, v.1 / len))
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn pin_text_perp(dir: (f64, f64)) -> (f64, f64) {
    let mut perp = (dir.1, -dir.0);
    if perp.1 > 0.0 || (perp.1 == 0.0 && perp.0 > 0.0) {
        perp = (-perp.0, -perp.1);
    }
    perp
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn pdf_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_transform() -> PlotTransform {
        PlotTransform {
            min_x: 0.0,
            min_y: 0.0,
            scale: 1.0,
            margin: 0.0,
            page_h: 400.0,
        }
    }

    fn test_power(name: &str) -> DocumentPowerSymbol {
        DocumentPowerSymbol {
            id: uuid::Uuid::nil(),
            sheet_id: "root".into(),
            name: name.into(),
            position: DocumentPoint { x: 100.0, y: 100.0 },
        }
    }

    #[test]
    fn power_svg_draws_kicad_style_ground_symbol() {
        let svg = power_svg(&test_power("GND"), &test_transform());
        assert!(svg.contains("power-symbol"));
        assert!(svg.contains("<polyline class=\"sym\""));
        assert!(svg.contains("text-anchor=\"middle\""));
        assert!(svg.contains(">GND</text>"));
        assert!(
            !svg.contains("stroke=\"#22885a\"") && !svg.contains("<text class=\"label\""),
            "power symbols should use symbol-style geometry, not the old green side label"
        );
    }

    #[test]
    fn power_pdf_centers_ground_value_below_symbol() {
        let pdf = power_pdf(&test_power("GND"), &test_transform());
        assert!(pdf.contains("(GND)"));
        assert!(pdf.matches(" l ").count() >= 5, "{pdf}");
        assert!(
            !pdf.contains(" 8 Tf 100.00 "),
            "old renderer wrote the value at the anchor instead of centering it"
        );
    }

    #[test]
    fn power_svg_draws_supply_arrow_above_anchor() {
        let svg = power_svg(&test_power("VCC"), &test_transform());
        assert!(svg.contains(">VCC</text>"));
        assert!(svg.contains("<polyline class=\"sym\""));
        assert!(
            svg.contains("248.0") || svg.contains("222.0"),
            "supply symbol should extend above the 300 px anchor with scaled geometry: {svg}"
        );
    }

    #[test]
    fn samples_three_point_arc_through_midpoint_side() {
        let arc = SymbolGraphic {
            kind: "arc".into(),
            start: Some([-1.0, 0.0]),
            mid: Some([0.0, 1.0]),
            end: Some([1.0, 0.0]),
            center: None,
            radius: None,
            points: Vec::new(),
            fill: FillMode::None,
            stroke_width_mm: 0.0,
            text: None,
            text_size_mm: 1.27,
        };

        let points = sample_arc_points(&arc);
        assert!(points.len() > 8);
        assert!(
            points
                .iter()
                .any(|p| p[0].abs() < 0.15 && (p[1] - 1.0).abs() < 0.15),
            "sampled arc should pass near the KiCad midpoint, got {points:?}"
        );
    }
}
