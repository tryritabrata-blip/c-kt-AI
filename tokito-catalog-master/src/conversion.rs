//! Convert the hosted MCP resolved-symbol model (i32 1/100 mm, Y-up) into the
//! canonical [`symbol_format::Symbol`] the canvas + editor render.
//!
//! This is the **one** symbol model: the same `Symbol` type the `.tokito_sym`
//! parser produces. The catalog is just another producer of it, so there is no
//! render-path bridge — `convert_symbol` must yield exactly what
//! `SymbolLibFile::parse` would for the same KiCad source.
//!
//! ## Coordinate conventions (must match the parser)
//! - **Graphics & properties** keep KiCad's **Y-up** sign (scale only).
//! - **Pins** are emitted in **Y-down** world orientation: the connection
//!   point is `(x, -y)` and the stub's body end is
//!   `(x + len·cosθ, -(y + len·sinθ))` — identical to
//!   `lib_file::pin_connection_and_body`.
//! - Only unit ∈ {0,1} and body style ∈ {0,1} are loaded (the normal body of
//!   unit 1, not DeMorgan alternates), matching the parser.

use crate::symbol_format::{
    FillMode, PinElectrical as SfPinElectrical, PinGraphicStyle, Symbol, SymbolGraphic, SymbolPin,
    SymbolProperty,
};
use crate::{Fill, GraphicKind, PinElectrical, PinStyle, PropKey, PropPlacement, ResolvedSymbol};

/// 1/100 mm → mm (f32, for pins/strokes).
#[inline]
fn mm(v: i32) -> f32 {
    v as f32 * 0.01
}

/// 1/100 mm → mm (f64, for graphic geometry stored as `[f64; 2]`).
#[inline]
fn mmf(v: i32) -> f64 {
    v as f64 * 0.01
}

/// Unit/body-style the parser loads: common unit (0) or unit 1, normal body
/// (style 0 or 1) — never DeMorgan alternates or higher units.
#[inline]
fn included(unit: u8, body_style: u8) -> bool {
    unit <= 1 && body_style <= 1
}

/// Convert a resolved catalog symbol into the canonical [`Symbol`].
pub fn convert_symbol(rs: &ResolvedSymbol) -> Symbol {
    if let Some(text) = rs.tokito_sym.as_deref() {
        if let Ok(parsed) = crate::symbol_format::SymbolLibFile::parse(text) {
            if let Some(symbol) = parsed.symbols().first() {
                return symbol.clone();
            }
        }
    }

    let unit_count = rs
        .body
        .units
        .iter()
        .map(|u| u.unit)
        .max()
        .unwrap_or(1)
        .max(1);

    let pins = rs
        .body
        .pins
        .iter()
        .filter(|p| included(p.unit, p.body_style))
        .map(convert_pin)
        .collect();

    let graphics = rs
        .body
        .graphics
        .iter()
        .filter(|g| included(g.unit, g.body_style))
        .map(convert_graphic)
        .collect();

    let properties = rs
        .body
        .props_layout
        .iter()
        .map(|p| convert_property(rs, p))
        .collect();

    Symbol {
        name: rs.name.clone(),
        // The resolver already materialised the `extends` chain into `body`,
        // so the canonical symbol is self-contained.
        extends: None,
        // KiCad power ports use the `#PWR` reference designator.
        power: rs.ref_des == "#PWR",
        pin_numbers_hidden: rs.body.flags.hide_pin_numbers,
        // The catalog body does not carry `pin_names` hide/offset; use KiCad
        // defaults (visible, 0.508 mm inset).
        pin_names_hidden: false,
        pin_name_offset_mm: 0.508,
        unit_count,
        graphics,
        pins,
        properties,
    }
}

fn convert_pin(p: &crate::Pin) -> SymbolPin {
    let x = mm(p.x);
    let y = mm(p.y);
    let length_mm = mm(p.length);
    let rad = (p.rotation as f32).to_radians();
    // Stub from the connection point toward the body along `rotation`.
    let bx = x + length_mm * rad.cos();
    let by = y + length_mm * rad.sin();
    SymbolPin {
        number: p.number.clone(),
        name: p.name.clone(),
        electrical: convert_electrical(p.electrical),
        style: convert_style(p.style),
        // Y-down world orientation: negate the Y of both endpoints.
        x,
        y: -y,
        body_x: bx,
        body_y: -by,
        length_mm,
        hidden: false,
    }
}

fn convert_graphic(g: &crate::Graphic) -> SymbolGraphic {
    let stroke_width_mm = mm(g.stroke.width);
    let fill = match g.fill {
        Fill::None => FillMode::None,
        Fill::Outline => FillMode::Outline,
        Fill::Background => FillMode::Background,
    };
    let mut out = SymbolGraphic::empty(graphic_kind_name(&g.kind));
    out.fill = fill;
    out.stroke_width_mm = stroke_width_mm;
    match &g.kind {
        GraphicKind::Rectangle { start, end } => {
            out.start = Some([mmf(start.x), mmf(start.y)]);
            out.end = Some([mmf(end.x), mmf(end.y)]);
        }
        GraphicKind::Circle { center, radius } => {
            out.center = Some([mmf(center.x), mmf(center.y)]);
            out.radius = Some(mmf(*radius));
        }
        GraphicKind::Arc { start, mid, end } => {
            out.start = Some([mmf(start.x), mmf(start.y)]);
            out.mid = Some([mmf(mid.x), mmf(mid.y)]);
            out.end = Some([mmf(end.x), mmf(end.y)]);
        }
        GraphicKind::Polyline { points } | GraphicKind::Bezier { points } => {
            out.points = points.iter().map(|p| [mmf(p.x), mmf(p.y)]).collect();
        }
        GraphicKind::Text { at, content, .. } => {
            out.start = Some([mmf(at.x), mmf(at.y)]);
            out.text = Some(content.clone());
        }
    }
    out
}

