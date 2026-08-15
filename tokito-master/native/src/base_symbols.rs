//! Runtime symbol library for canvas rendering.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use tokito::models::MirrorMode;

use crate::canvas::{pin_pitch_world, sch_world_per_mm, Viewport, SCH_FIELD_FONT_MM};
use crate::component_value;
use crate::symbol_format::{FillMode, Symbol, SymbolGraphic, SymbolLibFile, SymbolPin};
use crate::symbols_draw::{self, CompKind};

/// Paint a library symbol on the schematic canvas (mm-accurate, shared with pin layout).
pub struct CanvasSymbolPaint<'a> {
    pub painter: &'a Painter,
    pub viewport: &'a Viewport,
    pub origin: Pos2,
    pub sym_pos: Pos2,
    pub rot_deg: f32,
    pub mirror: MirrorMode,
    pub ink: Color32,
    pub outline: Color32,
    pub stroke_px: f32,
    /// Body background fill (`(fill (type background))`).
    pub body_fill: Color32,
    /// Muted ink for pin numbers / names.
    pub pin_text_ink: Color32,
}

/// Place-panel / list-row symbol thumbnail (fits library geometry into a rect).
pub struct PreviewSymbolPaint<'a> {
    pub painter: &'a Painter,
    pub rect: Rect,
    pub ink: Color32,
    pub outline: Color32,
    pub body_fill: Color32,
    pub pin_text_ink: Color32,
    pub stroke_px: f32,
}

impl<'a> PreviewSymbolPaint<'a> {
    pub fn from_tokens(painter: &'a Painter, rect: Rect, tokens: &tokito_ui::Tokens) -> Self {
        Self {
            painter,
            rect,
            ink: tokens.sym_ink,
            outline: tokens.sym_outline,
            body_fill: tokens.sym_body_fill,
            pin_text_ink: tokens.text_3,
            stroke_px: 1.35,
        }
    }
}

#[derive(Clone, Copy)]
pub struct SymbolPaintSpec {
    pub pivot: Pos2,
    pub lw: f32,
    pub lh: f32,
    pub rot_deg: f32,
    pub kind: CompKind,
    pub ink: Color32,
    pub stroke_px: f32,
    pub outline: Color32,
}

impl SymbolPaintSpec {
    pub fn new(
        pivot: Pos2,
        lw: f32,
        lh: f32,
        rot_deg: f32,
        kind: CompKind,
        ink: Color32,
        stroke_px: f32,
        outline: Color32,
    ) -> Self {
        Self {
            pivot,
            lw,
            lh,
            rot_deg,
            kind,
            ink,
            stroke_px,
            outline,
        }
    }
}

/// Curated symbols warm-resolved from the catalog at [`BaseSymbolLibrary::open`]
/// so the default-pick helpers (`default_for_prefix`,
/// `resolve_symbol_name_for_kind`) and the AI placement path have geometry
/// immediately. Everything else resolves lazily via [`BaseSymbolLibrary::
/// ensure_resolved`] (placed symbols, per-frame) or the Place panel's catalog
/// search. These ids are expected to exist in the hosted Tokito catalog.
const COMMON_SYMBOL_IDS: &[&str] = &[
    "Device:R",
    "Device:C",
    "Device:L",
    "Device:D",
    "Device:D_Schottky",
    "Device:D_Zener",
    "Device:LED",
    "Device:Battery",
    "Device:Crystal",
    "Device:Fuse",
    "Amplifier_Operational:LM358",
    "Transistor_BJT:BC547",
    "Connector_Generic:Conn_01x02",
    "Connector_Generic:Conn_01x04",
    "Regulator_Linear:LM7805_TO220",
    "Switch:SW_SPST",
    "Switch:SW_Push",
];

/// Fixed schematic annotations that do not come from the hosted KiCad catalog.
/// The MCP catalog owns real part symbols; these `aux:` symbols are Tokito's
/// local KiCad-style helpers for labels and power ports.
const AUXILIARY_SYMBOLS: &str = r##"(kicad_symbol_lib
  (symbol "Power_GND"
    (power)
    (pin_numbers hide)
    (pin_names (offset 0) hide)
    (property "Reference" "#PWR" (at 0 0 0) (effects (font (size 1.27 1.27)) hide))
    (property "Value" "GND" (at 0 2.54 0) (effects (font (size 1.27 1.27)) hide))
    (symbol "Power_GND_0_1"
      (polyline (pts (xy 0 0) (xy 0 -1.27)) (stroke (width 0) (type default)) (fill (type none)))
      (polyline (pts (xy -1.27 -1.27) (xy 1.27 -1.27)) (stroke (width 0) (type default)) (fill (type none)))
      (polyline (pts (xy -0.762 -1.778) (xy 0.762 -1.778)) (stroke (width 0) (type default)) (fill (type none)))
      (polyline (pts (xy -0.254 -2.286) (xy 0.254 -2.286)) (stroke (width 0) (type default)) (fill (type none)))
    )
    (pin power_in line (at 0 0 270) (length 0)
      (name "GND" (effects (font (size 1.27 1.27))))
      (number "1" (effects (font (size 1.27 1.27)))))
  )
  (symbol "Power_VCC"
    (power)
    (pin_numbers hide)
    (pin_names (offset 0) hide)
    (property "Reference" "#PWR" (at 0 0 0) (effects (font (size 1.27 1.27)) hide))
    (property "Value" "VCC" (at 0 2.54 0) (effects (font (size 1.27 1.27)) hide))
    (symbol "Power_VCC_0_1"
      (polyline (pts (xy 0 0) (xy 0 1.27)) (stroke (width 0) (type default)) (fill (type none)))
      (polyline (pts (xy -1.27 1.27) (xy 0 2.286) (xy 1.27 1.27)) (stroke (width 0) (type default)) (fill (type none)))
    )
    (pin power_in line (at 0 0 90) (length 0)
      (name "VCC" (effects (font (size 1.27 1.27))))
      (number "1" (effects (font (size 1.27 1.27)))))
  )
  (symbol "Power_VCC_3V3"
    (extends "Power_VCC")
    (property "Reference" "#PWR" (at 0 0 0) (effects (font (size 1.27 1.27)) hide))
    (property "Value" "+3V3" (at 0 2.54 0) (effects (font (size 1.27 1.27)) hide))
  )
  (symbol "Label_Global"
    (pin_numbers hide)
    (pin_names (offset 0) hide)
    (symbol "Label_Global_0_1"
      (polyline (pts (xy 0 0) (xy -0.635 0.635) (xy -3.81 0.635) (xy -3.81 -0.635) (xy -0.635 -0.635) (xy 0 0)) (stroke (width 0) (type default)) (fill (type none)))
    )
    (pin passive line (at 0 0 180) (length 0)
      (name "1" (effects (font (size 1.27 1.27))))
      (number "1" (effects (font (size 1.27 1.27)))))
  )
  (symbol "Label_Local"
    (pin_numbers hide)
    (pin_names (offset 0) hide)
    (symbol "Label_Local_0_1"
      (polyline (pts (xy 0 0) (xy -2.54 1.016) (xy -2.54 -1.016) (xy 0 0)) (stroke (width 0) (type default)) (fill (type none)))
    )
    (pin passive line (at 0 0 180) (length 0)
      (name "1" (effects (font (size 1.27 1.27))))
      (number "1" (effects (font (size 1.27 1.27)))))
  )
  (symbol "Label_Hierarchical"
    (pin_numbers hide)
    (pin_names (offset 0) hide)
    (symbol "Label_Hierarchical_0_1"
      (rectangle (start 0 0.762) (end 3.81 -0.762) (stroke (width 0) (type default)) (fill (type none)))
    )
    (pin passive line (at 0 0 180) (length 0)
      (name "1" (effects (font (size 1.27 1.27))))
      (number "1" (effects (font (size 1.27 1.27)))))
  )
)"##;

/// Normalize a pin token for tolerant matching: case- and whitespace-
/// insensitive, and with the common `Pin_`/`Pin-`/`Pin ` prefix stripped.
fn normalize_pin_token(token: &str) -> String {
    let t = token.trim().to_ascii_lowercase();
    for prefix in ["pin_", "pin-", "pin ", "pin"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            if !rest.is_empty() && rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return rest.to_string();
            }
        }
    }
    t
}

/// Outcome of resolving a symbol for placement.
///
/// `unresolved_request` is the load-bearing field: it is `Some(id)` exactly
/// when a specific part was asked for and is unavailable, which the caller
/// must surface rather than paper over with a generic (tokito#323).
#[derive(Debug, Clone, Default)]
pub struct ResolvedPlacement {
    pub symbol_id: Option<String>,
    pub pin_layout: Vec<(String, f32, f32)>,
    pub unresolved_request: Option<String>,
}

impl ResolvedPlacement {
    fn found(symbol_id: String, pin_layout: Vec<(String, f32, f32)>) -> Self {
        Self {
            symbol_id: Some(symbol_id),
            pin_layout,
            unresolved_request: None,
        }
    }
}

pub struct BaseSymbolLibrary {
    /// Warm cache of resolved symbols, keyed by full `lib:name`. `RefCell` so
    /// a read (`symbol`, `pin_layout_for`, render) can lazily resolve a missing
    /// symbol from the catalog without threading `&mut` through every caller.
    by_full_name: std::cell::RefCell<HashMap<String, Symbol>>,
    /// Exact source text for generated or document-embedded symbols. Parsed
    /// geometry is used for rendering, but persistence must not normalize away
    /// compiler bytes that define the immutable generated revision.
    exact_text: std::cell::RefCell<HashMap<String, String>>,
    /// Short-name → full-name index, populated for the warm set + user symbols
    /// (used by the curated default-pick helpers). Lazily-resolved catalog
    /// symbols are looked up by full name and don't need an entry here.
    by_short_name: HashMap<String, String>,
    /// Remote-backed ephemeral LRU symbol store — the render path's source of
    /// geometry after de-bundling (#149). `None` when no backend was attached
    /// (tests / user-imported-symbols-only), in which case only the warm cache
    /// and any user symbols are available. The server resolves `extends`
    /// chains, so fetched symbols arrive fully merged.
    store: Option<tokito_catalog::RemoteSymbolStore>,
    /// Total symbols searchable in the library. Best-effort (`0` until a
    /// remote `list_libraries` succeeds) — for an honest count in the UI, not
    /// the warm-cache length.
    library_total: std::cell::Cell<usize>,
    /// Ids a blocking placement resolve has already failed on. Without this a
    /// slow or unreachable catalog costs the full request timeout EVERY time —
    /// once per symbol in an AI batch, and again on every enrichment pass —
    /// because a failure caches nothing. Placement consults this first and goes
    /// straight to the placeholder path (tokito#323).
    failed_resolves: std::cell::RefCell<std::collections::HashSet<String>>,
    /// When the last blocking resolve failed. While the catalog looks down, a
    /// batch must not pay one timeout per part: the first failure suppresses
    /// blocking for every other part in the same burst.
    last_resolve_failure: std::cell::Cell<Option<std::time::Instant>>,
}

/// How long after a failed blocking resolve to skip blocking entirely and take
/// the placeholder path. Long enough that one AI batch pays at most one
/// timeout; short enough that a transient blip self-heals.
const RESOLVE_FAILURE_BACKOFF: std::time::Duration = std::time::Duration::from_secs(20);

