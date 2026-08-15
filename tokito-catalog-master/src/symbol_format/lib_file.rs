//! Tokito symbol library file (`.tokito_sym`) — KiCad `.kicad_sym` compatible.
//!
//! Parsing follows the KiCad symbol-library s-expression format
//! (<https://dev-docs.kicad.org/en/file-formats/sexpr-symbol-lib/>):
//!
//! - Symbols contain unit sub-symbols named `NAME_UNIT_BODYSTYLE`. We load the
//!   common unit (0) and unit 1 with body style ≤ 1 (the normal body, not the
//!   DeMorgan alternate), which matches what a single placed instance shows.
//! - Pins carry an electrical type, a graphic style, a number **and** a name.
//!   The pin *number* is the wiring key; the name is the function label.
//! - Graphics keep their fill mode and (for arcs) the three-point definition.
//!
//! Coordinate conventions:
//! - **Pins** are converted to world orientation (Y down) at parse time —
//!   `SymbolPin::{x,y,body_x,body_y}` are mm with Y pointing down.
//! - **Graphics** keep file orientation (Y up); renderers negate Y.

use std::path::Path;

use super::sexpr::{list_head, ParseError, Sexpr};

#[derive(Debug, Clone)]
pub struct SymbolLibFile {
    symbols: Vec<Symbol>,
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub name: String,
    /// Parent symbol short name from `(extends "…")` in the library file.
    pub extends: Option<String>,
    /// `(power)` — symbol is a power port (value names a global net).
    pub power: bool,
    /// `(pin_numbers hide)` / `(pin_numbers (hide yes))`.
    pub pin_numbers_hidden: bool,
    /// `(pin_names … hide)` / `(pin_names (hide yes))`.
    pub pin_names_hidden: bool,
    /// `(pin_names (offset N))` — name inset from the body edge in mm.
    /// KiCad default when absent is 0.508 mm (20 mil).
    pub pin_name_offset_mm: f32,
    /// Number of units in the source symbol (`NAME_UNIT_STYLE` sub-symbols).
    /// Only unit 1 is loaded today; >1 flags a multi-unit part (e.g. a quad
    /// opamp) so the UI can surface it until per-unit placement lands.
    pub unit_count: u8,
    pub graphics: Vec<SymbolGraphic>,
    pub pins: Vec<SymbolPin>,
    /// Schematic fields (`Reference`, `Value`, …) with default text and placement.
    pub properties: Vec<SymbolProperty>,
}

/// Symbol field (Reference, Value, Footprint, …).
#[derive(Debug, Clone)]
pub struct SymbolProperty {
    pub name: String,
    pub default_text: String,
    pub x_mm: f32,
    pub y_mm: f32,
    pub rot_deg: f32,
    pub hide: bool,
    pub font_h_mm: f32,
    pub font_w_mm: f32,
}

/// KiCad pin electrical type (drives ERC; `passive` when unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PinElectrical {
    Input,
    Output,
    Bidirectional,
    TriState,
    #[default]
    Passive,
    Free,
    Unspecified,
    PowerIn,
    PowerOut,
    OpenCollector,
    OpenEmitter,
    NoConnect,
}

impl PinElectrical {
    pub fn token(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Output => "output",
            Self::Bidirectional => "bidirectional",
            Self::TriState => "tri_state",
            Self::Passive => "passive",
            Self::Free => "free",
            Self::Unspecified => "unspecified",
            Self::PowerIn => "power_in",
            Self::PowerOut => "power_out",
            Self::OpenCollector => "open_collector",
            Self::OpenEmitter => "open_emitter",
            Self::NoConnect => "no_connect",
        }
    }

    fn from_token(s: &str) -> Self {
        match s {
            "input" => Self::Input,
            "output" => Self::Output,
            "bidirectional" => Self::Bidirectional,
            "tri_state" => Self::TriState,
            "passive" => Self::Passive,
            "free" => Self::Free,
            "unspecified" => Self::Unspecified,
            "power_in" => Self::PowerIn,
            "power_out" => Self::PowerOut,
            "open_collector" => Self::OpenCollector,
            "open_emitter" => Self::OpenEmitter,
            "no_connect" => Self::NoConnect,
            _ => Self::Passive,
        }
    }
}

