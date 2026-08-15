//! Pinned quantities and orderings — everything the determinism gate depends on.
//!
//! Pipeline doc §6.2:
//!
//! > The same normalized `SymbolSpec`, layout-policy version, and compiler
//! > version must produce byte-identical canonical output and the same content
//! > hash. Sorting, spacing, text measurement, float formatting, and default
//! > properties are pinned.
//!
//! This module is where those pins live. Two rules keep them honest:
//!
//! 1. **Layout arithmetic is integer.** Every geometric quantity is an `i32` in
//!    hundredths of a millimetre (`_HMM`), converted to `f32` millimetres only
//!    at the very end. Floating-point accumulation would make the output
//!    sensitive to evaluation order and target FPU behaviour, which is exactly
//!    what a byte-identical gate forbids.
//! 2. **Ordering never depends on input order.** Pins are sorted by their own
//!    content (group, then number), so an extractor that emits the same pins in
//!    a different sequence still compiles to the same bytes.
//!
//! Float *formatting* is not pinned here — it is owned by
//! `symbol_format::writer`, which is the only code that turns a coordinate into
//! text. Changing either this module or that formatter changes the output bytes
//! and therefore requires a [`LAYOUT_POLICY_VERSION`] bump.

use std::cmp::Ordering;

/// Layout policy identity, recorded in provenance.
///
/// **Bump this** whenever a rule in [`super::layout`] changes the geometry it
/// produces, including a change to any constant below. Consumers use it to tell
/// "same symbol" from "same part, re-laid-out".
pub const LAYOUT_POLICY_VERSION: &str = "layout@0.1.1";

/// Compiler identity, recorded in provenance.
pub const COMPILER_VERSION: &str = "tokito-catalog.compiler@0.1.0";

/// The electrical grid: 2.54 mm (100 mil), in hundredths of a mm.
///
/// **Why every pin must land on it:** pipeline doc §7 — a pin off the electrical
/// grid cannot be wired by the schematic editor's snapping, so an off-grid pin is
/// an unusable symbol rather than a cosmetic flaw.
pub const GRID_HMM: i32 = 254;

/// Pin stub length. One grid step, inward-facing.
pub const PIN_LENGTH_HMM: i32 = 254;

/// Pin-name inset from the body edge, for label-width arithmetic.
///
/// KiCad's default is 0.508 mm; 51 hundredths is that value rounded up so the
/// integer layout math stays exact. The value written into the symbol header is
/// the unrounded [`PIN_NAME_OFFSET_MM`].
pub const PIN_NAME_OFFSET_HMM: i32 = 51;

/// Pin-name inset as written to `(pin_names (offset …))`.
pub const PIN_NAME_OFFSET_MM: f32 = 0.508;

/// Horizontal advance per character of a pin label at the default font size.
///
/// **Why a fixed advance:** real text measurement needs font metrics, and those
/// vary by build, platform and font version — a determinism gate cannot depend
/// on them. 0.84 mm is a deliberate slight over-estimate of the KiCad stroke
/// font at 1.27 mm, so labels get *more* room than they need rather than
/// colliding. It is an approximation by design, not a bug to refine into
/// per-glyph metrics.
pub const LABEL_CHAR_ADVANCE_HMM: i32 = 84;

/// Clear gutter between the left and right label columns inside the body.
pub const LABEL_GUTTER_HMM: i32 = GRID_HMM;

/// Gap between the body (or the outermost pin) and the Reference/Value text.
pub const PROPERTY_GAP_HMM: i32 = 127;

/// Default font size for properties and labels, mm.
pub const FONT_SIZE_MM: f32 = 1.27;

/// Body outline stroke width, mm.
pub const BODY_STROKE_MM: f32 = 0.254;

/// Group-separator stroke width, mm. Lighter than the body outline so a
/// separator reads as a hint rather than a second body edge.
pub const SEPARATOR_STROKE_MM: f32 = 0.127;

