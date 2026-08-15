//! Deterministic `SymbolSpec` → `Symbol` compiler — pipeline doc §6.
//!
//! This is the deterministic half of the product's core rule:
//!
//! > Models interpret datasheet evidence. Deterministic code constructs symbols.
//!
//! [`compile`] takes a validated [`SymbolSpec`] — semantics only, no coordinates
//! — and constructs the canonical [`Symbol`] that `symbol_format::writer`
//! serializes to `.tokito_sym`. There is no second serializer: the compiler is
//! just another producer of the one `Symbol` type the parser and the canvas
//! already share.
//!
//! ## The determinism gate
//!
//! Same normalized spec + same [`LAYOUT_POLICY_VERSION`] + same
//! [`COMPILER_VERSION`] ⇒ byte-identical output. Three properties hold it up:
//!
//! - Layout arithmetic is integer (see [`determinism`]).
//! - Pin ordering derives from pin content, never from input order.
//! - No time-varying value is written into the symbol — notably not
//!   `provenance.extracted_at`, which is why it is absent from
//!   [`determinism::CANONICAL_PROPERTY_ORDER`].
//!
//! The gate is enforced by test, not by convention — see `compiler/tests.rs`.
//!
//! ## Scope note: multi-unit parts
//!
//! Pipeline doc §6.3 requires valid multi-unit revisions to be marked
//! *unavailable for placement* rather than flattened into an electrically
//! incorrect single-unit symbol. `Symbol` has no per-pin unit field, so
//! flattening is the only thing this compiler *could* do — and that would drop
//! pins, which §7 forbids outright ("No pin may disappear"). So [`compile`]
//! refuses with [`CompileError::MultiUnitUnsupported`], and marking the revision
//! unavailable is the ingestion layer's job. Supporting them properly means
//! teaching `Symbol` about units first.

use crate::conversion::{convert_electrical, convert_style};
use crate::pipeline::error::PipelineError;
use crate::pipeline::spec::SymbolSpec;
use crate::symbol_format::{FillMode, Symbol, SymbolGraphic, SymbolPin, SymbolProperty};

pub mod determinism;
pub mod layout;

#[cfg(test)]
mod tests;

pub use determinism::{COMPILER_VERSION, LAYOUT_POLICY_VERSION};

use determinism::{
    hmm_to_mm, hmm_to_mm_f64, BODY_STROKE_MM, FONT_SIZE_MM, PIN_LENGTH_HMM, PIN_NAME_OFFSET_MM,
    PROPERTY_GAP_HMM, SEPARATOR_STROKE_MM,
};

/// Why a validated spec could not be turned into geometry.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompileError {
    /// The spec failed [`SymbolSpec::validate`]. Forwarded unchanged so callers
    /// can still distinguish abstention from invalidity.
    #[error(transparent)]
    Spec(#[from] PipelineError),

    /// Multi-unit part — see the module note.
    #[error(
        "spec declares {units} functional units; multi-unit symbols are not placeable yet \
         (pipeline doc §6.3) and must be marked unavailable rather than flattened"
    )]
    MultiUnitUnsupported { units: u8 },

    /// Layout exceeded [`determinism::MAX_BODY_HALF_HMM`].
    #[error(
        "body would be {}x{} mm, beyond the sanity ceiling",
        hmm_to_mm(*width_hmm),
        hmm_to_mm(*height_hmm)
    )]
    BodyTooLarge { width_hmm: i32, height_hmm: i32 },
}

impl From<CompileError> for PipelineError {
    /// Collapse into the pipeline-wide error surface (CONTRACTS.md §6).
    ///
    /// A spec failure keeps its original variant — turning `SpecInvalid` into
    /// `CompilerFailed` would tell the caller the compiler is broken when the
    /// real problem is upstream.
    fn from(error: CompileError) -> Self {
        match error {
            CompileError::Spec(inner) => inner,
            other => PipelineError::CompilerFailed {
                reason: other.to_string(),
            },
        }
    }
}

/// Compile a `SymbolSpec` into the canonical Tokito [`Symbol`].
///
/// Validates first — an unvalidated spec must never reach layout, or a
/// sub-threshold pin could be silently rendered as fact.
pub fn compile(spec: &SymbolSpec) -> Result<Symbol, CompileError> {
    spec.validate()?;

    let units = spec.unit_count();
    if units > 1 {
        return Err(CompileError::MultiUnitUnsupported { units });
    }

    let layout = layout::place(spec)?;

    let pins = layout
        .pins
        .iter()
        .map(|placed| SymbolPin {
            number: placed.spec.number.clone(),
            name: placed.spec.name.clone(),
            electrical: convert_electrical(placed.spec.electrical),
            style: convert_style(placed.spec.style),
            // Layout is file orientation (Y up); `SymbolPin` stores world
            // orientation (Y down), so both endpoints' Y are negated.
            x: hmm_to_mm(placed.conn.0),
            y: -hmm_to_mm(placed.conn.1),
            body_x: hmm_to_mm(placed.body.0),
            body_y: -hmm_to_mm(placed.body.1),
            length_mm: hmm_to_mm(PIN_LENGTH_HMM),
            hidden: placed.spec.hidden,
        })
        .collect();

    Ok(Symbol {
        name: spec.mpn.clone(),
        // The compiled symbol is self-contained: generated revisions never
        // inherit from a parent the catalog would have to resolve separately.
        extends: None,
        power: false,
        pin_numbers_hidden: false,
        pin_names_hidden: false,
        pin_name_offset_mm: PIN_NAME_OFFSET_MM,
        unit_count: 1,
        graphics: body_graphics(&layout),
        pins,
        properties: properties(spec, &layout),
    })
}