/// KiCad pin graphic style (decorations on the stub).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PinGraphicStyle {
    #[default]
    Line,
    Inverted,
    Clock,
    InvertedClock,
    InputLow,
    ClockLow,
    OutputLow,
    EdgeClockHigh,
    NonLogic,
}

impl PinGraphicStyle {
    pub fn token(self) -> &'static str {
        match self {
            Self::Line => "line",
            Self::Inverted => "inverted",
            Self::Clock => "clock",
            Self::InvertedClock => "inverted_clock",
            Self::InputLow => "input_low",
            Self::ClockLow => "clock_low",
            Self::OutputLow => "output_low",
            Self::EdgeClockHigh => "edge_clock_high",
            Self::NonLogic => "non_logic",
        }
    }

    fn from_token(s: &str) -> Self {
        match s {
            "inverted" => Self::Inverted,
            "clock" => Self::Clock,
            "inverted_clock" => Self::InvertedClock,
            "input_low" => Self::InputLow,
            "clock_low" => Self::ClockLow,
            "output_low" => Self::OutputLow,
            "edge_clock_high" => Self::EdgeClockHigh,
            "non_logic" => Self::NonLogic,
            _ => Self::Line,
        }
    }

    pub fn has_invert_bubble(self) -> bool {
        matches!(self, Self::Inverted | Self::InvertedClock)
    }

    pub fn has_clock_wedge(self) -> bool {
        matches!(
            self,
            Self::Clock | Self::InvertedClock | Self::EdgeClockHigh
        )
    }
}

#[derive(Debug, Clone)]
pub struct SymbolPin {
    /// Pin number string (`"1"`, `"A7"`) — the wiring/netlist key.
    pub number: String,
    /// Pin function name (`"VCC"`, `"GPIO0"`); empty when unnamed (`"~"`).
    pub name: String,
    pub electrical: PinElectrical,
    pub style: PinGraphicStyle,
    /// Wire connection point (mm, world orientation: Y down).
    pub x: f32,
    pub y: f32,
    /// Inner end of pin stub at the symbol body (mm, world orientation).
    pub body_x: f32,
    pub body_y: f32,
    pub length_mm: f32,
    pub hidden: bool,
}

impl SymbolPin {
    /// Key used for wiring / pin layout (number, falling back to name).
    pub fn key(&self) -> &str {
        if self.number.is_empty() {
            &self.name
        } else {
            &self.number
        }
    }
}

/// Graphic fill mode (`(fill (type …))`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillMode {
    #[default]
    None,
    /// Fill with the outline (ink) color.
    Outline,
    /// Fill with the theme body-background color.
    Background,
}

/// One body graphic. `kind` is one of
/// `"line" | "polyline" | "rectangle" | "circle" | "arc" | "text"`.
/// Coordinates are file orientation (Y up), mm.
#[derive(Debug, Clone)]
pub struct SymbolGraphic {
    pub kind: String,
    pub start: Option<[f64; 2]>,
    /// Arc midpoint (three-point arc definition).
    pub mid: Option<[f64; 2]>,
    pub end: Option<[f64; 2]>,
    pub center: Option<[f64; 2]>,
    pub radius: Option<f64>,
    /// Polyline vertices.
    pub points: Vec<[f64; 2]>,
    pub fill: FillMode,
    /// Stroke width in mm (0 = renderer default).
    pub stroke_width_mm: f32,
    /// Text content for `kind == "text"` (position in `start`).
    pub text: Option<String>,
    pub text_size_mm: f32,
}

impl SymbolGraphic {
    pub(crate) fn empty(kind: &str) -> Self {
        Self {
            kind: kind.to_string(),
            start: None,
            mid: None,
            end: None,
            center: None,
            radius: None,
            points: Vec::new(),
            fill: FillMode::None,
            stroke_width_mm: 0.0,
            text: None,
            text_size_mm: 1.27,
        }
    }
}

impl SymbolLibFile {
    pub const EXTENSION: &'static str = "tokito_sym";
    /// External symbol library file extension (import converts to `.tokito_sym`).
    pub const IMPORT_SYM_EXT: &str = "kicad_sym";

