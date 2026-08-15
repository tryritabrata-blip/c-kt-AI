//! The determinism gate, plus the layout-policy assertions that hold it up.
//!
//! ## Why the fixture is synthetic
//!
//! `fixtures/layout_policy_v1.spec.json` is a made-up part
//! (`Tokito Test Fixtures / LAYOUT-POLICY-V1`), not a real MPN. That is
//! deliberate. This test's job is to pin *layout policy*, so the fixture is
//! shaped to exercise every branch of it in one symbol: supply pins that split
//! top/bottom by name, a no-connect, driven inputs and outputs, two balanced
//! bidirectional banks, an ungrouped passive, and enough pins per side to trigger
//! group separators.
//!
//! A real part would exercise a subset of that while also asserting pin facts
//! this repo cannot verify — a wrong pinout checked in as a fixture is worse than
//! no fixture. The real-part evidence bundle is Wave B.3's deliverable
//! (`tokito-dsvire` issue #1); when it lands, an end-to-end fixture belongs
//! beside it, not here.
//!
//! ## Regenerating the golden file
//!
//! After an *intentional* layout change, bump
//! [`LAYOUT_POLICY_VERSION`] and run:
//!
//! ```text
//! TOKITO_UPDATE_GOLDEN=1 cargo test -p tokito-catalog compiler
//! ```
//!
//! Then read the diff before committing it — an unexplained change to these
//! bytes is a determinism regression, and the whole point of the gate is that it
//! cannot be waved through.

use std::path::PathBuf;

use super::*;
use crate::pipeline::error::PipelineError;
use crate::pipeline::spec::SymbolSpec;
use crate::symbol_format::{symbol_to_library_text, PinElectrical, PinGraphicStyle, SymbolLibFile};

const SPEC_FIXTURE: &str = include_str!("fixtures/layout_policy_v1.spec.json");
const GOLDEN_NAME: &str = "layout_policy_v1.tokito_sym";

fn golden_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src/compiler/fixtures")
        .join(GOLDEN_NAME)
}

fn fixture_spec() -> SymbolSpec {
    serde_json::from_str(SPEC_FIXTURE).expect("fixture spec must parse")
}

fn compiled_text() -> String {
    let symbol = compile(&fixture_spec()).expect("fixture must compile");
    symbol_to_library_text(&symbol)
}

// ---------------------------------------------------------------------------
// The gate
// ---------------------------------------------------------------------------

/// **The determinism gate.** Byte-identical `.tokito_sym` for the fixture spec.
#[test]
fn golden_tokito_sym_is_byte_identical() {
    let produced = compiled_text();
    let path = golden_path();

    if std::env::var_os("TOKITO_UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("fixtures dir")).expect("create fixtures dir");
        std::fs::write(&path, produced.as_bytes()).expect("write golden");
        eprintln!("updated golden: {}", path.display());
        return;
    }

    let expected = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "missing golden {}: {e}\n\
             generate it with TOKITO_UPDATE_GOLDEN=1 cargo test -p tokito-catalog compiler",
            path.display()
        )
    });

    // Compare as bytes: a line-ending or trailing-whitespace change is exactly
    // the kind of drift this gate exists to catch.
    if produced.as_bytes() != expected.as_bytes() {
        panic!("{}", mismatch_report(&produced, &expected, &path));
    }
}