/// `Bezier` is flattened to `polyline` exactly as the parser does.
fn graphic_kind_name(k: &GraphicKind) -> &'static str {
    match k {
        GraphicKind::Rectangle { .. } => "rectangle",
        GraphicKind::Circle { .. } => "circle",
        GraphicKind::Arc { .. } => "arc",
        GraphicKind::Polyline { .. } | GraphicKind::Bezier { .. } => "polyline",
        GraphicKind::Text { .. } => "text",
    }
}

fn convert_property(rs: &ResolvedSymbol, p: &PropPlacement) -> SymbolProperty {
    let (name, default_text) = match p.key {
        PropKey::Reference => ("Reference", rs.ref_des.clone()),
        PropKey::Value => ("Value", rs.name.clone()),
        PropKey::Footprint => ("Footprint", rs.footprint.clone()),
        PropKey::Datasheet => ("Datasheet", rs.datasheet.clone()),
        PropKey::Description => ("Description", rs.description.clone()),
        PropKey::KiKeywords => ("ki_keywords", rs.keywords.clone()),
        PropKey::KiFpFilters => ("ki_fp_filters", rs.fp_filters.clone()),
    };
    let font = if p.font_size > 0 {
        mm(p.font_size)
    } else {
        1.27
    };
    SymbolProperty {
        name: name.to_string(),
        default_text,
        // Properties keep KiCad Y-up, like graphics.
        x_mm: mm(p.at.x),
        y_mm: mm(p.at.y),
        rot_deg: p.rotation as f32,
        hide: p.hide,
        font_h_mm: font,
        font_w_mm: font,
    }
}

/// Also used by [`crate::compiler`] — the hosted-catalog enum and the symbol-file
/// enum must be mapped in exactly one place, or a generated symbol could disagree
/// with a resolved one about what `power_out` means.
pub(crate) fn convert_electrical(e: PinElectrical) -> SfPinElectrical {
    match e {
        PinElectrical::Input => SfPinElectrical::Input,
        PinElectrical::Output => SfPinElectrical::Output,
        PinElectrical::Bidirectional => SfPinElectrical::Bidirectional,
        PinElectrical::TriState => SfPinElectrical::TriState,
        PinElectrical::Passive => SfPinElectrical::Passive,
        PinElectrical::Free => SfPinElectrical::Free,
        PinElectrical::Unspecified => SfPinElectrical::Unspecified,
        PinElectrical::PowerIn => SfPinElectrical::PowerIn,
        PinElectrical::PowerOut => SfPinElectrical::PowerOut,
        PinElectrical::OpenCollector => SfPinElectrical::OpenCollector,
        PinElectrical::OpenEmitter => SfPinElectrical::OpenEmitter,
        PinElectrical::NoConnect => SfPinElectrical::NoConnect,
    }
}

pub(crate) fn convert_style(s: PinStyle) -> PinGraphicStyle {
    match s {
        PinStyle::Line => PinGraphicStyle::Line,
        PinStyle::Inverted => PinGraphicStyle::Inverted,
        PinStyle::Clock => PinGraphicStyle::Clock,
        PinStyle::InvertedClock => PinGraphicStyle::InvertedClock,
        PinStyle::InputLow => PinGraphicStyle::InputLow,
        PinStyle::ClockLow => PinGraphicStyle::ClockLow,
        PinStyle::OutputLow => PinGraphicStyle::OutputLow,
        PinStyle::EdgeClockHigh => PinGraphicStyle::EdgeClockHigh,
        PinStyle::NonLogic => PinGraphicStyle::NonLogic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SymbolBody, SymbolFlags};

    #[test]
    fn canonical_generated_text_preserves_arbitrary_properties() {
        let text = r#"(tokito_symbol_lib
  (version 20251024)
  (symbol "TPS5430DDAR"
    (property "Reference" "U" (at 0 0 0))
    (property "Value" "TPS5430DDAR" (at 0 0 0))
    (property "MPN" "TPS5430DDAR" (at 0 0 0))
    (property "Manufacturer" "Texas Instruments" (at 0 0 0))
    (property "package" "SO-PowerPAD-8" (at 0 0 0))
    (symbol "TPS5430DDAR_1_1"
      (pin power_in line (at -2.54 0 0) (length 2.54) (name "VIN") (number "1"))))
)
"#;
        let resolved = ResolvedSymbol {
            lib: "generated:texas_instruments".into(),
            name: "TPS5430DDAR".into(),
            ref_des: "U".into(),
            description: String::new(),
            keywords: String::new(),
            fp_filters: String::new(),
            datasheet: String::new(),
            footprint: String::new(),
            parent: None,
            body: SymbolBody {
                pins: vec![],
                graphics: vec![],
                units: vec![],
                props_layout: vec![],
                flags: SymbolFlags::default(),
            },
            tokito_sym: Some(text.into()),
        };

        let converted = convert_symbol(&resolved);
        assert_eq!(converted.pins.len(), 1);
        for (key, expected) in [
            ("MPN", "TPS5430DDAR"),
            ("Manufacturer", "Texas Instruments"),
            ("package", "SO-PowerPAD-8"),
        ] {
            assert_eq!(
                converted
                    .properties
                    .iter()
                    .find(|property| property.name == key)
                    .map(|property| property.default_text.as_str()),
                Some(expected)
            );
        }
    }
}