/// Minimum pins on one side before group separators are drawn.
///
/// **Why a threshold at all:** pipeline doc §6.1 allows separators "only when
/// they improve readability". On a 3-pin edge they are visual noise; on a
/// 16-pin GPIO bank they are the only thing making the banks legible.
pub const SEPARATOR_MIN_SIDE_PINS: usize = 6;

/// Sanity ceiling on half the body extent (≈ 254 mm half, 508 mm full).
///
/// A symbol this large is a reconciliation failure upstream, not a layout to
/// serialize.
pub const MAX_BODY_HALF_HMM: i32 = 25_400;

/// Canonical property order. CONTRACTS.md §5 / pipeline doc §6.1.
///
/// **Why a fixed list rather than insertion order:** the property block is part
/// of the hashed bytes. Emitting *every* entry in *this* order — including the
/// ones whose value is empty — means the property section has one fixed shape
/// per compiler version, so two runs cannot differ by a field the extractor
/// happened to omit.
///
/// **`extracted_at` is deliberately absent.** It is the one piece of provenance
/// that varies between two runs over identical evidence, and CONTRACTS.md §5
/// requires the content hash to be stable across such runs. It lives in the
/// [`crate::pipeline::status::Provenance`] record instead, which is stored
/// beside the symbol rather than inside it.
pub const CANONICAL_PROPERTY_ORDER: &[&str] = &[
    "Reference",
    "Value",
    "Footprint",
    "Datasheet",
    "Description",
    "ki_keywords",
    "MPN",
    "Manufacturer",
    // Lowercase deliberately. Pipeline doc §6.1 spells this key `package` while
    // capitalising its neighbours, and `tokito-dsvire`'s `scripts/verify.py`
    // asserts the lowercase form (its own symbol fixtures emit
    // `(property "package" …)`). Capitalising it here would fail the Wave D
    // success-criteria verifier. Lowercase keys are not unusual in this list
    // anyway — `ki_keywords` is one.
    "package",
    "Tokito_Extractor",
    "Tokito_Extractor_Model",
    "Tokito_Compiler",
    "Tokito_Layout_Policy",
    "Tokito_Evidence_Datasheet",
    "Tokito_Evidence_SHA256",
];

/// Width of a pin label in hundredths of a mm.
pub fn label_width_hmm(label: &str) -> i32 {
    let chars = i32::try_from(label.chars().count()).unwrap_or(i32::MAX / LABEL_CHAR_ADVANCE_HMM);
    chars.saturating_mul(LABEL_CHAR_ADVANCE_HMM)
}

/// Round `value` up to the next whole [`GRID_HMM`] step.
pub fn ceil_to_grid(value: i32) -> i32 {
    if value <= 0 {
        return 0;
    }
    let steps = (value + GRID_HMM - 1) / GRID_HMM;
    steps * GRID_HMM
}

/// Hundredths of a mm → mm.
pub fn hmm_to_mm(value: i32) -> f32 {
    value as f32 / 100.0
}

/// Hundredths of a mm → mm, for graphic coordinates stored as `f64`.
pub fn hmm_to_mm_f64(value: i32) -> f64 {
    f64::from(value) / 100.0
}