/// Body outline plus any group separators, in file orientation (Y up).
fn body_graphics(layout: &layout::Layout<'_>) -> Vec<SymbolGraphic> {
    let half_w = hmm_to_mm_f64(layout.half_w_hmm);
    let half_h = hmm_to_mm_f64(layout.half_h_hmm);

    let mut graphics = Vec::with_capacity(1 + layout.separators.len());

    let mut body = SymbolGraphic::empty("rectangle");
    body.start = Some([-half_w, half_h]);
    body.end = Some([half_w, -half_h]);
    body.fill = FillMode::Background;
    body.stroke_width_mm = BODY_STROKE_MM;
    graphics.push(body);

    for y_hmm in &layout.separators {
        let y = hmm_to_mm_f64(*y_hmm);
        let mut separator = SymbolGraphic::empty("polyline");
        separator.points = vec![[-half_w, y], [half_w, y]];
        separator.fill = FillMode::None;
        separator.stroke_width_mm = SEPARATOR_STROKE_MM;
        graphics.push(separator);
    }

    graphics
}

/// The canonical property block.
///
/// Every property is emitted even when its value is empty, so the block has one
/// fixed shape per compiler version. `Reference` and `Value` are visible and sit
/// clear of any top/bottom pin stubs; the rest are hidden metadata at the origin.
///
/// The order below *is* the canonical order.
/// [`determinism::CANONICAL_PROPERTY_ORDER`] documents it as a constant for other
/// crates to read, and `property_names_match_the_canonical_order` keeps the two
/// in step.
fn properties(spec: &SymbolSpec, layout: &layout::Layout<'_>) -> Vec<SymbolProperty> {
    let x_mm = hmm_to_mm(-layout.half_w_hmm);

    // Reference and Value clear the pin stubs on the edges they sit beside.
    let top_clearance = if layout.has_top_pins {
        PIN_LENGTH_HMM
    } else {
        0
    };
    let bottom_clearance = if layout.has_bottom_pins {
        PIN_LENGTH_HMM
    } else {
        0
    };
    let reference_y = hmm_to_mm(layout.half_h_hmm + top_clearance + PROPERTY_GAP_HMM);
    let value_y = -hmm_to_mm(layout.half_h_hmm + bottom_clearance + PROPERTY_GAP_HMM);

    let visible = |name: &str, text: String, y: f32| SymbolProperty {
        name: name.to_string(),
        default_text: text,
        x_mm,
        y_mm: y,
        rot_deg: 0.0,
        hide: false,
        font_h_mm: FONT_SIZE_MM,
        font_w_mm: FONT_SIZE_MM,
    };
    let hidden = |name: &str, text: String| SymbolProperty {
        name: name.to_string(),
        default_text: text,
        x_mm: 0.0,
        y_mm: 0.0,
        rot_deg: 0.0,
        hide: true,
        font_h_mm: FONT_SIZE_MM,
        font_w_mm: FONT_SIZE_MM,
    };

    vec![
        visible("Reference", spec.reference_prefix.clone(), reference_y),
        visible("Value", spec.mpn.clone(), value_y),
        hidden("Footprint", spec.properties.footprint.clone()),
        hidden("Datasheet", spec.properties.datasheet.clone()),
        hidden("Description", spec.properties.description.clone()),
        hidden("ki_keywords", spec.properties.keywords.clone()),
        hidden("MPN", spec.mpn.clone()),
        hidden("Manufacturer", spec.manufacturer.clone()),
        hidden("package", spec.package.clone()),
        hidden(
            "Tokito_Extractor",
            spec.provenance.extractor_version.clone(),
        ),
        hidden("Tokito_Extractor_Model", spec.provenance.model.clone()),
        hidden("Tokito_Compiler", COMPILER_VERSION.to_string()),
        hidden("Tokito_Layout_Policy", LAYOUT_POLICY_VERSION.to_string()),
        hidden(
            "Tokito_Evidence_Datasheet",
            spec.provenance.evidence_datasheet_id.clone(),
        ),
        hidden(
            "Tokito_Evidence_SHA256",
            spec.provenance.evidence_content_sha256.clone(),
        ),
    ]
}