/// Readable explanation of a golden mismatch.
///
/// **Why not just `assert_eq!` on the two byte slices:** it prints both files as
/// decimal byte arrays. For a 5 KB symbol that is thousands of integers and
/// tells you nothing about what actually changed. This reports the first
/// differing line, and names a line-ending mismatch explicitly — that one is a
/// checkout artefact rather than compiler drift, and it is the single most
/// likely way for this test to fail on a machine that did not write the golden.
fn mismatch_report(produced: &str, expected: &str, path: &std::path::Path) -> String {
    let mut report = format!(
        "compiled output differs from the golden {}\n  produced {} bytes, golden {} bytes\n",
        path.display(),
        produced.len(),
        expected.len()
    );

    if expected.contains("\r\n") && !produced.contains("\r\n") {
        report.push_str(
            "\n  The golden on disk has CRLF endings; the compiler emits LF. That is a \
             checkout artefact, not drift — check that .gitattributes still marks \
             *.tokito_sym as `text eol=lf`.\n",
        );
        return report;
    }

    // Count newlines over bytes, not chars: the offset comes from a byte
    // comparison and may not sit on a UTF-8 boundary.
    let offset = produced
        .as_bytes()
        .iter()
        .zip(expected.as_bytes())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| produced.len().min(expected.len()));
    let line_no = produced.as_bytes()[..offset]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1;
    let line_of = |text: &str| {
        text.lines()
            .nth(line_no - 1)
            .unwrap_or("<past end of file>")
            .to_string()
    };

    report.push_str(&format!(
        "  first difference at byte {offset}, line {line_no}\n    produced: {:?}\n    golden:   {:?}\n",
        line_of(produced),
        line_of(expected),
    ));
    report.push_str(
        "\n  If the change is intentional, bump LAYOUT_POLICY_VERSION and regenerate with \
         TOKITO_UPDATE_GOLDEN=1.\n",
    );
    report
}

/// Compiling twice in one process must not differ — catches any reliance on
/// hashing order, allocation addresses, or a wall clock.
#[test]
fn compilation_is_repeatable() {
    assert_eq!(compiled_text(), compiled_text());
}

/// Reordering the input pins must not change a single byte.
///
/// **Why this matters:** the extractor makes two independent passes over a
/// datasheet and has no guaranteed emission order. If output depended on input
/// order, two runs over the same evidence would publish two revisions of the same
/// part — breaking the idempotency requirement in pipeline doc §2.
#[test]
fn output_is_independent_of_input_pin_order() {
    let baseline = compiled_text();

    let mut reversed = fixture_spec();
    reversed.pins.reverse();
    let from_reversed = symbol_to_library_text(&compile(&reversed).expect("compiles"));
    assert_eq!(
        baseline, from_reversed,
        "reversing pin order changed output"
    );

    // A rotation is a different permutation again — not just the mirror of the
    // reversal, so it catches ordering bugs a symmetric test would miss.
    let mut rotated = fixture_spec();
    rotated.pins.rotate_left(7);
    let from_rotated = symbol_to_library_text(&compile(&rotated).expect("compiles"));
    assert_eq!(baseline, from_rotated, "rotating pin order changed output");
}

/// No timestamp may reach the serialized symbol, or two runs over the same
/// evidence would hash differently (CONTRACTS.md §5).
#[test]
fn extraction_timestamp_does_not_reach_the_output() {
    let baseline = compiled_text();

    let mut later = fixture_spec();
    later.provenance.extracted_at = "2027-01-01T00:00:00Z".parse().unwrap();
    let from_later = symbol_to_library_text(&compile(&later).expect("compiles"));

    assert_eq!(
        baseline, from_later,
        "extracted_at leaked into the compiled symbol"
    );
    assert!(!baseline.contains("2026-08-08"), "timestamp text in output");
}

// ---------------------------------------------------------------------------
// Product gate §7: nothing may be lost in compile → serialize → parse
// ---------------------------------------------------------------------------