impl BaseSymbolLibrary {
    /// Split a stable symbol id into its catalog library and symbol name.
    ///
    /// Generated libraries are namespaced (`generated:<manufacturer>`), so
    /// splitting at the first colon silently turns the manufacturer into part
    /// of the symbol name. The symbol name itself may not contain a colon;
    /// therefore the final separator is the canonical boundary for both
    /// official and generated identities.
    fn split_symbol_id(full_name: &str) -> Option<(&str, &str)> {
        let (lib, name) = full_name.rsplit_once(':')?;
        (!lib.is_empty() && !name.is_empty()).then_some((lib, name))
    }

    fn valid_catalog_library_id(lib: &str) -> bool {
        if let Some(manufacturer) = lib.strip_prefix("generated:") {
            !manufacturer.is_empty() && !manufacturer.contains(':')
        } else {
            !lib.is_empty() && !lib.contains(':')
        }
    }

    /// Open the library over an optional remote symbol `store`. Geometry is
    /// resolved lazily from the store on first render (no startup network),
    /// so this never blocks; pass `None` for a user-symbols-only library.
    pub fn open(store: Option<tokito_catalog::RemoteSymbolStore>) -> anyhow::Result<Self> {
        let mut lib = Self {
            by_full_name: std::cell::RefCell::new(HashMap::new()),
            exact_text: std::cell::RefCell::new(HashMap::new()),
            by_short_name: HashMap::new(),
            store,
            library_total: std::cell::Cell::new(0),
            failed_resolves: std::cell::RefCell::new(std::collections::HashSet::new()),
            last_resolve_failure: std::cell::Cell::new(None),
        };
        // Index the curated common ids by short name only — NO fetch. Geometry
        // resolves lazily from the store on first render; the default-pick
        // helpers just need the short→full mapping.
        for id in COMMON_SYMBOL_IDS {
            if let Some((_, name)) = id.split_once(':') {
                lib.by_short_name
                    .entry(name.to_string())
                    .or_insert_with(|| (*id).to_string());
            }
        }
        lib.load_auxiliary_symbols();
        // User-imported symbols are the only on-disk source.
        let user = crate::symbol_library::user_symbols_root();
        if user.is_dir() {
            let _ = lib.load_directory(&user);
        }
        // An empty warm cache is fine now — symbols stream in from the store.
        lib.resolve_extends();
        Ok(lib)
    }

    /// Total symbols searchable in the library — `0` until known. Non-blocking
    /// (returns the cached count); populate it off the UI thread via
    /// [`Self::refresh_library_size`]. The Place panel only shows the count
    /// when it's `> 0`.
    pub fn library_size(&self) -> usize {
        self.library_total.get()
    }

    /// Background symbol fetches in flight right now. The App nudges a repaint
    /// while this is `> 0` so lazily-resolved symbols appear as they land.
    pub fn pending_fetches(&self) -> usize {
        self.store.as_ref().map(|s| s.pending()).unwrap_or(0)
    }

    /// One-shot blocking fetch of the catalog total from the remote
    /// `list_libraries`, cached for the session. Call sparingly off the
    /// render path (e.g. once when the Place panel first opens) — it does a
    /// network round-trip. No-op once known or with no store.
    pub fn refresh_library_size(&self) {
        if self.library_total.get() > 0 {
            return;
        }
        if let Some(store) = self.store.as_ref() {
            let n = store.library_size_blocking();
            if n > 0 {
                self.library_total.set(n);
            }
        }
    }

    /// Resolve a `lib:name` symbol from the remote store (non-blocking). A miss
    /// returns `None` and spawns a background fetch — the caller renders a
    /// placeholder until the geometry lands (then the store triggers a repaint).
    fn resolve_from_catalog(&self, full_name: &str) -> Option<Symbol> {
        let (lib, name) = Self::split_symbol_id(full_name)?;
        let resolved = self.store.as_ref()?.get(lib, name)?;
        if let Some(text) = resolved.tokito_sym.as_ref() {
            self.exact_text
                .borrow_mut()
                .insert(full_name.to_string(), text.clone());
        }
        Some(crate::symbol_catalog::convert_symbol(&resolved))
    }

    /// Resolve a `lib:name` symbol from the remote store, waiting for the
    /// hosted catalog. Use only for user-triggered operations that must produce
    /// complete artifacts (export/save), never for per-frame painting.
    fn resolve_from_catalog_blocking(&self, full_name: &str) -> Option<Symbol> {
        let (lib, name) = Self::split_symbol_id(full_name)?;
        let resolved = self.store.as_ref()?.resolve_blocking(lib, name).ok()??;
        if let Some(text) = resolved.tokito_sym.as_ref() {
            self.exact_text
                .borrow_mut()
                .insert(full_name.to_string(), text.clone());
        }
        Some(crate::symbol_catalog::convert_symbol(&resolved))
    }

    /// Lazily resolve a `lib:name` symbol into the warm cache if not already
    /// present. Returns true if the symbol is available afterwards. Interior
    /// mutability keeps this `&self`, so it's safe to call on any read path
    /// (and every frame for every placed symbol — it's a cheap hit once warm).
    pub fn ensure_resolved(&self, full_name: &str) -> bool {
        if self.by_full_name.borrow().contains_key(full_name) {
            return true;
        }
        let Some(sym) = self.resolve_from_catalog(full_name) else {
            return false;
        };
        self.by_full_name
            .borrow_mut()
            .insert(full_name.to_string(), sym);
        true
    }

    /// Insert geometry already returned by an exact catalog identity resolve.
    ///
    /// This performs only deterministic conversion and cache publication; it
    /// never performs network I/O, so a background job's result can safely be
    /// applied on the egui thread without issuing a second symbol request.
    pub fn insert_resolved(&self, resolved: &tokito_catalog::ResolvedSymbol) -> Option<String> {
        let lib = resolved.lib.trim();
        let name = resolved.name.trim();
        if !Self::valid_catalog_library_id(lib) || name.is_empty() || name.contains(':') {
            return None;
        }
        let full_name = format!("{lib}:{name}");
        self.by_full_name.borrow_mut().insert(
            full_name.clone(),
            crate::symbol_catalog::convert_symbol(resolved),
        );
        if let Some(text) = resolved.tokito_sym.as_ref() {
            self.exact_text
                .borrow_mut()
                .insert(full_name.clone(), text.clone());
        }
        self.failed_resolves.borrow_mut().remove(&full_name);
        Some(full_name)
    }

    /// Exact library text to embed in a design. Generated revisions retain the
    /// compiler bytes received from MCP; ordinary catalog symbols fall back to
    /// deterministic serialization of their parsed geometry.
    pub fn symbol_text(&self, full_name: &str) -> Option<String> {
        self.ensure_resolved(full_name);
        if let Some(text) = self.exact_text.borrow().get(full_name) {
            return Some(text.clone());
        }
        self.by_full_name
            .borrow()
            .get(full_name)
            .map(crate::symbol_format::symbol_to_library_text)
    }

    /// The part's wiring keys as `number` or `number:name`, for the planner's
    /// context.
    ///
    /// Without this the planner knows a part's identity but not its interface,
    /// so it invents pin identifiers for its connect ops — `Pin_1..Pin_6` for a
    /// header keyed `1..6`, `SHIELD` for the pin keyed `SH` — and those
    /// connections bind to nothing. Handing over the real list makes an
    /// unnameable pin structurally impossible instead of merely repairable
    /// afterwards (tokito#323).
    ///
    /// Deliberately NON-blocking: this runs on the UI thread while a message is
    /// composed, so a cold symbol contributes no pins rather than stalling the
    /// composer. Placement resolves blocking, so a part in use is already warm.
    pub fn pin_keys_for(&self, full_name: &str) -> Vec<String> {
        let Some(symbol) = self.symbol(full_name) else {
            return vec![];
        };
        symbol
            .pins
            .iter()
            .map(|pin| {
                let key = pin.key();
                if pin.name.is_empty() || pin.name == key {
                    key.to_string()
                } else {
                    format!("{key}:{}", pin.name)
                }
            })
            .collect()
    }

    /// Canonical wiring key for a pin the planner NAMED, tolerating the
    /// conventions models actually emit.
    ///
    /// The wiring key is a pin's number (falling back to its name), but a
    /// planner routinely writes `Pin_1` for `1`, or a pin's FUNCTION name
    /// (`SHIELD`) where the key is its number (`SH`). Those are real,
    /// resolvable intents — not errors — and the catalog symbol holds both
    /// halves, so match them here instead of dropping the connection or asking
    /// the model to guess again (tokito#323).
    pub fn canonical_pin_key(&self, symbol_id: &str, requested: &str) -> Option<String> {
        let want = normalize_pin_token(requested);
        if want.is_empty() {
            return None;
        }
        let symbol = self.symbol(symbol_id)?;
        if let Some(pin) = symbol
            .pins
            .iter()
            .find(|p| normalize_pin_token(p.key()) == want)
        {
            return Some(pin.key().to_string());
        }
        symbol
            .pins
            .iter()
            .find(|p| !p.name.is_empty() && normalize_pin_token(&p.name) == want)
            .map(|p| p.key().to_string())
    }

    /// Whether a blocking placement resolve is worth attempting for `id`.
    ///
    /// A blocking resolve costs a full request timeout when the catalog is
    /// slow or unreachable, and a failure caches nothing — so without this an
    /// AI batch pays that timeout once per part, and every later enrichment
    /// pass pays it again. One failure suppresses blocking for the whole burst
    /// (tokito#323).
    fn should_block_for_resolve(&self, id: &str) -> bool {
        if self.failed_resolves.borrow().contains(id) {
            return false;
        }
        match self.last_resolve_failure.get() {
            Some(at) => at.elapsed() >= RESOLVE_FAILURE_BACKOFF,
            None => true,
        }
    }

    /// Blocking resolve for a PLACEMENT decision, bounded by negative caching.
    ///
    /// Returns false without touching the network when this id already failed,
    /// or when any resolve failed recently — the caller then takes the
    /// placeholder path instead of freezing the UI once per part.
    fn resolve_for_placement_blocking(&self, id: &str) -> bool {
        if self.by_full_name.borrow().contains_key(id) {
            return true;
        }
        if !self.should_block_for_resolve(id) {
            return false;
        }
        if self.ensure_resolved_blocking(id) {
            return true;
        }
        self.failed_resolves.borrow_mut().insert(id.to_string());
        self.last_resolve_failure
            .set(Some(std::time::Instant::now()));
        false
    }

    /// Blocking version of [`Self::ensure_resolved`] for export/save paths.
    pub fn ensure_resolved_blocking(&self, full_name: &str) -> bool {
        if self.by_full_name.borrow().contains_key(full_name) {
            return true;
        }
        let Some(sym) = self.resolve_from_catalog_blocking(full_name) else {
            return false;
        };
        self.by_full_name
            .borrow_mut()
            .insert(full_name.to_string(), sym);
        true
    }

