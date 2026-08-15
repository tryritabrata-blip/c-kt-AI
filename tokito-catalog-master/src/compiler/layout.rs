//! Layout policy — pipeline doc §6.1.
//!
//! Turns the *semantics* in a [`SymbolSpec`] into geometry. The policy in one
//! paragraph:
//!
//! > Positive supply on top, returns and outputs-of-power on the bottom, driven
//! > inputs on the left, driven outputs on the right. Anything that could sit on
//! > either edge (buses, GPIO banks, passives) is assigned a whole functional
//! > group at a time to whichever vertical edge is shorter. Within an edge, pins
//! > are ordered by group then by pin number. The body grows to fit both the pin
//! > count and the pin labels.
//!
//! Everything is computed in integer hundredths of a millimetre and in *file*
//! orientation (Y **up**, origin at the body centre), matching the `.tokito_sym`
//! coordinate space. [`super::compile`] flips Y for the pins it hands to
//! `SymbolPin`, which stores world orientation (Y down).

use std::collections::BTreeMap;

use crate::model::PinElectrical;
use crate::pipeline::spec::{SpecPin, SymbolSpec};

use super::determinism::{
    ceil_to_grid, label_width_hmm, natural_cmp, GRID_HMM, LABEL_GUTTER_HMM, MAX_BODY_HALF_HMM,
    PIN_LENGTH_HMM, PIN_NAME_OFFSET_HMM, SEPARATOR_MIN_SIDE_PINS,
};
use super::CompileError;

/// Which body edge a pin sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

/// One pin with its resolved geometry, in file coordinates (Y up), hundredths mm.
#[derive(Debug, Clone)]
pub struct PlacedPin<'a> {
    pub spec: &'a SpecPin,
    pub side: Side,
    /// Wire connection point — the outer end of the stub.
    pub conn: (i32, i32),
    /// Inner end of the stub, on the body edge.
    pub body: (i32, i32),
}

/// A complete deterministic placement.
#[derive(Debug, Clone)]
pub struct Layout<'a> {
    /// Half the body width; the body spans `-half_w_hmm ..= half_w_hmm`.
    pub half_w_hmm: i32,
    pub half_h_hmm: i32,
    /// Pins in canonical emission order: Top, Bottom, Left, Right.
    pub pins: Vec<PlacedPin<'a>>,
    /// Y positions of group separators, top to bottom.
    pub separators: Vec<i32>,
    pub has_top_pins: bool,
    pub has_bottom_pins: bool,
}

/// Names that denote a supply *return* rather than a supply.
///
/// **Why this is name-based and not type-based:** KiCad — and therefore
/// `PinElectrical` — types a ground pin as `power_in`, exactly like `VDD`. The
/// electrical enum genuinely cannot distinguish a rail from its return, so the
/// datasheet name is the only signal available. Getting this wrong puts GND on
/// the top edge, which is legible-but-wrong rather than broken, so the list is
/// deliberately conservative: an unrecognised name stays on the supply edge.
const GROUND_BASES: &[&str] = &[
    "GND",
    "GNDA",
    "GNDD",
    "GNDPWR",
    "GNDREF",
    "AGND",
    "DGND",
    "PGND",
    "SGND",
    "VSS",
    "VSSA",
    "VSSD",
    "VEE",
    "VNEG",
    "EP",
    "EPAD",
    "PAD",
    "EXPOSEDPAD",
    "THERMALPAD",
];

/// Where a pin's side comes from.
enum Assignment {
    /// The electrical type (or a ground name) determines the edge outright.
    Fixed(Side),
    /// Could sit on either vertical edge; resolved by group balancing.
    Balanced,
}