    pub fn is_library_path(path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e == Self::EXTENSION || e == Self::IMPORT_SYM_EXT)
    }

    pub fn read(path: &Path) -> Result<Self, ParseError> {
        let text = std::fs::read_to_string(path).map_err(|e| ParseError {
            message: format!("read {}: {e}", path.display()),
        })?;
        Self::parse(&text)
    }

    /// Rewrite an imported library root tag to Tokito format for storage.
    pub fn normalize_to_tokito_format(text: &str) -> String {
        let trimmed = text.trim_start();
        if trimmed.starts_with("(kicad_symbol_lib") {
            trimmed.replacen("(kicad_symbol_lib", "(tokito_symbol_lib", 1)
        } else {
            text.to_string()
        }
    }

    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let root = super::sexpr::parse(text)?;
        let mut symbols = Vec::new();

        let Sexpr::List(lib_items) = &root else {
            return Err(ParseError {
                message: "expected symbol library root list".into(),
            });
        };

        if let Some((head, _)) = lib_items.first().and_then(|i| list_head(i)) {
            if head != "tokito_symbol_lib" && head != "kicad_symbol_lib" {
                return Err(ParseError {
                    message: format!("unsupported library root '{head}'"),
                });
            }
        }

        for item in lib_items {
            let Some((head, tail)) = list_head(item) else {
                continue;
            };
            if head != "symbol" {
                continue;
            }
            let Some(name) = tail.first().and_then(|s| s.as_atom()) else {
                continue;
            };
            symbols.push(parse_symbol(item, name));
        }

        if symbols.is_empty() {
            return Err(ParseError {
                message: "no symbols found in library file".into(),
            });
        }

        Ok(Self { symbols })
    }

    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }
}

fn parse_symbol(node: &Sexpr, name: &str) -> Symbol {
    // KiCad ids may be "Library:Name"; keep the short name.
    let short = name.rsplit(':').next().unwrap_or(name).to_string();

    let mut sym = Symbol {
        name: short.clone(),
        extends: None,
        power: false,
        pin_numbers_hidden: false,
        pin_names_hidden: false,
        pin_name_offset_mm: 0.508,
        unit_count: 1,
        graphics: Vec::new(),
        pins: Vec::new(),
        properties: Vec::new(),
    };

    let Sexpr::List(items) = node else {
        return sym;
    };

    for child in items {
        let Some((head, tail)) = list_head(child) else {
            continue;
        };
        match head {
            "extends" => {
                sym.extends = tail
                    .first()
                    .and_then(|s| s.as_atom())
                    .map(|s| s.to_string());
            }
            "power" => sym.power = true,
            "pin_numbers" => sym.pin_numbers_hidden = hide_flag(child, tail),
            "pin_names" => {
                sym.pin_names_hidden = hide_flag(child, tail);
                if let Some(off) = child
                    .child_list("offset")
                    .and_then(|o| list_head(o))
                    .and_then(|(_, t)| t.first())
                    .and_then(|s| s.as_atom())
                    .and_then(|s| s.parse::<f64>().ok())
                {
                    sym.pin_name_offset_mm = off as f32;
                }
            }
            "property" => {
                if let Some(prop) = property_from_list(child, tail) {
                    sym.properties.push(prop);
                }
            }
            "pin" => {
                if let Some(pin) = parse_pin(child, sym.pins.len()) {
                    sym.pins.push(pin);
                }
            }
            "symbol" => {
                // Unit sub-symbol `NAME_UNIT_STYLE` — load common unit (0) and
                // unit 1, body style ≤ 1 (skip DeMorgan alternates and higher
                // units so multi-unit parts don't pile up).
                let sub_name = tail.first().and_then(|s| s.as_atom()).unwrap_or("");
                if let Some(unit) = unit_index(sub_name) {
                    sym.unit_count = sym.unit_count.max(unit.min(u32::from(u8::MAX)) as u8);
                }
                if !unit_is_included(sub_name) {
                    continue;
                }
                collect_unit_items(child, &mut sym);
            }
            "line" | "polyline" | "rectangle" | "circle" | "arc" | "bezier" | "text" => {
                if let Some(g) = parse_graphic(child, head) {
                    sym.graphics.push(g);
                }
            }
            _ => {}
        }
    }

    sym
}