    /// Merge `(extends "Parent")` graphics/pins and apply fallbacks for empty symbols.
    fn resolve_extends(&mut self) {
        for _ in 0..12 {
            let keys: Vec<String> = self.by_full_name.borrow().keys().cloned().collect();
            let mut changed = false;
            for key in keys {
                let empty = self
                    .by_full_name
                    .borrow()
                    .get(&key)
                    .is_some_and(|s| s.graphics.is_empty() && s.pins.is_empty());
                if !empty {
                    continue;
                }
                let Some(ext) = self
                    .by_full_name
                    .borrow()
                    .get(&key)
                    .and_then(|s| s.extends.clone())
                else {
                    continue;
                };
                let Some(parent_key) = self.find_symbol_key(&ext).or_else(|| {
                    Self::fallback_template_for_key(&key).and_then(|tpl| self.find_symbol_key(tpl))
                }) else {
                    continue;
                };
                let Some(parent) = self.by_full_name.borrow().get(&parent_key).cloned() else {
                    continue;
                };
                if parent.graphics.is_empty() && parent.pins.is_empty() {
                    continue;
                }
                if let Some(sym) = self.by_full_name.borrow_mut().get_mut(&key) {
                    sym.graphics = parent.graphics.clone();
                    sym.pins = parent.pins.clone();
                    sym.pin_numbers_hidden = parent.pin_numbers_hidden;
                    sym.pin_names_hidden = parent.pin_names_hidden;
                    sym.pin_name_offset_mm = parent.pin_name_offset_mm;
                    if sym.properties.is_empty() {
                        sym.properties = parent.properties.clone();
                    }
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let keys: Vec<String> = self.by_full_name.borrow().keys().cloned().collect();
        for key in keys {
            let empty = self
                .by_full_name
                .borrow()
                .get(&key)
                .is_some_and(|s| s.graphics.is_empty() && s.pins.is_empty());
            if !empty {
                continue;
            }
            let Some(tpl) = Self::fallback_template_for_key(&key) else {
                continue;
            };
            let Some(tpl_key) = self.find_symbol_key(tpl) else {
                continue;
            };
            let Some(src) = self.by_full_name.borrow().get(&tpl_key).cloned() else {
                continue;
            };
            if src.graphics.is_empty() && src.pins.is_empty() {
                continue;
            }
            if let Some(sym) = self.by_full_name.borrow_mut().get_mut(&key) {
                sym.graphics = src.graphics;
                sym.pins = src.pins;
                sym.pin_numbers_hidden = src.pin_numbers_hidden;
                sym.pin_names_hidden = src.pin_names_hidden;
                sym.pin_name_offset_mm = src.pin_name_offset_mm;
                if sym.properties.is_empty() {
                    sym.properties = src.properties.clone();
                }
            }
        }
    }

    fn find_symbol_key(&self, short_or_full: &str) -> Option<String> {
        if self.by_full_name.borrow().contains_key(short_or_full) {
            return Some(short_or_full.to_string());
        }
        if let Some(full) = self.by_short_name.get(short_or_full) {
            return Some(full.clone());
        }
        let suffix = format!(":{short_or_full}");
        self.by_full_name
            .borrow()
            .keys()
            .find(|k| k.ends_with(&suffix))
            .cloned()
    }

    fn fallback_template_for_key(full_key: &str) -> Option<&'static str> {
        let lib = full_key.split(':').next().unwrap_or("");
        match lib {
            "Amplifier_Operational" | "Amplifier_Instrumentation" => {
                Some("Amplifier_Operational:LM2904")
            }
            "Diode" => Some("Device:D"),
            _ => None,
        }
    }

    pub fn contains(&self, full_name: &str) -> bool {
        self.ensure_resolved(full_name)
    }

    /// The resolved symbol, lazily fetched from the catalog on a cache miss.
    /// Returns an owned clone (the cache is behind a `RefCell`).
    pub fn symbol(&self, full_name: &str) -> Option<Symbol> {
        self.ensure_resolved(full_name);
        self.by_full_name.borrow().get(full_name).cloned()
    }

    /// Resolved symbol for complete artifacts. Unlike [`Self::symbol`], this
    /// waits for the MCP catalog on a cold cache instead of starting a
    /// background fetch and returning a placeholder-ready miss.
    pub fn symbol_blocking(&self, full_name: &str) -> Option<Symbol> {
        self.ensure_resolved_blocking(full_name);
        self.by_full_name.borrow().get(full_name).cloned()
    }

    /// Borrow a resolved symbol without cloning (lazily resolves on a miss).
    /// The guard borrows the cache, so don't hold it across a call that
    /// resolves a *different* symbol. Use on hot paths (per-frame render).
    pub fn symbol_ref(&self, full_name: &str) -> Option<std::cell::Ref<'_, Symbol>> {
        self.ensure_resolved(full_name);
        std::cell::Ref::filter_map(self.by_full_name.borrow(), |m| m.get(full_name)).ok()
    }

    /// Default **Value** from library property or heuristic from symbol id.
    pub fn default_value_for(&self, full_name: &str) -> String {
        if let Some(sym) = self.symbol(full_name) {
            if let Some(prop) = sym.properties.iter().find(|p| p.name == "Value") {
                if !prop.default_text.is_empty() {
                    return prop.default_text.clone();
                }
            }
        }
        component_value::default_value_for_library_id(full_name)
    }

    /// Metadata copied from the canonical library symbol into a placed
    /// document symbol. Keeping it on the instance makes BOM generation and
    /// downstream exports independent of catalog availability after reopen.
    pub fn placement_metadata_for(
        &self,
        full_name: &str,
    ) -> (Option<String>, BTreeMap<String, String>) {
        let Some(sym) = self.symbol(full_name) else {
            return (None, BTreeMap::new());
        };
        let mut footprint_ref = None;
        let mut fields = BTreeMap::new();
        for property in sym.properties {
            let name = property.name.trim();
            let value = property.default_text.trim();
            if name.is_empty() || value.is_empty() {
                continue;
            }
            if name.eq_ignore_ascii_case("Reference") || name.eq_ignore_ascii_case("Value") {
                continue;
            }
            if name.eq_ignore_ascii_case("Footprint") {
                footprint_ref = Some(value.to_string());
            } else {
                fields.insert(name.to_string(), value.to_string());
            }
        }
        (footprint_ref, fields)
    }

    /// Pin layout for a PLACEMENT decision: waits for the catalog instead of
    /// sampling a cold cache. `pin_layout_for` silently falls back to a
    /// prefix-shaped guess when the symbol has not been fetched yet, and the
    /// pin set chosen at placement is baked into the design permanently
    /// (tokito#323).
    pub fn pin_layout_for_placement(&self, full_name: &str) -> Vec<(String, f32, f32)> {
        self.ensure_resolved_blocking(full_name);
        self.pin_layout_for(full_name)
    }

    pub fn pin_layout_for(&self, full_name: &str) -> Vec<(String, f32, f32)> {
        self.ensure_resolved(full_name);
        if let Some(s) = self.by_full_name.borrow().get(full_name) {
            if !s.pins.is_empty() {
                return library_pins_to_world(&s.pins);
            }
        }
        default_pin_layout_for_prefix(Self::refdes_prefix_for_library_id(full_name))
    }

    /// Returns `(pin_key, electrical)` for every pin on the symbol —
    /// keys match what `pin_layout_for` returns: the pin NUMBER, falling back
    /// to its name when unnumbered. Empty when the symbol
    /// isn't in the warm cache and can't be lazily resolved; ERC then
    /// falls back to `Unspecified` per pin via the default.
    pub fn pin_electrical_for(
        &self,
        full_name: &str,
    ) -> Vec<(String, tokito::models::ElectricalPinType)> {
        self.ensure_resolved(full_name);
        let cache = self.by_full_name.borrow();
        let Some(s) = cache.get(full_name) else {
            return Vec::new();
        };
        s.pins
            .iter()
            .map(|p| {
                // Key by the WIRING key — number, falling back to name —
                // exactly as `SymbolPin::key()` and `library_pins_to_world` do.
                // Keying by name first inverted the rule, so on any named-pin
                // part (USB-C: keys A4/A9/B4, names VBUS/GND/CC1) every ERC
                // lookup missed and silently degraded to Unspecified. Invisible
                // on Device:R / Device:C, whose pin names are empty
                // (tokito#332).
                (
                    p.key().trim().to_string(),
                    tokito::models::ElectricalPinType::from(p.electrical),
                )
            })
            .collect()
    }

    /// Refdes letter prefix for a library symbol id (`Device:R` → `R`, `Amplifier_Operational:LM358` → `U`).
    pub fn refdes_prefix_for_library_id(full_name: &str) -> &'static str {
        let (lib, short) = match Self::split_symbol_id(full_name) {
            Some((l, s)) => (l, s),
            None => ("", full_name),
        };
        match lib {
            "Device" => normalize_refdes_prefix(short),
            "Connector" | "Connector_Generic" | "Connector_Conn" => "J",
            "Regulator_Linear" | "Regulator_Switching" | "Regulator_Controller" => "U",
            "Amplifier_Operational" | "Amplifier_Instrumentation" | "Amplifier_Current" => "U",
            "Transistor_BJT" | "Transistor_FET" | "Transistor_IGBT" => "Q",
            "Diode" => "D",
            "LED" => "LED",
            "Crystal" => "Y",
            "Switch" => "SW",
            "Relay" => "K",
            "Transformer" => "T",
            "Battery" => "BT",
            "MCU" | "MCU_ST" | "MCU_Microchip" => "U",
            "Memory" | "Memory_EEPROM" | "Memory_Flash" => "U",
            _ => match short {
                "R" => "R",
                "C" => "C",
                "L" => "L",
                "D" | "D_Schottky" | "D_Zener" => "D",
                "LED" => "LED",
                "Battery" => "BT",
                "SW" | "SW_SPST" | "SW_Push" => "SW",
                "BC547" | "Q_NPN" | "Q_PNP" => "Q",
                "Conn_01x02" | "Conn_01x04" => "J",
                _ => "U",
            },
        }
    }

    /// Find a catalog symbol matching `mpn` (e.g. a part number → its symbol).
    /// Prefers a `Device:` hit, then the shortest name.
    pub fn lookup_by_mpn(&self, mpn: &str) -> Option<String> {
        let q = mpn.trim();
        if q.len() < 2 {
            return None;
        }
        let mut hits: Vec<String> = if let Some(store) = self.store.as_ref() {
            store
                .search_blocking(q, 10)
                .into_iter()
                .map(|h| format!("{}:{}", h.lib, h.name))
                .collect()
        } else {
            let lower = q.to_ascii_lowercase();
            self.by_full_name
                .borrow()
                .keys()
                .filter(|k| k.to_ascii_lowercase().contains(&lower))
                .cloned()
                .collect()
        };
        hits.sort_by_key(|k| (!k.starts_with("Device:"), k.len()));
        hits.into_iter().next()
    }