/// Compute the deterministic placement for `spec`.
pub fn place(spec: &SymbolSpec) -> Result<Layout<'_>, CompileError> {
    let mut top = Vec::new();
    let mut bottom = Vec::new();
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut balanced: BTreeMap<GroupKey<'_>, Vec<&SpecPin>> = BTreeMap::new();

    for pin in &spec.pins {
        match classify(pin) {
            Assignment::Fixed(Side::Top) => top.push(pin),
            Assignment::Fixed(Side::Bottom) => bottom.push(pin),
            Assignment::Fixed(Side::Left) => left.push(pin),
            Assignment::Fixed(Side::Right) => right.push(pin),
            Assignment::Balanced => balanced
                .entry(GroupKey(pin.group_key()))
                .or_default()
                .push(pin),
        }
    }

    // Hand each ambiguous group, whole, to the shorter vertical edge; ties go
    // left. Iterating a `BTreeMap` means groups are visited in sorted key order,
    // so the assignment depends on the *content* of the spec and not on the order
    // the extractor happened to emit its pins.
    for (_, group) in balanced {
        if right.len() < left.len() {
            right.extend(group);
        } else {
            left.extend(group);
        }
    }

    for side in [&mut top, &mut bottom, &mut left, &mut right] {
        side.sort_by(|a, b| {
            natural_cmp(a.group_key(), b.group_key())
                .then_with(|| natural_cmp(&a.number, &b.number))
        });
    }

    let rows = left.len().max(right.len());
    let cols = top.len().max(bottom.len());

    // Grid-aligned centring. `(n - 1) / 2` pitches is the true centre offset;
    // rounding it *up* to a whole pitch keeps every pin on the electrical grid
    // even when the count is even (which would otherwise land pins on half-grid
    // positions). The cost is that an even edge sits half a pitch high.
    let row_start = ceil_to_grid(span_hmm(rows) / 2);
    let col_start = -ceil_to_grid(span_hmm(cols) / 2);

    let mut half_h = row_start + GRID_HMM;
    let mut half_w = -col_start + GRID_HMM;

    // Grow the body so labels fit inside it. Left and right labels are drawn
    // horizontally inward from their edges, so they compete for width; top and
    // bottom labels are drawn rotated, so they compete for height.
    half_w = half_w.max(ceil_to_grid(half_of(
        max_label_hmm(&left) + max_label_hmm(&right) + 2 * PIN_NAME_OFFSET_HMM + LABEL_GUTTER_HMM,
    )));
    half_h = half_h.max(ceil_to_grid(half_of(
        max_label_hmm(&top) + max_label_hmm(&bottom) + 2 * PIN_NAME_OFFSET_HMM + LABEL_GUTTER_HMM,
    )));

    if half_w > MAX_BODY_HALF_HMM || half_h > MAX_BODY_HALF_HMM {
        return Err(CompileError::BodyTooLarge {
            width_hmm: 2 * half_w,
            height_hmm: 2 * half_h,
        });
    }

    let mut pins = Vec::with_capacity(spec.pins.len());

    for (index, pin) in top.iter().enumerate() {
        let x = col_start + step(index);
        pins.push(PlacedPin {
            spec: pin,
            side: Side::Top,
            conn: (x, half_h + PIN_LENGTH_HMM),
            body: (x, half_h),
        });
    }
    for (index, pin) in bottom.iter().enumerate() {
        let x = col_start + step(index);
        pins.push(PlacedPin {
            spec: pin,
            side: Side::Bottom,
            conn: (x, -half_h - PIN_LENGTH_HMM),
            body: (x, -half_h),
        });
    }
    for (index, pin) in left.iter().enumerate() {
        let y = row_start - step(index);
        pins.push(PlacedPin {
            spec: pin,
            side: Side::Left,
            conn: (-half_w - PIN_LENGTH_HMM, y),
            body: (-half_w, y),
        });
    }
    for (index, pin) in right.iter().enumerate() {
        let y = row_start - step(index);
        pins.push(PlacedPin {
            spec: pin,
            side: Side::Right,
            conn: (half_w + PIN_LENGTH_HMM, y),
            body: (half_w, y),
        });
    }

    let mut separators = separator_ys(&left, row_start);
    separators.extend(separator_ys(&right, row_start));
    // A separator spans the full body width, so left and right can ask for the
    // same line. Dedup, then order top-to-bottom.
    separators.sort_unstable();
    separators.dedup();
    separators.reverse();

    Ok(Layout {
        half_w_hmm: half_w,
        half_h_hmm: half_h,
        pins,
        separators,
        has_top_pins: !top.is_empty(),
        has_bottom_pins: !bottom.is_empty(),
    })
}