/// Pins and graphics from a unit sub-symbol (one nesting level).
fn collect_unit_items(unit_node: &Sexpr, sym: &mut Symbol) {
    let Sexpr::List(items) = unit_node else {
        return;
    };
    for child in items {
        let Some((head, _)) = list_head(child) else {
            continue;
        };
        match head {
            "pin" => {
                if let Some(pin) = parse_pin(child, sym.pins.len()) {
                    sym.pins.push(pin);
                }
            }
            "line" | "polyline" | "rectangle" | "circle" | "arc" | "bezier" | "text" => {
                if let Some(g) = parse_graphic(child, head) {
                    sym.graphics.push(g);
                }
            }
            _ => {}
        }
    }
}

/// `NAME_UNIT_STYLE` → include only unit ∈ {0, 1} and body style ∈ {0, 1}.
fn unit_is_included(sub_name: &str) -> bool {
    let mut parts = sub_name.rsplitn(3, '_');
    let style: Option<u32> = parts.next().and_then(|s| s.parse().ok());
    let unit: Option<u32> = parts.next().and_then(|s| s.parse().ok());
    match (unit, style) {
        (Some(u), Some(s)) => u <= 1 && s <= 1,
        // Not the NAME_U_S pattern — keep it (defensive for odd generators).
        _ => true,
    }
}

/// Unit index from a `NAME_UNIT_STYLE` sub-symbol name.
fn unit_index(sub_name: &str) -> Option<u32> {
    let mut parts = sub_name.rsplitn(3, '_');
    let _style: u32 = parts.next()?.parse().ok()?;
    parts.next()?.parse().ok()
}

/// `(hide)` atom, `hide` flag in tail, or `(hide yes)` child list.
fn hide_flag(node: &Sexpr, tail: &[Sexpr]) -> bool {
    if tail.iter().any(|t| t.as_atom() == Some("hide")) {
        return true;
    }
    if let Some(h) = node.child_list("hide") {
        if let Some((_, ht)) = list_head(h) {
            return ht.first().and_then(|s| s.as_atom()) != Some("no");
        }
    }
    false
}

fn parse_pin(node: &Sexpr, index: usize) -> Option<SymbolPin> {
    let Sexpr::List(items) = node else {
        return None;
    };

    let mut electrical = PinElectrical::Passive;
    let mut style = PinGraphicStyle::Line;
    // Leading atoms after "pin": electrical type then graphic style.
    let mut leading = items.iter().skip(1).map_while(|i| i.as_atom());
    if let Some(t) = leading.next() {
        electrical = PinElectrical::from_token(t);
    }
    if let Some(t) = leading.next() {
        style = PinGraphicStyle::from_token(t);
    }

    let mut at: Option<[f64; 2]> = None;
    let mut angle_deg: f64 = 0.0;
    let mut length: f32 = 2.54;
    let mut number = String::new();
    let mut name = String::new();
    let mut hidden = false;

    for child in items {
        if let Some((h, t)) = list_head(child) {
            match h {
                "at" => {
                    at = point_from_sexpr_tail(t);
                    if let Some(a) = t.get(2).and_then(|s| s.as_atom()) {
                        angle_deg = a.parse().unwrap_or(0.0);
                    }
                }
                "number" => {
                    if let Some(n) = t.first().and_then(|s| s.as_atom()) {
                        number = n.to_string();
                    }
                }
                "name" => {
                    if let Some(n) = t.first().and_then(|s| s.as_atom()) {
                        if n != "~" {
                            name = n.to_string();
                        }
                    }
                }
                "length" => {
                    if let Some(n) = t.first().and_then(|s| s.as_atom()) {
                        length = n.parse().unwrap_or(2.54) as f32;
                    }
                }
                "hide" => {
                    hidden = t.first().and_then(|s| s.as_atom()) != Some("no");
                }
                _ => {}
            }
        } else if child.as_atom() == Some("hide") {
            hidden = true;
        }
    }

    let [x, y] = at?;
    if number.is_empty() {
        number = format!("{}", index + 1);
    }
    let (bx, by, cx, cy) = pin_connection_and_body(x, y, angle_deg, f64::from(length));
    Some(SymbolPin {
        number,
        name,
        electrical,
        style,
        x: cx as f32,
        y: cy as f32,
        body_x: bx as f32,
        body_y: by as f32,
        length_mm: length,
        hidden,
    })
}