/// Pipeline doc §7: "No pin may disappear, change its connectivity number, lose
/// provenance, or move off the allowed electrical grid during compilation or
/// serialization."
#[test]
fn round_trip_preserves_every_pin() {
    let spec = fixture_spec();
    let symbol = compile(&spec).expect("compiles");
    let text = symbol_to_library_text(&symbol);
    let reparsed = SymbolLibFile::parse(&text).expect("writer output must reparse");
    let back = reparsed.symbols().first().expect("one symbol");

    assert_eq!(back.name, spec.mpn);
    assert_eq!(symbol.pins.len(), spec.pins.len(), "pin count changed");
    assert_eq!(back.pins.len(), spec.pins.len(), "pin lost in round trip");

    // Every datasheet pin number survives, exactly once.
    let mut spec_numbers: Vec<&str> = spec.pins.iter().map(|p| p.number.as_str()).collect();
    let mut back_numbers: Vec<&str> = back.pins.iter().map(|p| p.number.as_str()).collect();
    spec_numbers.sort_by(|a, b| determinism::natural_cmp(a, b));
    back_numbers.sort_by(|a, b| determinism::natural_cmp(a, b));
    assert_eq!(spec_numbers, back_numbers);

    // Names, electrical types and stub styles survive too.
    for pin in &symbol.pins {
        let after = back
            .pins
            .iter()
            .find(|p| p.number == pin.number)
            .unwrap_or_else(|| panic!("pin {} vanished", pin.number));
        assert_eq!(after.name, pin.name, "pin {} name", pin.number);
        assert_eq!(
            after.electrical, pin.electrical,
            "pin {} electrical",
            pin.number
        );
        assert_eq!(after.style, pin.style, "pin {} style", pin.number);
        assert!(
            (after.x - pin.x).abs() < 0.005 && (after.y - pin.y).abs() < 0.005,
            "pin {} moved: ({}, {}) -> ({}, {})",
            pin.number,
            pin.x,
            pin.y,
            after.x,
            after.y
        );
    }
}