    /// Best catalog symbol for a refdes prefix (`R` → `Device:R`, etc.).
    pub fn default_for_prefix(&self, prefix: &str) -> Option<(String, Vec<(String, f32, f32)>)> {
        let prefix = normalize_refdes_prefix(prefix);
        if prefix == "U" {
            let mut ic_keys: Vec<String> = self
                .by_full_name
                .borrow()
                .keys()
                .filter(|k| {
                    k.starts_with("Amplifier_")
                        || k.starts_with("MCU_")
                        || k.starts_with("Regulator_")
                        || *k == "Device:U"
                })
                .cloned()
                .collect();
            ic_keys.sort();
            if let Some(key) = ic_keys.first() {
                let pins = self.pin_layout_for(key);
                return Some((key.clone(), pins));
            }
        }
        let candidates: &[&str] = match prefix {
            "R" => &["Device:R", "R"],
            "C" => &["Device:C", "C"],
            "L" => &["Device:L", "L"],
            "D" => &["Device:D", "D", "Device:D_Schottky"],
            "LED" => &["Device:LED", "LED", "Device:D"],
            "BT" => &["Device:Battery", "Battery"],
            "SW" => &["Switch:SW_SPST", "SW_SPST", "Switch:SW_Push", "SW_Push"],
            "Q" => &["Transistor_BJT:BC547", "BC547", "Device:Q_NPN"],
            "J" => &["Connector:Conn_01x02", "Conn_01x02", "Connector:Conn_01x04"],
            "U" => &["Amplifier_Operational:LM358", "LM358", "Device:U", "U"],
            _ => &["Device:U", "U", "Conn_01x04"],
        };
        for key in candidates {
            if self.by_full_name.borrow().contains_key(*key) {
                let pins = self.pin_layout_for(key);
                return Some(((*key).to_string(), pins));
            }
            if let Some(full) = self.by_short_name.get(*key) {
                let pins = self.pin_layout_for(full);
                return Some((full.clone(), pins));
            }
        }
        None
    }

    /// Resolve symbol + pins for placement (library id, MPN, or refdes prefix).
    /// Takes `&mut self` so an arbitrary catalog id (from a saved design, an
    /// MPN match, or AI) is resolved into the warm cache before its pin layout
    /// is read.
    pub fn resolve_for_placement(
        &self,
        library_id: Option<&str>,
        mpn: Option<&str>,
        refdes_prefix: &str,
    ) -> (Option<String>, Vec<(String, f32, f32)>) {
        let resolved = self.resolve_placement(library_id, mpn, refdes_prefix);
        (resolved.symbol_id, resolved.pin_layout)
    }

    /// Resolve a symbol for placement, reporting when a SPECIFIC part was asked
    /// for and could not be found.
    ///
    /// A prefix default (`default_for_prefix`) is only legitimate when nothing
    /// specific was requested — a manual "place a resistor". Falling back to it
    /// after an explicit library id fails swaps in a different part with a
    /// different pin count and reports success, so every net that referenced a
    /// real pin silently fails to bind: a 16-pin USB-C receptacle became a
    /// 2-pin generic, leaving 0 of 33 wires connected and 11 name-carrying
    /// objects stacked on one point (tokito#323).
    pub fn resolve_placement(
        &self,
        library_id: Option<&str>,
        mpn: Option<&str>,
        refdes_prefix: &str,
    ) -> ResolvedPlacement {
        // Placement must WAIT for the catalog rather than sample a cold cache.
        // `ensure_resolved` uses the non-blocking store `get()`, which returns
        // None on the first request for a symbol while it fetches in the
        // background — so the very first placement of any part always looked
        // "unavailable", and the pin set chosen at that instant was baked into
        // the design forever. That is what turned a real, catalog-served
        // 16-pin USB-C receptacle into a 2-pin generic (tokito#323). Placement
        // is user-triggered and must produce a complete artifact, which is
        // exactly what the blocking resolve is for.
        //
        // Blocking is confined to THIS function (an explicit part request) and
        // is skipped entirely while the catalog looks unreachable — see
        // `should_block_for_resolve`. It must never spread to a per-frame path:
        // `default_for_prefix` deliberately stays non-blocking because the
        // Place panel paints it every frame.
        if let Some(id) = library_id.filter(|s| !s.is_empty()) {
            if self.resolve_for_placement_blocking(id) {
                return ResolvedPlacement::found(id.to_string(), self.pin_layout_for_placement(id));
            }
        }
        if let Some(mpn) = mpn.filter(|s| !s.is_empty()) {
            if let Some(id) = self.lookup_by_mpn(mpn) {
                self.resolve_for_placement_blocking(&id);
                return ResolvedPlacement::found(id.clone(), self.pin_layout_for_placement(&id));
            }
        }
        // An explicit request that got this far is unavailable. Do NOT hand
        // back a generic in its place; tell the caller so it can build an
        // honest placeholder and warn the user. This covers an MPN too: the
        // Place-panel drop, part swap, and the planner's candidate lookup all
        // request by MPN with no library id, so leaving that path on the
        // prefix default reproduced the original bug with NO warning at all.
        if let Some(requested) = library_id
            .filter(|s| !s.is_empty())
            .or_else(|| mpn.filter(|s| !s.is_empty()))
        {
            return ResolvedPlacement {
                symbol_id: None,
                pin_layout: vec![],
                unresolved_request: Some(requested.to_string()),
            };
        }
        if let Some((id, pins)) = self.default_for_prefix(refdes_prefix) {
            return ResolvedPlacement::found(id, pins);
        }
        ResolvedPlacement {
            symbol_id: None,
            pin_layout: vec![],
            unresolved_request: None,
        }
    }