/// Side for a pin, before group balancing.
fn classify(pin: &SpecPin) -> Assignment {
    if is_ground_name(&pin.name) {
        return Assignment::Fixed(Side::Bottom);
    }
    match pin.electrical {
        PinElectrical::PowerIn => Assignment::Fixed(Side::Top),
        // `power_out` is a supply this part *sources* — it belongs with the
        // bottom rail group, not among signal outputs.
        PinElectrical::PowerOut => Assignment::Fixed(Side::Bottom),
        // No-connects are parked on the bottom edge so they never interrupt a
        // signal edge that a user is trying to read.
        PinElectrical::NoConnect => Assignment::Fixed(Side::Bottom),
        PinElectrical::Input => Assignment::Fixed(Side::Left),
        PinElectrical::Output
        | PinElectrical::TriState
        | PinElectrical::OpenCollector
        | PinElectrical::OpenEmitter => Assignment::Fixed(Side::Right),
        // Bidirectional buses, GPIO banks and undriven pins have no inherent
        // side; balancing decides.
        PinElectrical::Bidirectional
        | PinElectrical::Passive
        | PinElectrical::Free
        | PinElectrical::Unspecified => Assignment::Balanced,
    }
}

fn is_ground_name(name: &str) -> bool {
    GROUND_BASES.contains(&ground_base(name).as_str())
}

/// Fold `GND2`, `GND_2` and `VSS3` onto their base name.
fn ground_base(name: &str) -> String {
    let upper = name.trim().to_ascii_uppercase();
    upper
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches(['_', '-'])
        .to_string()
}

/// Distance spanned by `count` pins at one pitch apart.
fn span_hmm(count: usize) -> i32 {
    i32::try_from(count.saturating_sub(1)).unwrap_or(i32::MAX / GRID_HMM) * GRID_HMM
}

/// Offset of the `index`-th pin along its edge.
fn step(index: usize) -> i32 {
    i32::try_from(index).unwrap_or(i32::MAX / GRID_HMM) * GRID_HMM
}

/// Round a full extent up to a half extent (so the body stays symmetric).
fn half_of(full: i32) -> i32 {
    (full + 1) / 2
}

fn max_label_hmm(pins: &[&SpecPin]) -> i32 {
    pins.iter()
        .map(|p| label_width_hmm(&p.name))
        .max()
        .unwrap_or(0)
}

/// Y positions where the group changes along one vertical edge.
///
/// Empty unless the edge carries at least two distinct groups *and* enough pins
/// to be worth annotating — see [`SEPARATOR_MIN_SIDE_PINS`].
fn separator_ys(side: &[&SpecPin], row_start: i32) -> Vec<i32> {
    if side.len() < SEPARATOR_MIN_SIDE_PINS {
        return Vec::new();
    }
    let distinct = side
        .iter()
        .map(|p| p.group_key())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if distinct < 2 {
        return Vec::new();
    }

    let mut out = Vec::new();
    for index in 1..side.len() {
        if side[index].group_key() != side[index - 1].group_key() {
            let above = row_start - step(index - 1);
            let below = row_start - step(index);
            // Both are multiples of the grid and one pitch apart, so the midpoint
            // is exact integer arithmetic — no rounding to reason about.
            out.push((above + below) / 2);
        }
    }
    out
}

/// Group key wrapper so `BTreeMap` orders groups naturally rather than by bytes.
#[derive(PartialEq, Eq)]
struct GroupKey<'a>(&'a str);

impl Ord for GroupKey<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        natural_cmp(self.0, other.0)
    }
}

impl PartialOrd for GroupKey<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ground_names_fold_onto_their_base() {
        for name in ["GND", "gnd", "GND2", "GND_3", "VSS", "VSSA", "AGND", "EPAD"] {
            assert!(is_ground_name(name), "{name} should read as ground");
        }
        for name in ["VDD", "VDDA", "VCC", "VIN", "VOUT", "GNDER", "PA0"] {
            assert!(!is_ground_name(name), "{name} should not read as ground");
        }
    }

    #[test]
    fn power_in_splits_by_name_not_type() {
        let vdd = pin("1", "VDD", PinElectrical::PowerIn);
        let gnd = pin("2", "GND", PinElectrical::PowerIn);
        assert!(matches!(classify(&vdd), Assignment::Fixed(Side::Top)));
        assert!(matches!(classify(&gnd), Assignment::Fixed(Side::Bottom)));
    }

    fn pin(number: &str, name: &str, electrical: PinElectrical) -> SpecPin {
        SpecPin {
            number: number.to_string(),
            name: name.to_string(),
            electrical,
            style: crate::model::PinStyle::Line,
            group: None,
            unit: 1,
            hidden: false,
            confidence: 0.99,
            evidence_region_ids: vec!["r_pinout_01".to_string()],
        }
    }
}