/// Human/natural ordering: digit runs compare numerically, so `"2"` sorts before
/// `"10"` and `"A2"` before `"A10"`.
///
/// **Why not plain `str` ordering:** pin numbers are strings but are read as
/// numbers. Lexicographic order would put pin 10 between 1 and 2, producing a
/// symbol whose left edge counts 1, 10, 11, 2 — technically deterministic, but
/// unusable.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut left = chunks(a);
    let mut right = chunks(b);

    loop {
        match (left.next(), right.next()) {
            (None, None) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) => {
                let ord = match (l, r) {
                    (Chunk::Digits(l), Chunk::Digits(r)) => cmp_numeric(l, r),
                    // Numbers before letters: pin "9" precedes pin "A1".
                    (Chunk::Digits(_), Chunk::Other(_)) => Ordering::Less,
                    (Chunk::Other(_), Chunk::Digits(_)) => Ordering::Greater,
                    (Chunk::Other(l), Chunk::Other(r)) => l.cmp(r),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }

    // Equal chunk-wise but not byte-wise ("01" vs "1"): fall back to a byte
    // compare so the ordering stays total and antisymmetric. Without this a sort
    // could observe two distinct keys as equal and reorder them by input order.
    a.cmp(b)
}

/// Compare two digit runs by value, ignoring leading zeros.
fn cmp_numeric(a: &str, b: &str) -> Ordering {
    let a = a.trim_start_matches('0');
    let b = b.trim_start_matches('0');
    // Longer digit string wins once leading zeros are gone — this handles
    // numbers far beyond `u64` without parsing.
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

enum Chunk<'a> {
    Digits(&'a str),
    Other(&'a str),
}

/// Split a string into alternating digit / non-digit runs.
fn chunks(s: &str) -> impl Iterator<Item = Chunk<'_>> {
    let mut rest = s;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let digits = rest.starts_with(|c: char| c.is_ascii_digit());
        let end = rest
            .find(|c: char| c.is_ascii_digit() != digits)
            .unwrap_or(rest.len());
        let (head, tail) = rest.split_at(end);
        rest = tail;
        Some(if digits {
            Chunk::Digits(head)
        } else {
            Chunk::Other(head)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order_sorts_pin_numbers_numerically() {
        let mut pins = vec!["10", "2", "1", "20", "3"];
        pins.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(pins, ["1", "2", "3", "10", "20"]);
    }

    #[test]
    fn natural_order_handles_bga_style_keys() {
        let mut pins = vec!["B10", "A2", "A10", "B2", "A1"];
        pins.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(pins, ["A1", "A2", "A10", "B2", "B10"]);
    }

    #[test]
    fn numbers_sort_before_letters() {
        assert_eq!(natural_cmp("9", "A1"), Ordering::Less);
        assert_eq!(natural_cmp("A1", "9"), Ordering::Greater);
    }

    #[test]
    fn natural_order_is_a_total_order() {
        // Chunk-equal but distinct keys must not compare Equal, or a sort could
        // fall back to input order and break determinism.
        assert_eq!(natural_cmp("01", "1"), Ordering::Less);
        assert_eq!(natural_cmp("1", "01"), Ordering::Greater);
        assert_eq!(natural_cmp("1", "1"), Ordering::Equal);
    }

    #[test]
    fn natural_order_handles_huge_numbers() {
        let big = "9".repeat(40);
        let bigger = format!("1{}", "0".repeat(40));
        assert_eq!(natural_cmp(&big, &bigger), Ordering::Less);
    }

    #[test]
    fn grid_ceiling_snaps_upward() {
        assert_eq!(ceil_to_grid(0), 0);
        assert_eq!(ceil_to_grid(1), GRID_HMM);
        assert_eq!(ceil_to_grid(127), GRID_HMM);
        assert_eq!(ceil_to_grid(254), 254);
        assert_eq!(ceil_to_grid(255), 508);
        assert_eq!(ceil_to_grid(-5), 0);
    }

    #[test]
    fn label_width_scales_with_character_count() {
        assert_eq!(label_width_hmm(""), 0);
        assert_eq!(label_width_hmm("VDD"), 3 * LABEL_CHAR_ADVANCE_HMM);
        // Multi-byte characters count once, not per byte.
        assert_eq!(label_width_hmm("Ω"), LABEL_CHAR_ADVANCE_HMM);
    }

    /// `extracted_at` in the property block would break the determinism gate.
    #[test]
    fn canonical_property_order_carries_no_timestamp() {
        assert!(!CANONICAL_PROPERTY_ORDER.contains(&"extracted_at"));
        assert!(!CANONICAL_PROPERTY_ORDER
            .iter()
            .any(|p| p.to_ascii_lowercase().contains("_at")));
        assert_eq!(CANONICAL_PROPERTY_ORDER[0], "Reference");
        assert_eq!(CANONICAL_PROPERTY_ORDER[1], "Value");
    }
}