    fn load_directory(&mut self, dir: &Path) -> anyhow::Result<()> {
        for entry in walkdir::WalkDir::new(dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
        {
            let path = entry.path();
            if !SymbolLibFile::is_library_path(path) {
                continue;
            }
            let lib_prefix = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .filter(|n| *n != "base-symbols" && !n.ends_with(".symdir"));
            self.load_file(path, lib_prefix)?;
        }
        Ok(())
    }

    fn load_file(&mut self, path: &Path, lib_prefix: Option<&str>) -> anyhow::Result<()> {
        let Ok(doc) = SymbolLibFile::read(path) else {
            return Ok(());
        };
        for s in doc.symbols() {
            let short = s.name.clone();
            let full = match lib_prefix {
                Some(lib) => format!("{lib}:{short}"),
                None => short.clone(),
            };
            self.by_short_name
                .entry(short)
                .or_insert_with(|| full.clone());
            self.by_full_name.borrow_mut().insert(full, s.clone());
        }
        Ok(())
    }

    fn load_auxiliary_symbols(&mut self) {
        let Ok(doc) = SymbolLibFile::parse(AUXILIARY_SYMBOLS) else {
            return;
        };
        for s in doc.symbols() {
            let short = s.name.clone();
            let full = format!("aux:{short}");
            self.by_short_name
                .entry(short)
                .or_insert_with(|| full.clone());
            self.by_full_name.borrow_mut().insert(full, s.clone());
        }
        self.resolve_extends();
    }

    /// Re-run extends resolution after importing user symbols.
    pub fn finish_loading(&mut self) {
        self.resolve_extends();
    }

    /// Register a symbol restored from a document's embedded cache.
    pub fn insert_cached_symbol(&mut self, full_name: &str, sym: Symbol) {
        let short = sym.name.clone();
        self.by_short_name
            .entry(short)
            .or_insert_with(|| full_name.to_string());
        self.by_full_name
            .borrow_mut()
            .insert(full_name.to_string(), sym);
        self.resolve_extends();
    }

    /// Register parsed geometry together with the exact document-owned source
    /// text so a later save/reopen cycle remains byte-stable.
    pub fn insert_cached_symbol_text(&mut self, full_name: &str, sym: Symbol, text: &str) {
        self.insert_cached_symbol(full_name, sym);
        self.exact_text
            .borrow_mut()
            .insert(full_name.to_string(), text.to_string());
    }

    pub fn symbol_count(&self) -> usize {
        self.by_full_name.borrow().len()
    }

    /// Symbol search for the Place panel — FTS5 over the whole catalog
    /// (~10,525 placeable symbols), not just the warm cache. Falls back to a
    /// cache scan when the catalog is unavailable (user symbols only).
    pub fn search(&self, query: &str, limit: usize) -> Vec<String> {
        let q = query.trim();
        if q.is_empty() {
            // Idle panel: show the curated common set.
            return COMMON_SYMBOL_IDS
                .iter()
                .take(limit)
                .map(|s| s.to_string())
                .collect();
        }
        if let Some(store) = self.store.as_ref() {
            let hits = store.search_blocking(q, limit as u32);
            if !hits.is_empty() {
                return hits
                    .into_iter()
                    .map(|h| format!("{}:{}", h.lib, h.name))
                    .collect();
            }
        }
        // Fallback: substring scan over the in-memory cache.
        let lower = q.to_ascii_lowercase();
        let mut hits: Vec<String> = self
            .by_full_name
            .borrow()
            .keys()
            .filter(|n| n.to_ascii_lowercase().contains(&lower))
            .cloned()
            .collect();
        hits.sort();
        hits.truncate(limit);
        hits
    }

    pub fn resolve_symbol_name_for_kind(&self, kind: CompKind) -> Option<String> {
        let candidates: &[&str] = match kind {
            CompKind::Resistor => &["Device:R", "R"],
            CompKind::Capacitor => &["Device:C", "C"],
            CompKind::Inductor => &["Device:L", "L"],
            CompKind::Diode => &["Device:D", "D", "Device:D_Schottky", "D_Schottky"],
            CompKind::Transistor => &["Transistor_BJT:BC547", "BC547"],
            CompKind::IC => &["Device:U", "U", "Amplifier_Operational:LM358"],
            CompKind::Generic => &["Device:Generic", "Generic"],
        };

        for c in candidates {
            if self.by_full_name.borrow().contains_key(*c) {
                return Some((*c).to_string());
            }
            if let Some(full) = self.by_short_name.get(*c) {
                return Some(full.clone());
            }
        }
        None
    }

    /// Paint on schematic canvas using library mm geometry (pins and body use the same scale).
    pub fn paint_named_on_canvas(
        &self,
        ctx: CanvasSymbolPaint<'_>,
        full_name: &str,
        fallback_kind: CompKind,
        pin_layout: &[(String, f32, f32)],
        pin_metadata: &std::collections::BTreeMap<String, String>,
    ) {
        self.ensure_resolved(full_name);
        if let Some(sym) = self.by_full_name.borrow().get(full_name) {
            if paint_symbol_on_canvas(&ctx, sym, pin_metadata) {
                return;
            }
        }
        paint_fallback_on_canvas(&ctx, fallback_kind);
        paint_pin_stubs_from_layout(&ctx, pin_layout);
    }

    /// KiCad-style thumbnail for the place panel (body graphics + pin stubs).
    pub fn paint_preview_named(&self, ctx: &PreviewSymbolPaint<'_>, full_name: &str) -> bool {
        self.ensure_resolved(full_name);
        if let Some(sym) = self.by_full_name.borrow().get(full_name) {
            if paint_symbol_preview(ctx, sym) {
                return true;
            }
        }
        let kind = symbols_draw::kind_from_refdes(Self::refdes_prefix_for_library_id(full_name));
        paint_preview_fallback(ctx, kind);
        true
    }

    /// Resolve library id from metadata / MPN / prefix, then paint preview.
    pub fn paint_preview_resolved(
        &self,
        ctx: &PreviewSymbolPaint<'_>,
        library_id: Option<&str>,
        mpn: Option<&str>,
        refdes_prefix: &str,
    ) -> bool {
        // Preview is read-only: resolve an id without warming the cache. Place
        // panel rows are already resolved (via the panel's catalog search), so
        // the named lookup below finds them.
        let id = library_id
            .filter(|s| self.contains(s))
            .map(String::from)
            .or_else(|| mpn.and_then(|m| self.lookup_by_mpn(m)))
            .or_else(|| self.default_for_prefix(refdes_prefix).map(|(id, _)| id));
        if let Some(id) = id {
            return self.paint_preview_named(ctx, &id);
        }
        let kind = symbols_draw::kind_from_refdes(refdes_prefix);
        paint_preview_fallback(ctx, kind);
        true
    }

    pub fn paint_named_or_fallback(
        &self,
        painter: &Painter,
        spec: SymbolPaintSpec,
        full_name: &str,
    ) {
        let rect = Rect::from_center_size(spec.pivot, egui::vec2(spec.lw * 2.0, spec.lh * 2.0));
        let ctx = PreviewSymbolPaint {
            painter,
            rect,
            ink: spec.ink,
            outline: spec.outline,
            body_fill: Color32::TRANSPARENT,
            pin_text_ink: spec.ink.gamma_multiply(0.55),
            stroke_px: spec.stroke_px,
        };
        let _ = self.paint_preview_named(&ctx, full_name);
    }

    pub fn paint_kind_or_fallback(&self, painter: &Painter, spec: SymbolPaintSpec) {
        let Some(sym_name) = self.resolve_symbol_name_for_kind(spec.kind) else {
            symbols_draw::paint_symbol_body(
                painter,
                spec.pivot,
                spec.lw,
                spec.lh,
                spec.rot_deg,
                spec.kind,
                spec.ink,
                spec.stroke_px,
            );
            return;
        };
        self.paint_named_or_fallback(painter, spec, &sym_name);
    }
}

/// Turn a free-text Place-panel query into an FTS5 prefix query: each
/// alphanumeric/underscore term becomes `term*`, so `lm358` matches `LM358xx`
/// and `usb c` matches USB-C parts. Drops FTS metacharacters so user input
/// can't form an invalid match expression. Empty if nothing usable remains.
fn fts_query(q: &str) -> String {
    q.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .map(|t| format!("{t}*"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Heuristic pin layout when library file has no pin records (e.g. unresolved `extends`).
fn default_pin_layout_for_prefix(prefix: &str) -> Vec<(String, f32, f32)> {
    let w = sch_world_per_mm();
    let pitch = pin_pitch_world();
    match normalize_refdes_prefix(prefix) {
        "R" | "C" | "L" | "D" => vec![("1".into(), 0.0, -pitch), ("2".into(), 0.0, pitch)],
        "LED" | "SW" => vec![("1".into(), -pitch, 0.0), ("2".into(), pitch, 0.0)],
        "BT" => vec![("1".into(), 0.0, -pitch), ("2".into(), 0.0, pitch)],
        "Q" => vec![
            ("B".into(), -5.08 * w, 0.0),
            ("E".into(), 0.0, -5.08 * w),
            ("C".into(), 5.08 * w, 0.0),
        ],
        "J" => vec![("1".into(), -2.54 * w, 0.0), ("2".into(), 2.54 * w, 0.0)],
        _ => dip8_pin_layout(),
    }
}

/// Normalize common schematic reference-prefix vocabulary into the prefixes
/// the catalog-backed base symbol library understands.
fn normalize_refdes_prefix(prefix: &str) -> &'static str {
    let upper = prefix.trim().to_ascii_uppercase();
    if upper.starts_with("LED") {
        return "LED";
    }
    if upper.starts_with("SW_") || upper.starts_with("SW-") {
        return "SW";
    }
    match upper.as_str() {
        "R" | "RES" | "RESISTOR" => "R",
        "C" | "CAP" | "CAPACITOR" => "C",
        "L" | "IND" | "INDUCTOR" => "L",
        "D" | "DIODE" => "D",
        "LED" => "LED",
        "Q" | "FET" | "MOSFET" | "BJT" => "Q",
        "J" | "P" | "CONN" | "CONNECTOR" => "J",
        "SW" | "S" | "SWITCH" => "SW",
        "BT" | "BAT" | "BATTERY" => "BT",
        "U" | "IC" | "MCU" => "U",
        _ => "U",
    }
}

// Typical 8-pin dual-inline pin positions in world units (mm x scale).
fn dip8_pin_layout() -> Vec<(String, f32, f32)> {
    let w = sch_world_per_mm();
    let xs = [-5.08_f32, 5.08];
    let ys = [1.905_f32, 0.635, -0.635, -1.905];
    let mut out = Vec::with_capacity(8);
    let mut n = 1;
    for &x in &xs {
        for &y in &ys {
            out.push((n.to_string(), x * w, y * w));
            n += 1;
        }
    }
    out
}

/// Library pins are stored in mm (Y flipped once at parse). Scale to world and
/// **round to integer world units** so grid-aligned library pins (1.27 mm
/// multiples → 40-unit multiples) stay exactly on the schematic grid. Exact
/// pin coordinates are what makes wire-endpoint coincidence reliable.
fn library_pins_to_world(pins: &[SymbolPin]) -> Vec<(String, f32, f32)> {
    let wpm = sch_world_per_mm();
    pins.iter()
        .filter(|p| !p.hidden)
        .map(|p| {
            (
                p.key().to_string(),
                (p.x * wpm).round(),
                (p.y * wpm).round(),
            )
        })
        .collect()
}

fn local_offset(ctx: &CanvasSymbolPaint<'_>, offset: Vec2) -> egui::Vec2 {
    crate::canvas::sym_offset_to_world(offset, ctx.rot_deg, ctx.mirror)
}

fn world_to_screen(ctx: &CanvasSymbolPaint<'_>, offset: egui::Vec2) -> Pos2 {
    let world = ctx.sym_pos + local_offset(ctx, offset);
    ctx.viewport.world_to_screen(ctx.origin, world)
}

/// Zoom level below which fields collapse to one label (avoids overlap when zoomed out).
const FIELD_LOD_ZOOM: f32 = 0.58;

/// Draw Reference and Value at library field positions.
pub fn paint_symbol_fields(
    ctx: &CanvasSymbolPaint<'_>,
    lib_sym: Option<&Symbol>,
    ref_des: &str,
    value: &str,
    field_ink: Color32,
    bounds_half: (f32, f32),
) {
    let wpm = sch_world_per_mm();
    let z = ctx.viewport.zoom;

    if z < FIELD_LOD_ZOOM {
        paint_symbol_fields_lod(ctx, ref_des, value, field_ink, bounds_half, wpm, z);
        return;
    }

    let draw_field = |x_mm: f32, y_mm: f32, font_h_mm: f32, text: &str, align: egui::Align2| {
        if text.is_empty() {
            return;
        }
        let pos = world_to_screen(ctx, egui::Vec2::new(x_mm * wpm, -y_mm * wpm));
        let font_px = schematic_field_font_px(font_h_mm, wpm, z);
        ctx.painter.text(
            pos,
            align,
            text,
            egui::FontId::monospace(font_px),
            field_ink,
        );
    };

    if let Some(sym) = lib_sym {
        let mut ref_screen = None;
        let mut val_screen = None;
        for prop in &sym.properties {
            if prop.hide {
                continue;
            }
            match prop.name.as_str() {
                "Reference" | "Value" => {}
                _ => continue,
            }
            let screen = world_to_screen(ctx, egui::Vec2::new(prop.x_mm * wpm, -prop.y_mm * wpm));
            if prop.name == "Reference" {
                ref_screen = Some(screen);
            } else {
                val_screen = Some(screen);
            }
        }
        let crowded = match (ref_screen, val_screen) {
            (Some(a), Some(b)) => {
                a.distance(b) < schematic_field_font_px(SCH_FIELD_FONT_MM, wpm, z) * 2.2
            }
            _ => false,
        };
        if crowded {
            paint_symbol_fields_lod(ctx, ref_des, value, field_ink, bounds_half, wpm, z);
            return;
        }
        for prop in &sym.properties {
            if prop.hide {
                continue;
            }
            let text = match prop.name.as_str() {
                "Reference" => ref_des,
                "Value" => value,
                _ => continue,
            };
            let align = field_align_for_property(prop, ctx);
            draw_field(prop.x_mm, prop.y_mm, prop.font_h_mm, text, align);
        }
        return;
    }

    let pitch = pin_pitch_world();
    draw_field(
        0.0,
        pitch / wpm + 2.54,
        SCH_FIELD_FONT_MM,
        ref_des,
        egui::Align2::CENTER_BOTTOM,
    );
    draw_field(
        0.0,
        0.0,
        SCH_FIELD_FONT_MM,
        value,
        egui::Align2::CENTER_CENTER,
    );
}

fn schematic_field_font_px(font_h_mm: f32, wpm: f32, zoom: f32) -> f32 {
    (font_h_mm.max(0.9) * wpm * zoom).clamp(4.5, 22.0)
}

fn paint_symbol_fields_lod(
    ctx: &CanvasSymbolPaint<'_>,
    ref_des: &str,
    value: &str,
    field_ink: Color32,
    bounds_half: (f32, f32),
    wpm: f32,
    z: f32,
) {
    let pos = world_to_screen(ctx, egui::Vec2::new(0.0, -(bounds_half.1 + 1.27 * wpm)));
    let font_px = schematic_field_font_px(SCH_FIELD_FONT_MM, wpm, z);
    let line = if value.is_empty() || value == ref_des {
        ref_des.to_string()
    } else {
        format!("{ref_des} · {value}")
    };
    ctx.painter.text(
        pos,
        egui::Align2::CENTER_BOTTOM,
        line,
        egui::FontId::monospace(font_px),
        field_ink,
    );
}

fn field_align_for_property(
    prop: &crate::symbol_format::SymbolProperty,
    ctx: &CanvasSymbolPaint<'_>,
) -> egui::Align2 {
    match prop.name.as_str() {
        "Value" => egui::Align2::CENTER_CENTER,
        "Reference" => {
            let local = local_offset(ctx, egui::Vec2::new(prop.x_mm, -prop.y_mm));
            if local.x.abs() >= local.y.abs() {
                if local.x > 0.05 {
                    egui::Align2::LEFT_CENTER
                } else if local.x < -0.05 {
                    egui::Align2::RIGHT_CENTER
                } else if local.y > 0.05 {
                    egui::Align2::CENTER_BOTTOM
                } else {
                    egui::Align2::CENTER_TOP
                }
            } else if local.y > 0.05 {
                egui::Align2::CENTER_BOTTOM
            } else {
                egui::Align2::CENTER_TOP
            }
        }
        _ => field_align(prop.rot_deg + ctx.rot_deg),
    }
}

fn field_align(combined_rot_deg: f32) -> egui::Align2 {
    let r = ((combined_rot_deg / 90.0).round() as i32).rem_euclid(4);
    match r {
        1 => egui::Align2::LEFT_CENTER,
        2 => egui::Align2::CENTER_TOP,
        3 => egui::Align2::RIGHT_CENTER,
        _ => egui::Align2::CENTER_BOTTOM,
    }
}

/// Shared graphic-item painter. `xf` maps file-space mm (Y up) to screen.
struct GraphicPaint<'a> {
    painter: &'a Painter,
    px_per_mm: f32,
    stroke: Stroke,
    outline: Stroke,
    body_fill: Color32,
    ink: Color32,
}

fn paint_graphic_items(
    gp: &GraphicPaint<'_>,
    graphics: &[SymbolGraphic],
    xf: &dyn Fn(f64, f64) -> Pos2,
) {
    // Fills first so strokes stay crisp on top.
    for g in graphics {
        let fill_color = match g.fill {
            FillMode::None => continue,
            FillMode::Outline => gp.ink,
            FillMode::Background => gp.body_fill,
        };
        match g.kind.as_str() {
            "rectangle" => {
                if let (Some(a), Some(b)) = (g.start, g.end) {
                    let rr = Rect::from_two_pos(xf(a[0], a[1]), xf(b[0], b[1]));
                    gp.painter.rect_filled(rr, 0.0, fill_color);
                }
            }
            "circle" => {
                if let Some(pc) = circle_center_radius(g)
                    .map(|(c, r)| (xf(c[0], c[1]), (r * f64::from(gp.px_per_mm)).abs() as f32))
                {
                    gp.painter.circle_filled(pc.0, pc.1, fill_color);
                }
            }
            "polyline" if g.points.len() >= 3 => {
                let pts: Vec<Pos2> = g.points.iter().map(|p| xf(p[0], p[1])).collect();
                gp.painter
                    .add(egui::Shape::convex_polygon(pts, fill_color, Stroke::NONE));
            }
            "arc" => {
                let pts = sample_arc_points(g);
                if pts.len() >= 3 {
                    let pts: Vec<Pos2> = pts.iter().map(|p| xf(p[0], p[1])).collect();
                    gp.painter
                        .add(egui::Shape::convex_polygon(pts, fill_color, Stroke::NONE));
                }
            }
            _ => {}
        }
    }

    for g in graphics {
        match g.kind.as_str() {
            "line" => {
                if let (Some(a), Some(b)) = (g.start, g.end) {
                    let seg = [xf(a[0], a[1]), xf(b[0], b[1])];
                    gp.painter.line_segment(seg, gp.outline);
                    gp.painter.line_segment(seg, gp.stroke);
                }
            }
            "polyline" => {
                for w in g.points.windows(2) {
                    let seg = [xf(w[0][0], w[0][1]), xf(w[1][0], w[1][1])];
                    gp.painter.line_segment(seg, gp.outline);
                    gp.painter.line_segment(seg, gp.stroke);
                }
            }
            "rectangle" => {
                if let (Some(a), Some(b)) = (g.start, g.end) {
                    let rr = Rect::from_two_pos(xf(a[0], a[1]), xf(b[0], b[1]));
                    gp.painter.rect_stroke(rr, 0.0, gp.outline);
                    gp.painter.rect_stroke(rr, 0.0, gp.stroke);
                }
            }
            "circle" => {
                if let Some((c, r)) = circle_center_radius(g) {
                    let pc = xf(c[0], c[1]);
                    let rad = (r * f64::from(gp.px_per_mm)).abs() as f32;
                    gp.painter.circle_stroke(pc, rad, gp.outline);
                    gp.painter.circle_stroke(pc, rad, gp.stroke);
                }
            }
            "arc" => {
                let pts = sample_arc_points(g);
                for w in pts.windows(2) {
                    let seg = [xf(w[0][0], w[0][1]), xf(w[1][0], w[1][1])];
                    gp.painter.line_segment(seg, gp.outline);
                    gp.painter.line_segment(seg, gp.stroke);
                }
            }
            "text" => {
                if let (Some(at), Some(content)) = (g.start, g.text.as_deref()) {
                    let font_px = (g.text_size_mm * gp.px_per_mm).clamp(5.0, 26.0);
                    gp.painter.text(
                        xf(at[0], at[1]),
                        egui::Align2::CENTER_CENTER,
                        content,
                        FontId::proportional(font_px),
                        gp.ink,
                    );
                }
            }
            _ => {}
        }
    }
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
            // Degenerate (collinear) — treat as a straight line.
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
        // Choose the sweep direction that passes through the midpoint.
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
        // Legacy: shortest sweep.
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

fn paint_symbol_on_canvas(
    ctx: &CanvasSymbolPaint<'_>,
    sym: &Symbol,
    pin_metadata: &std::collections::BTreeMap<String, String>,
) -> bool {
    if sym.graphics.is_empty() && sym.pins.is_empty() {
        return false;
    }
    let wpm = sch_world_per_mm();
    let px_per_mm = wpm * ctx.viewport.zoom;
    let outline = Stroke::new((ctx.stroke_px + 1.1).clamp(1.8, 4.5), ctx.outline);
    let stroke = Stroke::new(ctx.stroke_px.clamp(1.0, 3.5), ctx.ink);

    let xf = |x_mm: f64, y_mm: f64| -> Pos2 {
        world_to_screen(
            ctx,
            egui::Vec2::new(x_mm as f32 * wpm, -(y_mm as f32) * wpm),
        )
    };

    let gp = GraphicPaint {
        painter: ctx.painter,
        px_per_mm,
        stroke,
        outline,
        body_fill: ctx.body_fill,
        ink: ctx.ink,
    };
    paint_graphic_items(&gp, &sym.graphics, &xf);
    paint_pins_on_canvas(ctx, sym, px_per_mm, pin_metadata);
    true
}

/// Pin stubs with KiCad decorations (invert bubble, clock wedge) plus pin
/// numbers and names when the zoom makes them legible.
fn paint_pins_on_canvas(
    ctx: &CanvasSymbolPaint<'_>,
    sym: &Symbol,
    px_per_mm: f32,
    pin_metadata: &std::collections::BTreeMap<String, String>,
) {
    if sym.pins.is_empty() {
        return;
    }
    let wpm = sch_world_per_mm();
    let stroke = Stroke::new(ctx.stroke_px.clamp(1.0, 3.0), ctx.ink);
    let text_px = (1.27 * px_per_mm * 0.62).clamp(0.0, 15.0);
    let show_text = text_px >= 6.0;

    for pin in &sym.pins {
        if pin.hidden {
            continue;
        }
        let conn = world_to_screen(ctx, Vec2::new(pin.x * wpm, pin.y * wpm));
        let body = world_to_screen(ctx, Vec2::new(pin.body_x * wpm, pin.body_y * wpm));
        let stub = body - conn;
        let dir = if stub.length_sq() > 1e-6 {
            stub.normalized()
        } else {
            Vec2::new(1.0, 0.0)
        };

        let mut line_end = body;
        if pin.style.has_invert_bubble() {
            let r = (0.35 * px_per_mm).clamp(2.0, 7.0);
            let bubble = body - dir * r;
            ctx.painter.circle_stroke(bubble, r, stroke);
            line_end = body - dir * (2.0 * r);
        }
        if conn.distance(line_end) > 0.5 {
            ctx.painter.line_segment([conn, line_end], stroke);
        }
        if pin.style.has_clock_wedge() {
            let s = (0.5 * px_per_mm).clamp(2.5, 9.0);
            let perp = Vec2::new(-dir.y, dir.x);
            // Wedge on the body edge pointing into the symbol.
            ctx.painter
                .line_segment([body + perp * s, body + dir * s], stroke);
            ctx.painter
                .line_segment([body - perp * s, body + dir * s], stroke);
        }

        if !show_text {
            continue;
        }
        let vertical = dir.x.abs() < 0.1;
        let angle = if vertical {
            -std::f32::consts::FRAC_PI_2
        } else {
            0.0
        };
        let font = FontId::monospace(text_px);

        let key = if pin.number.trim().is_empty() {
            pin.name.as_str()
        } else {
            pin.number.as_str()
        };
        let number = pin_metadata
            .get(&format!("tokito_pin_number:{key}"))
            .map(String::as_str)
            .unwrap_or(&pin.number);
        let name = pin_metadata
            .get(&format!("tokito_pin_name:{key}"))
            .map(String::as_str)
            .unwrap_or(&pin.name);
        if !sym.pin_numbers_hidden && !number.is_empty() {
            // Number above the stub (left of vertical stubs).
            let mut perp = Vec2::new(dir.y, -dir.x);
            if perp.y > 0.0 || (perp.y == 0.0 && perp.x > 0.0) {
                perp = -perp;
            }
            let mid = conn + (body - conn) * 0.55 + perp * (0.28 * px_per_mm + 2.0);
            paint_text_rotated(
                ctx.painter,
                mid,
                number,
                font.clone(),
                ctx.pin_text_ink,
                angle,
            );
        }

        if !sym.pin_names_hidden && !name.is_empty() {
            let name_px = (1.27 * px_per_mm * 0.7).clamp(6.0, 16.0);
            let name_font = FontId::monospace(name_px);
            if sym.pin_name_offset_mm > 0.01 {
                // Inside the body, inset from the edge along the pin direction.
                let anchor = body + dir * (sym.pin_name_offset_mm * px_per_mm + 2.0);
                let galley_w = text_width_px(ctx.painter, name, &name_font);
                let center = anchor + dir * (galley_w * 0.5);
                paint_text_rotated(ctx.painter, center, name, name_font, ctx.ink, angle);
            } else {
                // Offset 0 — name above the stub, opposite side from the number.
                let mut perp = Vec2::new(dir.y, -dir.x);
                if perp.y > 0.0 || (perp.y == 0.0 && perp.x > 0.0) {
                    perp = -perp;
                }
                let mid = conn + (body - conn) * 0.5 - perp * (0.28 * px_per_mm + 2.0);
                paint_text_rotated(ctx.painter, mid, name, name_font, ctx.ink, angle);
            }
        }
    }
}

fn text_width_px(painter: &Painter, text: &str, font: &FontId) -> f32 {
    painter
        .layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
        .size()
        .x
}

/// Text centered on `center`, rotated by `angle` (radians, clockwise).
fn paint_text_rotated(
    painter: &Painter,
    center: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    angle: f32,
) {
    if angle.abs() < 1e-3 {
        painter.text(center, egui::Align2::CENTER_CENTER, text, font, color);
        return;
    }
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    let size = galley.size();
    let (s, c) = angle.sin_cos();
    // Rotate the half-extent vector to keep the galley centered on `center`.
    let half = Vec2::new(size.x * 0.5, size.y * 0.5);
    let rotated_half = Vec2::new(half.x * c - half.y * s, half.x * s + half.y * c);
    let pos = center - rotated_half;
    painter.add(egui::Shape::Text(egui::epaint::TextShape {
        pos,
        galley,
        underline: Stroke::NONE,
        fallback_color: color,
        override_text_color: Some(color),
        opacity_factor: 1.0,
        angle,
    }));
}

pub(crate) fn paint_pin_stubs_from_layout(
    ctx: &CanvasSymbolPaint<'_>,
    pin_layout: &[(String, f32, f32)],
) {
    let stroke = Stroke::new(ctx.stroke_px.clamp(1.0, 3.0), ctx.ink);
    for (name, cx, cy) in pin_layout {
        let conn = egui::Vec2::new(*cx, *cy);
        if conn.length_sq() < 1e-3 {
            continue;
        }
        let dir = conn.normalized();
        let stub = (conn.length() - 1.27 * sch_world_per_mm()).max(conn.length() * 0.4);
        let body = conn - dir * stub;
        let a = world_to_screen(ctx, body);
        let b = world_to_screen(ctx, conn);
        let _ = name;
        ctx.painter.line_segment([a, b], stroke);
    }
}

pub(crate) fn paint_fallback_on_canvas(ctx: &CanvasSymbolPaint<'_>, kind: CompKind) {
    let wpm = sch_world_per_mm();
    let z = ctx.viewport.zoom;
    let pivot = ctx.viewport.world_to_screen(ctx.origin, ctx.sym_pos);
    let lw = 2.54 * wpm * z;
    let lh = 2.0 * wpm * z;
    symbols_draw::paint_symbol_body(
        ctx.painter,
        pivot,
        lw,
        lh,
        ctx.rot_deg,
        kind,
        ctx.ink,
        ctx.stroke_px,
    );
}

fn paint_symbol_preview(ctx: &PreviewSymbolPaint<'_>, sym: &Symbol) -> bool {
    if sym.graphics.is_empty() && sym.pins.is_empty() {
        return false;
    }
    let Some((min, max)) = symbol_bounds_mm(sym) else {
        return false;
    };

    let w = (max.x - min.x).max(0.8);
    let h = (max.y - min.y).max(0.8);
    let inner = ctx.rect.shrink(4.0);
    let scale = (inner.width() / w).min(inner.height() / h);
    let center_mm = Pos2::new((min.x + max.x) * 0.5, (min.y + max.y) * 0.5);
    let pivot = inner.center();

    let stroke_w = ctx.stroke_px.clamp(1.0, 2.0);
    let outline = Stroke::new((stroke_w + 0.8).clamp(1.4, 2.8), ctx.outline);
    let stroke = Stroke::new(stroke_w, ctx.ink);

    let xf = |x: f64, y: f64| -> Pos2 {
        let px = (x as f32 - center_mm.x) * scale;
        let py = -(y as f32 - center_mm.y) * scale;
        pivot + Vec2::new(px, py)
    };

    let gp = GraphicPaint {
        painter: ctx.painter,
        px_per_mm: scale,
        stroke,
        outline,
        body_fill: ctx.body_fill,
        ink: ctx.ink,
    };
    paint_graphic_items(&gp, &sym.graphics, &xf);
    let show_pin_text = inner.width() >= 52.0 && sym.pins.len() <= 20;
    paint_pins_preview(ctx, sym, &xf, scale, stroke, show_pin_text);
    true
}

pub(crate) fn paint_preview_fallback(ctx: &PreviewSymbolPaint<'_>, kind: CompKind) {
    let inner = ctx.rect.shrink(6.0);
    symbols_draw::paint_symbol_body(
        ctx.painter,
        inner.center(),
        inner.width() * 0.42,
        inner.height() * 0.42,
        0.0,
        kind,
        ctx.ink,
        ctx.stroke_px,
    );
}

fn symbol_bounds_mm(sym: &Symbol) -> Option<(Pos2, Pos2)> {
    let mut min = Pos2::new(f32::INFINITY, f32::INFINITY);
    let mut max = Pos2::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
    let mut any = false;

    let mut expand = |gmin: Pos2, gmax: Pos2| {
        min.x = min.x.min(gmin.x);
        min.y = min.y.min(gmin.y);
        max.x = max.x.max(gmax.x);
        max.y = max.y.max(gmax.y);
        any = true;
    };

    for g in &sym.graphics {
        if let Some((gmin, gmax)) = bounds_for_graphic(g) {
            expand(gmin, gmax);
        }
    }
    for pin in &sym.pins {
        if pin.hidden {
            continue;
        }
        let x = pin.x;
        let y = pin.y;
        let bx = pin.body_x;
        let by = pin.body_y;
        min.x = min.x.min(x).min(bx);
        min.y = min.y.min(y).min(by);
        max.x = max.x.max(x).max(bx);
        max.y = max.y.max(y).max(by);
        any = true;
    }

    if any {
        Some((min, max))
    } else {
        None
    }
}

fn paint_pins_preview(
    ctx: &PreviewSymbolPaint<'_>,
    sym: &Symbol,
    xf: &dyn Fn(f64, f64) -> Pos2,
    px_per_mm: f32,
    stroke: Stroke,
    show_text: bool,
) {
    if sym.pins.is_empty() {
        return;
    }
    let text_px = (1.27 * px_per_mm * 0.55).clamp(0.0, 11.0);
    let show_pin_text = show_text && text_px >= 5.5;

    for pin in &sym.pins {
        if pin.hidden {
            continue;
        }
        let conn = xf(pin.x as f64, pin.y as f64);
        let body = xf(pin.body_x as f64, pin.body_y as f64);
        let stub = body - conn;
        let dir = if stub.length_sq() > 1e-6 {
            stub.normalized()
        } else {
            Vec2::new(1.0, 0.0)
        };

        let mut line_end = body;
        if pin.style.has_invert_bubble() {
            let r = (0.35 * px_per_mm).clamp(1.5, 5.0);
            let bubble = body - dir * r;
            ctx.painter.circle_stroke(bubble, r, stroke);
            line_end = body - dir * (2.0 * r);
        }
        if conn.distance(line_end) > 0.5 {
            ctx.painter.line_segment([conn, line_end], stroke);
        }
        if pin.style.has_clock_wedge() {
            let s = (0.5 * px_per_mm).clamp(2.0, 7.0);
            let perp = Vec2::new(-dir.y, dir.x);
            ctx.painter
                .line_segment([body + perp * s, body + dir * s], stroke);
            ctx.painter
                .line_segment([body - perp * s, body + dir * s], stroke);
        }

        if !show_pin_text {
            continue;
        }
        let vertical = dir.x.abs() < 0.1;
        let angle = if vertical {
            -std::f32::consts::FRAC_PI_2
        } else {
            0.0
        };
        let font = FontId::monospace(text_px);

        if !sym.pin_numbers_hidden && !pin.number.is_empty() {
            let mut perp = Vec2::new(dir.y, -dir.x);
            if perp.y > 0.0 || (perp.y == 0.0 && perp.x > 0.0) {
                perp = -perp;
            }
            let mid = conn + (body - conn) * 0.55 + perp * (0.22 * px_per_mm + 1.5);
            paint_text_rotated(
                ctx.painter,
                mid,
                &pin.number,
                font.clone(),
                ctx.pin_text_ink,
                angle,
            );
        }
    }
}

fn bounds_for_graphic(g: &SymbolGraphic) -> Option<(Pos2, Pos2)> {
    let mut min = Pos2::new(f32::INFINITY, f32::INFINITY);
    let mut max = Pos2::new(f32::NEG_INFINITY, f32::NEG_INFINITY);
    let mut any = false;

    let mut push = |p: Pos2| {
        min.x = min.x.min(p.x);
        min.y = min.y.min(p.y);
        max.x = max.x.max(p.x);
        max.y = max.y.max(p.y);
        any = true;
    };

    if let Some(s) = g.start {
        push(Pos2::new(s[0] as f32, s[1] as f32));
    }
    if let Some(m) = g.mid {
        push(Pos2::new(m[0] as f32, m[1] as f32));
    }
    if let Some(e) = g.end {
        push(Pos2::new(e[0] as f32, e[1] as f32));
    }
    for p in &g.points {
        push(Pos2::new(p[0] as f32, p[1] as f32));
    }
    if let Some(c) = g.center {
        let c = Pos2::new(c[0] as f32, c[1] as f32);
        push(c);
        if let Some(r) = g.radius {
            let r = r as f32;
            push(Pos2::new(c.x - r, c.y - r));
            push(Pos2::new(c.x + r, c.y + r));
        }
    }

    if any {
        Some((min, max))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refdes_prefix_for_opamp_is_u_not_l() {
        assert_eq!(
            BaseSymbolLibrary::refdes_prefix_for_library_id("Amplifier_Operational:LM358"),
            "U"
        );
        assert_eq!(
            BaseSymbolLibrary::refdes_prefix_for_library_id("Device:R"),
            "R"
        );
        assert_eq!(
            BaseSymbolLibrary::refdes_prefix_for_library_id("Connector:Conn_01x02"),
            "J"
        );
    }

    /// With no remote store and no user symbols, the library opens cleanly and
    /// the curated common ids are indexed by short name (geometry resolves
    /// lazily from the store at render time — see #149). Symbol-geometry
    /// correctness is covered in `tokito-catalog` (unit + live REST tests).
    #[test]
    fn opens_empty_without_a_store() {
        let lib = BaseSymbolLibrary::open(None).expect("opens with no store");
        assert!(lib.by_short_name.contains_key("R"));
        assert!(lib.by_short_name.contains_key("LED"));
        // No store → an uncached symbol simply isn't available (no panic).
        assert!(lib.symbol("Amplifier_Operational:TL072").is_none());
    }

    fn generated_resolved_symbol(lib: &str, name: &str) -> tokito_catalog::ResolvedSymbol {
        tokito_catalog::ResolvedSymbol {
            lib: lib.into(),
            name: name.into(),
            ref_des: "U".into(),
            description: "Generated regulator".into(),
            keywords: String::new(),
            fp_filters: String::new(),
            datasheet: "https://example.test/ds.pdf".into(),
            footprint: "Package_SO:PowerPAD-8".into(),
            parent: None,
            body: tokito_catalog::SymbolBody {
                pins: vec![],
                graphics: vec![],
                units: vec![],
                props_layout: vec![],
                flags: tokito_catalog::SymbolFlags::default(),
            },
            tokito_sym: None,
        }
    }

    #[test]
    fn inserts_identity_resolve_without_a_second_remote_fetch() {
        let lib = BaseSymbolLibrary::open(None).expect("opens with no store");
        let resolved = generated_resolved_symbol("Generated", "TPS5430DDAR");

        let full_name = lib.insert_resolved(&resolved).expect("valid identity");

        assert_eq!(full_name, "Generated:TPS5430DDAR");
        assert!(lib.contains(&full_name));
        assert_eq!(lib.symbol(&full_name).unwrap().name, "TPS5430DDAR");
    }

    #[test]
    fn rejects_invalid_identity_resolve_keys() {
        let lib = BaseSymbolLibrary::open(None).expect("opens with no store");
        assert!(lib
            .insert_resolved(&generated_resolved_symbol("bad:library", "Part"))
            .is_none());
        assert!(lib
            .insert_resolved(&generated_resolved_symbol("Generated", "   "))
            .is_none());
        assert!(lib
            .insert_resolved(&generated_resolved_symbol("Generated", "bad:name"))
            .is_none());
    }

    #[test]
    fn generated_symbol_survives_desktop_place_save_reopen_and_svg() {
        use std::collections::HashMap;
        use std::path::PathBuf;

        use egui::Pos2;
        use tokito::models::SchematicDocument;
        use uuid::Uuid;

        // Ordinary CI stays hermetic.  The Wave D acceptance runner can point
        // this same production-path regression at the exact MCP response it
        // just received, preventing the cross-repo demo from substituting a
        // Desktop-only lookalike fixture at the final handoff.
        let external = std::env::var_os("TOKITO_WAVE_D_RESOLVED").map(PathBuf::from);
        let resolved = if let Some(path) = external.as_ref() {
            let bytes = std::fs::read(path).expect("read TOKITO_WAVE_D_RESOLVED artifact");
            serde_json::from_slice::<tokito_catalog::ResolvedSymbol>(&bytes)
                .expect("decode MCP ResolvedSymbol artifact")
        } else {
            let exact = include_str!("../tests/fixtures/symbols/TPS5430DDAR.generated.tokito_sym");
            let mut resolved =
                generated_resolved_symbol("generated:texas_instruments", "TPS5430DDAR");
            resolved.tokito_sym = Some(exact.to_string());
            resolved
        };
        assert!(
            resolved.lib.starts_with("generated:"),
            "Wave D must exercise a generated namespace"
        );
        let expected_id = format!("{}:{}", resolved.lib, resolved.name);
        let exact = resolved
            .tokito_sym
            .clone()
            .expect("generated MCP response must carry exact .tokito_sym bytes");
        let library = BaseSymbolLibrary::open(None).expect("open local symbol cache");
        let symbol_id = library
            .insert_resolved(&resolved)
            .expect("generated namespace is a valid catalog identity");
        assert_eq!(symbol_id, expected_id);

        let parsed = library.symbol(&symbol_id).expect("canonical symbol cached");
        if external.is_some() {
            assert!(
                !resolved.body.pins.is_empty(),
                "MCP ResolvedSymbol must carry decoded geometry"
            );
            assert_eq!(
                parsed
                    .pins
                    .iter()
                    .map(|pin| (pin.number.clone(), pin.name.clone()))
                    .collect::<Vec<_>>(),
                resolved
                    .body
                    .pins
                    .iter()
                    .map(|pin| (pin.number.clone(), pin.name.clone()))
                    .collect::<Vec<_>>(),
                "decoded MCP geometry must match its exact .tokito_sym"
            );
            for (parsed_pin, resolved_pin) in parsed.pins.iter().zip(&resolved.body.pins) {
                assert_eq!(
                    tokito::models::ElectricalPinType::from(parsed_pin.electrical),
                    tokito::models::ElectricalPinType::from(resolved_pin.electrical),
                    "decoded MCP electrical type must match exact .tokito_sym for pin {}",
                    parsed_pin.number
                );
            }
        }
        let expected_pins = parsed
            .pins
            .iter()
            .map(|pin| (pin.number.clone(), pin.name.clone(), pin.electrical))
            .collect::<Vec<_>>();
        assert_eq!(parsed.pins.len(), expected_pins.len());
        assert_eq!(
            parsed
                .pins
                .iter()
                .map(|pin| (pin.number.clone(), pin.name.clone()))
                .collect::<Vec<_>>(),
            expected_pins
                .iter()
                .map(|(number, name, _)| (number.clone(), name.clone()))
                .collect::<Vec<_>>()
        );
        let (footprint_ref, fields) = library.placement_metadata_for(&symbol_id);
        assert_eq!(
            footprint_ref.as_deref(),
            (!resolved.footprint.is_empty()).then_some(resolved.footprint.as_str())
        );
        assert_eq!(
            fields.get("MPN").map(String::as_str),
            Some(resolved.name.as_str())
        );
        assert_eq!(
            fields.get("Manufacturer").map(String::as_str),
            Some("Texas Instruments")
        );
        assert_eq!(
            fields.get("package").map(String::as_str),
            Some("SO-PowerPAD-8")
        );
        assert_eq!(
            fields.get("Datasheet").map(String::as_str),
            Some(resolved.datasheet.as_str())
        );

        let request = crate::editor::PlaceSymbolRequest {
            prefix: "U".into(),
            part_id: None,
            symbol_id: Some(symbol_id.clone()),
            pin_layout: library.pin_layout_for_placement(&symbol_id),
            pin_electrical: library.pin_electrical_for(&symbol_id),
            default_value: library.default_value_for(&symbol_id),
            footprint_ref,
            fields,
        };
        let uid = Uuid::from_u128(0x9e005430dda800000000000000000001);
        let placed = request.instantiate(uid, "U1".into(), Pos2::new(100.0, 80.0));
        assert_eq!(placed.pins.len(), expected_pins.len());
        for (number, _, electrical) in &expected_pins {
            assert_eq!(
                placed.pin_electrical.get(number),
                Some(&tokito::models::ElectricalPinType::from(*electrical)),
                "electrical type drift for pin {number}"
            );
        }

        let mut editor = crate::editor::SchematicEditor::default();
        editor.symbols.push(placed);
        assert!(
            editor.commit_projection(),
            "canonical core accepts generated symbol"
        );
        let mut document = SchematicDocument::empty();
        crate::editor::sheets::flush_active_sheet(&editor, &mut document, &HashMap::new());
        document.lib_symbols.insert(
            symbol_id.clone(),
            library
                .symbol_text(&symbol_id)
                .expect("generated symbol source text cached"),
        );
        let before_svg = tokito::services::svg_export::document_to_svg(&document);

        let json = serde_json::to_string_pretty(&document).expect("serialize document");
        let reopened: SchematicDocument = serde_json::from_str(&json).expect("reopen document");
        assert_eq!(
            reopened.lib_symbols.get(&symbol_id),
            document.lib_symbols.get(&symbol_id),
            "embedded canonical geometry must be byte-stable"
        );
        assert_eq!(
            reopened.lib_symbols.get(&symbol_id).map(String::as_str),
            Some(exact.as_str()),
            "Desktop must embed the exact compiler-emitted artifact"
        );
        assert_eq!(
            tokito::services::svg_export::document_to_svg(&reopened),
            before_svg,
            "review rendering must be stable after reopen"
        );
        let reopened_symbol = reopened
            .symbols
            .iter()
            .find(|symbol| symbol.id == uid)
            .expect("placed symbol survives reopen");
        assert_eq!(reopened_symbol.pins.len(), expected_pins.len());
        assert_eq!(
            reopened_symbol.footprint_ref.as_deref(),
            (!resolved.footprint.is_empty()).then_some(resolved.footprint.as_str())
        );
        assert_eq!(
            reopened_symbol
                .fields
                .get("Manufacturer")
                .map(String::as_str),
            Some("Texas Instruments")
        );

        let mut hydrated = crate::editor::SchematicEditor::default();
        let sheet_id = editor.active_sheet_id.clone();
        crate::editor::sheets::hydrate_active_sheet(&mut hydrated, &reopened, &sheet_id)
            .expect("hydrate reopened design");
        assert_eq!(hydrated.symbols.len(), 1);
        assert_eq!(hydrated.symbols[0].uid, uid);
        assert_eq!(hydrated.symbols[0].fields, reopened_symbol.fields);
    }

    #[test]
    fn built_in_aux_power_symbols_do_not_depend_on_remote_catalog() {
        let lib = BaseSymbolLibrary::open(None).expect("opens with no store");
        let gnd = lib.symbol("aux:Power_GND").expect("local GND symbol");
        assert!(gnd.power);
        assert!(!gnd.graphics.is_empty());
        assert_eq!(
            lib.pin_layout_for("aux:Power_GND"),
            vec![("1".into(), 0.0, 0.0)]
        );
        assert!(lib.contains("aux:Power_VCC"));
        assert!(lib.contains("aux:Label_Global"));
    }

    // tokito#332: the electrical-type map MUST key by the same wiring key as
    // the pin layout (number, falling back to name). Keying by name first
    // inverted the rule, so on a named-pin part every ERC lookup missed and
    // silently degraded to Unspecified.
    #[test]
    fn pin_electrical_keys_match_pin_layout_keys() {
        let lib = BaseSymbolLibrary::open(None).expect("opens with no store");
        // aux:Power_GND is local (no catalog needed) and has a numbered pin.
        let layout_keys: Vec<String> = lib
            .pin_layout_for("aux:Power_GND")
            .into_iter()
            .map(|(k, _, _)| k)
            .collect();
        let electrical_keys: Vec<String> = lib
            .pin_electrical_for("aux:Power_GND")
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert!(!layout_keys.is_empty(), "fixture symbol has pins");
        assert_eq!(
            layout_keys, electrical_keys,
            "ERC keys must match wiring keys or every lookup misses"
        );
    }

    // tokito#323: the planner writes real intents in the wrong namespace —
    // `Pin_1` where the key is `1`, a function name (`SHIELD`) where the key is
    // a number (`SH`). Those are resolvable locally from the symbol itself;
    // dropping the connection (or re-asking the model) is the wrong answer.
    #[test]
    fn pin_token_normalization_handles_planner_conventions() {
        assert_eq!(normalize_pin_token("Pin_1"), "1");
        assert_eq!(normalize_pin_token("PIN-6"), "6");
        assert_eq!(normalize_pin_token("pin 3"), "3");
        assert_eq!(normalize_pin_token("  A4 "), "a4");
        assert_eq!(normalize_pin_token("SHIELD"), "shield");
        // A pin genuinely named "PIN" style without a digit is left alone.
        assert_eq!(normalize_pin_token("PINA"), "pina");
    }

    // tokito#323 follow-up: the SAME rule must hold for an MPN request. The
    // Place-panel drop, part swap, and the planner's candidate lookup all ask
    // by MPN with no library id — leaving that path on the prefix default
    // reproduced the original bug and fired no warning at all, because the
    // substitute has a perfectly valid (wrong) 2-pin layout.
    #[test]
    fn an_unavailable_mpn_is_never_substituted() {
        let lib = BaseSymbolLibrary::open(None).expect("opens with no store");
        let resolved = lib.resolve_placement(None, Some("USB4110-GF-A"), "J");
        assert_eq!(
            resolved.unresolved_request.as_deref(),
            Some("USB4110-GF-A"),
            "an unresolvable MPN must be reported, not silently swapped"
        );
        assert!(
            resolved.symbol_id.is_none(),
            "a 2-pin generic must not stand in for a requested part"
        );
    }

    // tokito#323: a specific part that cannot be resolved must NOT be replaced
    // by a prefix default. The silent swap of a 16-pin USB-C receptacle for a
    // 2-pin generic left every net unbound and piled 11 name-carrying objects
    // on one coordinate.
    #[test]
    fn an_unavailable_specific_part_is_never_substituted() {
        let lib = BaseSymbolLibrary::open(None).expect("opens with no store");

        let resolved =
            lib.resolve_placement(Some("Connector:USB_C_Receptacle_USB2.0_16P"), None, "J");
        assert_eq!(
            resolved.unresolved_request.as_deref(),
            Some("Connector:USB_C_Receptacle_USB2.0_16P"),
            "the unavailable request must be reported"
        );
        assert!(
            resolved.symbol_id.is_none(),
            "a different part must not be handed back in its place"
        );
        assert!(resolved.pin_layout.is_empty(), "no substitute pin layout");

        // A generic placement (nothing specific requested) may still default.
        let generic = lib.resolve_placement(None, None, "R");
        assert!(generic.unresolved_request.is_none());
        assert!(
            generic.symbol_id.is_some(),
            "prefix defaults remain valid when no part was specified"
        );
    }
}