/// Pin connection at `(x,y)`; stub toward body along `angle` by `length`.
/// File coordinates are Y-up; output is world orientation (Y down).
fn pin_connection_and_body(x: f64, y: f64, angle_deg: f64, length: f64) -> (f64, f64, f64, f64) {
    let rad = angle_deg.to_radians();
    let bx = x + length * rad.cos();
    let by = y + length * rad.sin();
    (bx, -by, x, -y)
}

fn point_from_sexpr_tail(tail: &[Sexpr]) -> Option<[f64; 2]> {
    let x: f64 = tail
        .first()
        .and_then(|s| s.as_atom())
        .and_then(|s| s.parse().ok())?;
    let y: f64 = tail
        .get(1)
        .and_then(|s| s.as_atom())
        .and_then(|s| s.parse().ok())?;
    Some([x, y])
}

fn property_from_list(node: &Sexpr, tail: &[Sexpr]) -> Option<SymbolProperty> {
    let name = tail.first().and_then(|s| s.as_atom())?.to_string();
    let default_text = tail.get(1).and_then(|s| s.as_atom())?.to_string();
    let mut x_mm = 0.0_f32;
    let mut y_mm = 0.0_f32;
    let mut rot_deg = 0.0_f32;
    let mut hide = false;
    let mut font_h_mm = 1.27_f32;
    let mut font_w_mm = 1.27_f32;
    if let Sexpr::List(items) = node {
        for child in items {
            if let Some((h, t)) = list_head(child) {
                match h {
                    "at" => {
                        if let Some([x, y]) = point_from_sexpr_tail(t) {
                            x_mm = x as f32;
                            y_mm = y as f32;
                            rot_deg = t
                                .get(2)
                                .and_then(|s| s.as_atom())
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0.0) as f32;
                        }
                    }
                    "hide" => {
                        hide = t.first().and_then(|s| s.as_atom()) != Some("no");
                    }
                    "effects" => {
                        if let Some((fh, fw)) = font_size_from_effects(child) {
                            font_h_mm = fh;
                            font_w_mm = fw;
                        }
                        // Legacy: bare `hide` atom inside effects.
                        if let Sexpr::List(eff_items) = child {
                            if eff_items.iter().any(|i| i.as_atom() == Some("hide")) {
                                hide = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    Some(SymbolProperty {
        name,
        default_text,
        x_mm,
        y_mm,
        rot_deg,
        hide,
        font_h_mm,
        font_w_mm,
    })
}

fn font_size_from_effects(effects: &Sexpr) -> Option<(f32, f32)> {
    let Sexpr::List(items) = effects else {
        return None;
    };
    for child in items {
        if let Some((h, t)) = list_head(child) {
            if h == "font" {
                let h_mm = t
                    .first()
                    .and_then(|s| s.as_atom())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1.27) as f32;
                let w_mm = t
                    .get(1)
                    .and_then(|s| s.as_atom())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(h_mm as f64) as f32;
                // (size H W) lists; nested (size …) child list form.
                if let Some(size) = child.child_list("size") {
                    if let Some((_, st)) = list_head(size) {
                        let nh = st
                            .first()
                            .and_then(|s| s.as_atom())
                            .and_then(|s| s.parse::<f64>().ok());
                        let nw = st
                            .get(1)
                            .and_then(|s| s.as_atom())
                            .and_then(|s| s.parse::<f64>().ok());
                        if let Some(nh) = nh {
                            return Some((nh as f32, nw.unwrap_or(nh) as f32));
                        }
                    }
                }
                return Some((h_mm, w_mm));
            }
        }
    }
    None
}

fn parse_graphic(node: &Sexpr, kind: &str) -> Option<SymbolGraphic> {
    // Beziers are approximated by their control polygon as a polyline.
    let kind_out = if kind == "bezier" { "polyline" } else { kind };
    let mut g = SymbolGraphic::empty(kind_out);

    let Sexpr::List(items) = node else {
        return None;
    };

    if kind == "text" {
        // (text "CONTENT" (at X Y A) (effects …))
        g.text = items
            .get(1)
            .and_then(|s| s.as_atom())
            .map(|s| s.to_string());
        for child in items {
            if let Some((h, t)) = list_head(child) {
                match h {
                    "at" => g.start = point_from_sexpr_tail(t),
                    "effects" => {
                        if let Some((fh, _)) = font_size_from_effects(child) {
                            g.text_size_mm = fh;
                        }
                    }
                    _ => {}
                }
            }
        }
        return g.start.map(|_| g);
    }

    for child in items {
        if let Some((h, t)) = list_head(child) {
            match h {
                "start" => g.start = child.as_point(),
                "mid" => g.mid = child.as_point(),
                "end" => g.end = child.as_point(),
                "center" => g.center = child.as_point(),
                "radius" => g.radius = child.as_f64_tail(),
                "pts" => {
                    if let Sexpr::List(pt_items) = child {
                        for pt in pt_items {
                            if let Some((ph, pt_tail)) = list_head(pt) {
                                if ph == "xy" {
                                    if let Some(p) = point_from_sexpr_tail(pt_tail) {
                                        g.points.push(p);
                                    }
                                }
                            }
                        }
                    }
                }
                "fill" => {
                    let fill_type = child
                        .child_list("type")
                        .and_then(|tn| list_head(tn))
                        .and_then(|(_, tt)| tt.first())
                        .and_then(|s| s.as_atom());
                    g.fill = match fill_type {
                        Some("outline") => FillMode::Outline,
                        Some("background") => FillMode::Background,
                        _ => FillMode::None,
                    };
                }
                "stroke" => {
                    if let Some(w) = child
                        .child_list("width")
                        .and_then(|wn| list_head(wn))
                        .and_then(|(_, wt)| wt.first())
                        .and_then(|s| s.as_atom())
                        .and_then(|s| s.parse::<f64>().ok())
                    {
                        g.stroke_width_mm = w as f32;
                    }
                }
                _ => {
                    let _ = t;
                }
            }
        }
    }

    match g.kind.as_str() {
        "line" => (g.start.is_some() && g.end.is_some()).then_some(g),
        "polyline" => (g.points.len() >= 2).then_some(g),
        "rectangle" => (g.start.is_some() && g.end.is_some()).then_some(g),
        "circle" => (g.center.is_some() && (g.radius.is_some() || g.start.is_some())).then_some(g),
        "arc" => (g.start.is_some() && g.end.is_some() && (g.mid.is_some() || g.center.is_some()))
            .then_some(g),
        _ => Some(g),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mcp6002_pins_and_graphics() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../assets/base-symbols/Interface/MCP6002.tokito_sym");
        if !path.exists() {
            return;
        }
        let lib = SymbolLibFile::read(&path).expect("parse MCP6002");
        let sym = lib
            .symbols()
            .iter()
            .find(|s| s.name == "MCP6002")
            .expect("sym");
        assert!(
            !sym.graphics.is_empty() || !sym.pins.is_empty(),
            "graphics={} pins={}",
            sym.graphics.len(),
            sym.pins.len()
        );
        assert_eq!(sym.pins.len(), 8);
    }

    #[test]
    fn parses_import_symbol_lib_root() {
        let text = r#"(kicad_symbol_lib
	(version 20220914)
	(symbol "Device:R"
		(pin passive line
			(at 0 3.81 270)
			(length 1.27)
			(name "~" (effects (font (size 1.27 1.27))))
			(number "2" (effects (font (size 1.27 1.27))))
		)
		(pin passive line
			(at 0 -3.81 90)
			(length 1.27)
			(name "~" (effects (font (size 1.27 1.27))))
			(number "1" (effects (font (size 1.27 1.27))))
		)
		(property "Reference" "R"
			(at 2.032 0 90)
			(effects (font (size 1.27 1.27)))
		)
	)
)"#;
        let lib = SymbolLibFile::parse(text).expect("import root");
        assert_eq!(lib.symbols().len(), 1);
        let sym = &lib.symbols()[0];
        assert_eq!(sym.name, "R");
        assert_eq!(sym.pins.len(), 2);
        assert!(sym.pins.iter().all(|p| p.name.is_empty()));
        assert!(sym
            .pins
            .iter()
            .all(|p| p.electrical == PinElectrical::Passive));
    }

    #[test]
    fn parses_resistor_graphics() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../assets/base-symbols/Device/R.tokito_sym");
        if !path.exists() {
            return;
        }
        let lib = SymbolLibFile::read(&path).expect("parse R");
        assert!(!lib.symbols().is_empty());
        let sym = &lib.symbols()[0];
        assert!(sym.graphics.iter().any(|g| g.kind == "rectangle"));
        assert!(sym.pin_numbers_hidden, "Device:R hides pin numbers");
        let value = sym
            .properties
            .iter()
            .find(|p| p.name == "Value")
            .expect("Value property");
        assert_eq!(value.default_text, "R");
        assert!((value.y_mm - 0.0).abs() < 0.01);
    }

    #[test]
    fn parses_pin_electrical_and_style() {
        let text = r#"(kicad_symbol_lib
	(symbol "X"
		(pin power_in line (at 0 5.08 270) (length 2.54)
			(name "VCC" (effects (font (size 1.27 1.27))))
			(number "14" (effects (font (size 1.27 1.27)))))
		(pin output inverted (at 7.62 0 180) (length 2.54)
			(name "Y" (effects (font (size 1.27 1.27))))
			(number "3" (effects (font (size 1.27 1.27)))))
	)
)"#;
        let lib = SymbolLibFile::parse(text).expect("parse");
        let sym = &lib.symbols()[0];
        let vcc = sym.pins.iter().find(|p| p.number == "14").unwrap();
        assert_eq!(vcc.electrical, PinElectrical::PowerIn);
        assert_eq!(vcc.name, "VCC");
        let y = sym.pins.iter().find(|p| p.number == "3").unwrap();
        assert_eq!(y.style, PinGraphicStyle::Inverted);
        assert!(y.style.has_invert_bubble());
    }

    #[test]
    fn skips_higher_units_and_demorgan_bodies() {
        let text = r#"(kicad_symbol_lib
	(symbol "OP"
		(symbol "OP_1_1"
			(pin input line (at -7.62 2.54 0) (length 2.54)
				(number "3" (effects (font (size 1.27 1.27))))))
		(symbol "OP_2_1"
			(pin input line (at -7.62 2.54 0) (length 2.54)
				(number "5" (effects (font (size 1.27 1.27))))))
		(symbol "OP_1_2"
			(pin input line (at -7.62 -2.54 0) (length 2.54)
				(number "99" (effects (font (size 1.27 1.27))))))
	)
)"#;
        let lib = SymbolLibFile::parse(text).expect("parse");
        let sym = &lib.symbols()[0];
        let numbers: Vec<&str> = sym.pins.iter().map(|p| p.number.as_str()).collect();
        assert_eq!(numbers, vec!["3"], "only unit 1 / body 1 pins load");
        assert_eq!(sym.unit_count, 2, "unit count reflects the source symbol");
    }

    #[test]
    fn parses_three_point_arc_and_fill() {
        let text = r#"(kicad_symbol_lib
	(symbol "A"
		(arc (start -2.54 0) (mid 0 2.54) (end 2.54 0)
			(stroke (width 0.254) (type default))
			(fill (type none)))
		(rectangle (start -1 -1) (end 1 1)
			(stroke (width 0.254) (type default))
			(fill (type background)))
	)
)"#;
        let lib = SymbolLibFile::parse(text).expect("parse");
        let sym = &lib.symbols()[0];
        let arc = sym.graphics.iter().find(|g| g.kind == "arc").unwrap();
        assert_eq!(arc.mid, Some([0.0, 2.54]));
        let rect = sym.graphics.iter().find(|g| g.kind == "rectangle").unwrap();
        assert_eq!(rect.fill, FillMode::Background);
    }

    #[test]
    fn parses_polyline_as_single_graphic() {
        let text = r#"(kicad_symbol_lib
	(symbol "GNDish"
		(polyline
			(pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27))
			(stroke (width 0) (type default))
			(fill (type none)))
	)
)"#;
        let lib = SymbolLibFile::parse(text).expect("parse");
        let sym = &lib.symbols()[0];
        let poly = sym.graphics.iter().find(|g| g.kind == "polyline").unwrap();
        assert_eq!(poly.points.len(), 6);
    }
}
