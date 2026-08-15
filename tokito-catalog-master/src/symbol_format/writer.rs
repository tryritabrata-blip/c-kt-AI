//! Serialize a parsed [`Symbol`] back to `.tokito_sym` library text.
//!
//! Used for the document-embedded symbol cache (`SchematicDocument::lib_symbols`)
//! so a schematic stays renderable and netlist-stable even when the installed
//! symbol library changes or goes missing — same idea as KiCad's `lib_symbols`
//! section in `.kicad_sch`.

use std::fmt::Write as _;

use super::lib_file::{FillMode, Symbol, SymbolGraphic, SymbolPin, SymbolProperty};
use super::sexpr::quote_string;

fn fmt_mm(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn fill_token(f: FillMode) -> &'static str {
    match f {
        FillMode::None => "none",
        FillMode::Outline => "outline",
        FillMode::Background => "background",
    }
}

/// Full single-symbol library document for `sym`.
pub fn symbol_to_library_text(sym: &Symbol) -> String {
    let mut out = String::new();
    out.push_str("(tokito_symbol_lib\n\t(version 20251024)\n\t(generator \"tokito_cache\")\n");
    out.push_str(&symbol_to_sexpr_block(&sym.name, sym));
    out.push_str(")\n");
    out
}

/// One `(symbol "NAME" …)` block. `name` may differ from `sym.name` —
/// KiCad `.kicad_sch` `lib_symbols` entries use the full `Library:Name` id.
pub fn symbol_to_sexpr_block(name: &str, sym: &Symbol) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "\t(symbol {}", quote_string(name));

    if sym.power {
        out.push_str("\t\t(power)\n");
    }
    if let Some(parent) = &sym.extends {
        let _ = writeln!(out, "\t\t(extends {})", quote_string(parent));
    }
    if sym.pin_numbers_hidden {
        out.push_str("\t\t(pin_numbers\n\t\t\t(hide yes)\n\t\t)\n");
    }
    let _ = write!(
        out,
        "\t\t(pin_names\n\t\t\t(offset {})\n{}\t\t)\n",
        fmt_mm(f64::from(sym.pin_name_offset_mm)),
        if sym.pin_names_hidden {
            "\t\t\t(hide yes)\n"
        } else {
            ""
        }
    );

    for prop in &sym.properties {
        write_property(&mut out, prop);
    }

    if !sym.graphics.is_empty() {
        let _ = writeln!(
            out,
            "\t\t(symbol {}",
            quote_string(&format!("{}_0_1", sym.name))
        );
        for g in &sym.graphics {
            write_graphic(&mut out, g);
        }
        out.push_str("\t\t)\n");
    }
    if !sym.pins.is_empty() {
        let _ = writeln!(
            out,
            "\t\t(symbol {}",
            quote_string(&format!("{}_1_1", sym.name))
        );
        for pin in &sym.pins {
            write_pin(&mut out, pin);
        }
        out.push_str("\t\t)\n");
    }

    out.push_str("\t)\n");
    out
}

fn write_property(out: &mut String, prop: &SymbolProperty) {
    let hide = if prop.hide { "\n\t\t\t(hide yes)" } else { "" };
    let _ = write!(
        out,
        "\t\t(property {} {}\n\t\t\t(at {} {} {}){}\n\t\t\t(effects\n\t\t\t\t(font (size {} {}))\n\t\t\t)\n\t\t)\n",
        quote_string(&prop.name),
        quote_string(&prop.default_text),
        fmt_mm(f64::from(prop.x_mm)),
        fmt_mm(f64::from(prop.y_mm)),
        fmt_mm(f64::from(prop.rot_deg)),
        hide,
        fmt_mm(f64::from(prop.font_h_mm)),
        fmt_mm(f64::from(prop.font_w_mm)),
    );
}

fn write_pin(out: &mut String, pin: &SymbolPin) {
    // Stored coordinates are world orientation (Y down); files are Y up.
    let cx = f64::from(pin.x);
    let cy = f64::from(-pin.y);
    let bx = f64::from(pin.body_x);
    let by = f64::from(-pin.body_y);
    let (dx, dy) = (bx - cx, by - cy);
    let angle = if dx.abs() >= dy.abs() {
        if dx >= 0.0 {
            0
        } else {
            180
        }
    } else if dy >= 0.0 {
        90
    } else {
        270
    };
    let length = (dx * dx + dy * dy).sqrt();
    let hide = if pin.hidden { " hide" } else { "" };
    let _ = write!(
        out,
        "\t\t\t(pin {} {}{} (at {} {} {}) (length {})\n\t\t\t\t(name {} (effects (font (size 1.27 1.27))))\n\t\t\t\t(number {} (effects (font (size 1.27 1.27)))))\n",
        pin.electrical.token(),
        pin.style.token(),
        hide,
        fmt_mm(cx),
        fmt_mm(cy),
        angle,
        fmt_mm(length),
        quote_string(if pin.name.is_empty() { "~" } else { &pin.name }),
        quote_string(&pin.number),
    );
}