/// Every connection point must sit on the 2.54 mm electrical grid, or the
/// editor's snapping cannot wire it.
#[test]
fn every_pin_lands_on_the_electrical_grid() {
    let symbol = compile(&fixture_spec()).expect("compiles");
    let grid = determinism::hmm_to_mm(determinism::GRID_HMM);

    for pin in &symbol.pins {
        for (axis, value) in [("x", pin.x), ("y", pin.y)] {
            let steps = (value / grid).round();
            assert!(
                (value - steps * grid).abs() < 0.001,
                "pin {} {axis} = {value} is off the {grid} mm grid",
                pin.number
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Layout policy (pipeline doc §6.1)
// ---------------------------------------------------------------------------

#[test]
fn supply_pins_split_top_and_bottom_by_name() {
    let spec = fixture_spec();
    let layout = layout::place(&spec).expect("places");
    let side_of = |name: &str| {
        layout
            .pins
            .iter()
            .find(|p| p.spec.name == name)
            .map(|p| p.side)
            .unwrap_or_else(|| panic!("no pin named {name}"))
    };

    // Both are `power_in`; only the name says which is a rail and which a return.
    assert_eq!(side_of("VDD"), layout::Side::Top);
    assert_eq!(side_of("VDDA"), layout::Side::Top);
    assert_eq!(side_of("GND"), layout::Side::Bottom);
    assert_eq!(side_of("VSSA"), layout::Side::Bottom);

    assert_eq!(side_of("NC"), layout::Side::Bottom);
    assert_eq!(side_of("EN"), layout::Side::Left);
    assert_eq!(side_of("CLK"), layout::Side::Left);
    assert_eq!(side_of("RESET"), layout::Side::Left);
    assert_eq!(side_of("VOUT"), layout::Side::Right);
    assert_eq!(side_of("PGOOD"), layout::Side::Right);
}

/// Bidirectional banks are assigned whole, and the two vertical edges end up
/// balanced.
#[test]
fn bidirectional_banks_balance_across_the_vertical_edges() {
    let spec = fixture_spec();
    let layout = layout::place(&spec).expect("places");

    let side_of_group = |group: &str| {
        let sides: std::collections::BTreeSet<layout::Side> = layout
            .pins
            .iter()
            .filter(|p| p.spec.group_key() == group)
            .map(|p| p.side)
            .collect();
        assert_eq!(sides.len(), 1, "group {group} was split across edges");
        *sides.iter().next().unwrap()
    };

    // A bank must not be split — half a bus on each edge is unreadable.
    let gpio_a = side_of_group("gpio_a");
    let gpio_b = side_of_group("gpio_b");
    assert_ne!(gpio_a, gpio_b, "both banks landed on the same edge");

    let count = |side: layout::Side| layout.pins.iter().filter(|p| p.side == side).count();
    assert_eq!(count(layout::Side::Left), count(layout::Side::Right));
}

#[test]
fn pins_are_ordered_by_group_then_number_within_a_side() {
    let spec = fixture_spec();
    let layout = layout::place(&spec).expect("places");

    for side in [
        layout::Side::Top,
        layout::Side::Bottom,
        layout::Side::Left,
        layout::Side::Right,
    ] {
        let keys: Vec<(&str, &str)> = layout
            .pins
            .iter()
            .filter(|p| p.side == side)
            .map(|p| (p.spec.group_key(), p.spec.number.as_str()))
            .collect();
        let mut sorted = keys.clone();
        sorted.sort_by(|a, b| {
            determinism::natural_cmp(a.0, b.0).then_with(|| determinism::natural_cmp(a.1, b.1))
        });
        assert_eq!(keys, sorted, "{side:?} edge is not in canonical order");
    }
}

/// Pins march along an edge at exactly one grid pitch, with no gaps.
#[test]
fn pins_are_one_pitch_apart_along_each_edge() {
    let spec = fixture_spec();
    let layout = layout::place(&spec).expect("places");
    let pitch = determinism::GRID_HMM;

    for (side, vertical) in [
        (layout::Side::Left, true),
        (layout::Side::Right, true),
        (layout::Side::Top, false),
        (layout::Side::Bottom, false),
    ] {
        let coords: Vec<i32> = layout
            .pins
            .iter()
            .filter(|p| p.side == side)
            .map(|p| if vertical { p.conn.1 } else { p.conn.0 })
            .collect();
        for pair in coords.windows(2) {
            let delta = if vertical {
                pair[0] - pair[1]
            } else {
                pair[1] - pair[0]
            };
            assert_eq!(delta, pitch, "{side:?} edge spacing");
        }
    }
}

#[test]
fn group_separators_are_drawn_and_deduplicated() {
    let spec = fixture_spec();
    let layout = layout::place(&spec).expect("places");

    assert!(
        !layout.separators.is_empty(),
        "a 7-pin edge with multiple groups should get separators"
    );

    let mut sorted = layout.separators.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        layout.separators.len(),
        "separators contain duplicates"
    );

    // Ordered top to bottom.
    let mut descending = layout.separators.clone();
    descending.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(layout.separators, descending);

    // Each separator sits strictly inside the body.
    for y in &layout.separators {
        assert!(y.abs() < layout.half_h_hmm, "separator {y} outside body");
    }

    // One body rectangle plus one polyline per separator.
    let symbol = compile(&spec).expect("compiles");
    assert_eq!(symbol.graphics[0].kind, "rectangle");
    assert_eq!(
        symbol.graphics.len(),
        1 + layout.separators.len(),
        "unexpected graphics count"
    );
}

/// A short, single-group edge gets no separators — pipeline doc §6.1 allows them
/// "only when they improve readability".
#[test]
fn short_edges_get_no_separators() {
    let mut spec = fixture_spec();
    spec.pins
        .retain(|p| matches!(p.name.as_str(), "VDD" | "GND" | "EN" | "VOUT"));
    let layout = layout::place(&spec).expect("places");
    assert!(layout.separators.is_empty());
}

#[test]
fn body_grows_to_fit_long_pin_labels() {
    let narrow = layout::place(&fixture_spec()).expect("places").half_w_hmm;

    let mut wide_spec = fixture_spec();
    for pin in &mut wide_spec.pins {
        if pin.name == "PA0" {
            pin.name = "A_VERY_LONG_SIGNAL_NAME_INDEED".to_string();
        }
    }
    let wide = layout::place(&wide_spec).expect("places").half_w_hmm;

    assert!(
        wide > narrow,
        "body did not widen for a long label ({narrow} -> {wide})"
    );
    assert_eq!(wide % determinism::GRID_HMM, 0, "body half-width off grid");
}

// ---------------------------------------------------------------------------
// Properties
// ---------------------------------------------------------------------------

#[test]
fn property_names_match_the_canonical_order() {
    let symbol = compile(&fixture_spec()).expect("compiles");
    let names: Vec<&str> = symbol.properties.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, determinism::CANONICAL_PROPERTY_ORDER);
}

/// The keys `tokito-dsvire`'s success-criteria verifier looks for, spelled
/// exactly as `scripts/verify.py` spells them.
///
/// **Why this is duplicated here:** the verifier lives in another repo and reads
/// the compiled `.tokito_sym` as *text*, so nothing in the type system connects
/// the two. Renaming a property here would pass every other test in this file
/// and only surface as a Wave D demo failure. Note `package` is lowercase while
/// its neighbours are capitalised — that asymmetry comes from pipeline doc §6.1
/// and is exactly the kind of detail that gets "tidied up" by accident.
const DSVIRE_VERIFIER_KEYS: &[&str] = &[
    // verify.py REQUIRED_SYMBOL_PROPERTIES
    "Reference",
    "Value",
    "Datasheet",
    "Description",
    "Footprint",
    "MPN",
    "Manufacturer",
    // asserted separately by verify.py's symbol.package_literal check
    "package",
];

#[test]
fn emits_every_property_key_the_dsvire_verifier_requires() {
    let symbol = compile(&fixture_spec()).expect("compiles");
    let emitted: Vec<&str> = symbol.properties.iter().map(|p| p.name.as_str()).collect();

    for key in DSVIRE_VERIFIER_KEYS {
        assert!(
            emitted.contains(key),
            "property {key:?} is required by tokito-dsvire scripts/verify.py but was not emitted; \
             emitted keys were {emitted:?}"
        );
    }

    // The verifier matches on the serialized text, so the key must survive the
    // writer with its exact casing.
    let text = symbol_to_library_text(&symbol);
    for key in DSVIRE_VERIFIER_KEYS {
        assert!(
            text.contains(&format!("(property \"{key}\" ")),
            "property {key:?} is missing from the serialized symbol"
        );
    }
}

#[test]
fn properties_carry_identity_and_pipeline_versions() {
    let spec = fixture_spec();
    let symbol = compile(&spec).expect("compiles");
    let value = |name: &str| {
        symbol
            .properties
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.default_text.as_str())
            .unwrap_or_else(|| panic!("no property {name}"))
    };

    assert_eq!(value("Reference"), "U");
    assert_eq!(value("Value"), spec.mpn);
    assert_eq!(value("MPN"), spec.mpn);
    assert_eq!(value("Manufacturer"), spec.manufacturer);
    assert_eq!(value("package"), spec.package);
    assert_eq!(value("Tokito_Compiler"), COMPILER_VERSION);
    assert_eq!(value("Tokito_Layout_Policy"), LAYOUT_POLICY_VERSION);
    assert_eq!(
        value("Tokito_Evidence_Datasheet"),
        spec.provenance.evidence_datasheet_id
    );
    assert_eq!(
        value("Tokito_Evidence_SHA256"),
        spec.provenance.evidence_content_sha256
    );

    // Reference and Value are the only visible fields.
    let visible: Vec<&str> = symbol
        .properties
        .iter()
        .filter(|p| !p.hide)
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(visible, ["Reference", "Value"]);
}

/// Reference sits above the top stubs and Value below the bottom stubs, so
/// neither overlaps a pin.
#[test]
fn visible_properties_clear_the_pin_stubs() {
    let spec = fixture_spec();
    let layout = layout::place(&spec).expect("places");
    let symbol = compile(&spec).expect("compiles");

    let top_stub = determinism::hmm_to_mm(layout.half_h_hmm + determinism::PIN_LENGTH_HMM);
    let reference = symbol
        .properties
        .iter()
        .find(|p| p.name == "Reference")
        .unwrap();
    let value = symbol
        .properties
        .iter()
        .find(|p| p.name == "Value")
        .unwrap();

    assert!(reference.y_mm > top_stub, "Reference overlaps a top pin");
    assert!(value.y_mm < -top_stub, "Value overlaps a bottom pin");
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

#[test]
fn multi_unit_specs_are_refused_rather_than_flattened() {
    let mut spec = fixture_spec();
    spec.pins[0].unit = 2;
    match compile(&spec) {
        Err(CompileError::MultiUnitUnsupported { units }) => assert_eq!(units, 2),
        other => panic!("expected multi-unit refusal, got {other:?}"),
    }
}

/// An unvalidated spec must never reach layout: a sub-threshold pin would
/// otherwise be rendered as fact.
#[test]
fn low_confidence_specs_are_refused_before_layout() {
    let mut spec = fixture_spec();
    spec.pins[3].confidence = 0.1;
    match compile(&spec) {
        Err(CompileError::Spec(PipelineError::ExtractionAbstained { reasons })) => {
            assert_eq!(reasons.len(), 1);
        }
        other => panic!("expected abstention, got {other:?}"),
    }
}

/// A spec failure keeps its own variant when widened to `PipelineError` —
/// reporting `CompilerFailed` for an upstream problem would send debugging the
/// wrong way.
#[test]
fn spec_failures_are_not_relabelled_as_compiler_failures() {
    let mut spec = fixture_spec();
    spec.pins[1].number = spec.pins[0].number.clone();
    let widened: PipelineError = compile(&spec).unwrap_err().into();
    assert!(matches!(widened, PipelineError::SpecInvalid { .. }));

    let multi_unit: PipelineError = CompileError::MultiUnitUnsupported { units: 4 }.into();
    assert!(matches!(multi_unit, PipelineError::CompilerFailed { .. }));
}

// ---------------------------------------------------------------------------
// Style / enum mapping
// ---------------------------------------------------------------------------

/// Electrical types and stub styles map through unchanged — the compiler shares
/// `conversion.rs`'s mapping rather than restating it.
#[test]
fn electrical_types_and_styles_map_through() {
    let symbol = compile(&fixture_spec()).expect("compiles");
    let pin = |number: &str| {
        symbol
            .pins
            .iter()
            .find(|p| p.number == number)
            .unwrap_or_else(|| panic!("no pin {number}"))
    };

    assert_eq!(pin("1").electrical, PinElectrical::PowerIn);
    assert_eq!(pin("5").electrical, PinElectrical::NoConnect);
    assert_eq!(pin("10").electrical, PinElectrical::OpenCollector);
    assert_eq!(pin("11").electrical, PinElectrical::Bidirectional);
    assert_eq!(pin("19").electrical, PinElectrical::Passive);

    assert_eq!(pin("7").style, PinGraphicStyle::Clock);
    assert_eq!(pin("8").style, PinGraphicStyle::InputLow);
    assert_eq!(pin("1").style, PinGraphicStyle::Line);
}

/// The fixture is a fixture — it must not be mistaken for a real part.
#[test]
fn fixture_is_clearly_synthetic() {
    let spec = fixture_spec();
    assert_eq!(spec.manufacturer, "Tokito Test Fixtures");
    assert!(spec.mpn.starts_with("LAYOUT-POLICY"));
    assert!(spec.properties.datasheet.contains("example.invalid"));
}