fn write_graphic(out: &mut String, g: &SymbolGraphic) {
    let stroke = format!(
        "(stroke (width {}) (type default))",
        fmt_mm(f64::from(g.stroke_width_mm))
    );
    let fill = format!("(fill (type {}))", fill_token(g.fill));
    match g.kind.as_str() {
        "line" => {
            if let (Some(a), Some(b)) = (g.start, g.end) {
                let _ = write!(
                    out,
                    "\t\t\t(polyline\n\t\t\t\t(pts (xy {} {}) (xy {} {}))\n\t\t\t\t{stroke}\n\t\t\t\t{fill})\n",
                    fmt_mm(a[0]),
                    fmt_mm(a[1]),
                    fmt_mm(b[0]),
                    fmt_mm(b[1]),
                );
            }
        }
        "polyline" => {
            let mut pts = String::new();
            for p in &g.points {
                let _ = write!(pts, "(xy {} {}) ", fmt_mm(p[0]), fmt_mm(p[1]));
            }
            let _ = write!(
                out,
                "\t\t\t(polyline\n\t\t\t\t(pts {})\n\t\t\t\t{stroke}\n\t\t\t\t{fill})\n",
                pts.trim_end(),
            );
        }
        "rectangle" => {
            if let (Some(a), Some(b)) = (g.start, g.end) {
                let _ = write!(
                    out,
                    "\t\t\t(rectangle\n\t\t\t\t(start {} {})\n\t\t\t\t(end {} {})\n\t\t\t\t{stroke}\n\t\t\t\t{fill})\n",
                    fmt_mm(a[0]),
                    fmt_mm(a[1]),
                    fmt_mm(b[0]),
                    fmt_mm(b[1]),
                );
            }
        }
        "circle" => {
            if let Some(c) = g.center {
                let radius = g.radius.or_else(|| {
                    g.start
                        .map(|s| ((s[0] - c[0]).powi(2) + (s[1] - c[1]).powi(2)).sqrt())
                });
                if let Some(r) = radius {
                    let _ = write!(
                        out,
                        "\t\t\t(circle\n\t\t\t\t(center {} {})\n\t\t\t\t(radius {})\n\t\t\t\t{stroke}\n\t\t\t\t{fill})\n",
                        fmt_mm(c[0]),
                        fmt_mm(c[1]),
                        fmt_mm(r),
                    );
                }
            }
        }
        "arc" => {
            if let (Some(a), Some(b)) = (g.start, g.end) {
                if let Some(m) = g.mid {
                    let _ = write!(
                        out,
                        "\t\t\t(arc\n\t\t\t\t(start {} {})\n\t\t\t\t(mid {} {})\n\t\t\t\t(end {} {})\n\t\t\t\t{stroke}\n\t\t\t\t{fill})\n",
                        fmt_mm(a[0]),
                        fmt_mm(a[1]),
                        fmt_mm(m[0]),
                        fmt_mm(m[1]),
                        fmt_mm(b[0]),
                        fmt_mm(b[1]),
                    );
                } else if let Some(c) = g.center {
                    let _ = write!(
                        out,
                        "\t\t\t(arc\n\t\t\t\t(start {} {})\n\t\t\t\t(end {} {})\n\t\t\t\t(center {} {})\n\t\t\t\t{stroke}\n\t\t\t\t{fill})\n",
                        fmt_mm(a[0]),
                        fmt_mm(a[1]),
                        fmt_mm(b[0]),
                        fmt_mm(b[1]),
                        fmt_mm(c[0]),
                        fmt_mm(c[1]),
                    );
                }
            }
        }
        "text" => {
            if let (Some(at), Some(content)) = (g.start, g.text.as_deref()) {
                let _ = write!(
                    out,
                    "\t\t\t(text {}\n\t\t\t\t(at {} {} 0)\n\t\t\t\t(effects (font (size {} {})))\n\t\t\t)\n",
                    quote_string(content),
                    fmt_mm(at[0]),
                    fmt_mm(at[1]),
                    fmt_mm(f64::from(g.text_size_mm)),
                    fmt_mm(f64::from(g.text_size_mm)),
                );
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbol_format::SymbolLibFile;

    /// Writer output must parse back to an equivalent symbol (pin geometry,
    /// numbers, types, graphics counts). Round-trips an embedded `.tokito_sym`
    /// fixture so it's self-contained (no bundled-asset tree needed).
    #[test]
    fn writer_round_trips_a_parsed_symbol() {
        let text = include_str!("device_r.tokito_sym");
        let lib = SymbolLibFile::parse(text).expect("parse fixture");
        let sym = lib.symbols().first().expect("fixture has a symbol");
        assert!(!sym.pins.is_empty() && !sym.graphics.is_empty());

        let written = symbol_to_library_text(sym);
        let reparsed = SymbolLibFile::parse(&written).expect("reparse writer output");
        let back = reparsed.symbols().first().expect("round-trip symbol");

        assert_eq!(back.name, sym.name);
        assert_eq!(back.pins.len(), sym.pins.len());
        assert_eq!(back.graphics.len(), sym.graphics.len());
        assert_eq!(back.power, sym.power);
        for (a, b) in sym.pins.iter().zip(back.pins.iter()) {
            assert_eq!(a.number, b.number);
            assert_eq!(a.electrical, b.electrical);
            assert!(
                (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01,
                "pin {} moved ({},{}) → ({},{})",
                a.number,
                a.x,
                a.y,
                b.x,
                b.y
            );
        }
    }
}
