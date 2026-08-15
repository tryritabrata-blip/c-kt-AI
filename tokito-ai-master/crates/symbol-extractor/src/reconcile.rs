//! Reconciling two independent readings into one spec body.
//!
//! Pipeline doc §5.1 forbids silently picking a winner when two readings of the
//! same datasheet disagree, so this module is deliberately unforgiving: any
//! semantic disagreement becomes a [`Conflict`] and the extraction fails as
//! [`PipelineError::Reconciliation`] instead of publishing a symbol nobody
//! checked.
//!
//! ## Which reading owns which field
//!
//! Requiring both passes to agree on *everything* would reject symbols over
//! differences that are not disagreements at all — a pin-function table simply
//! does not draw active-low bars, and a package outline does not name register
//! banks. So each field has one declared authority, and only the fields both
//! passes genuinely observe are cross-checked:
//!
//! | Field | Authority | Cross-checked? |
//! |---|---|---|
//! | pin numbers, count | both | yes — any difference is a conflict |
//! | `name`, `electrical`, `unit`, `hidden` | both | yes |
//! | `confidence` | both | merged as the **minimum** of the two |
//! | `style` (decoration) | pinout drawing | no — the table cannot show it |
//! | `group` (functional bank) | pin-function table | no — the outline does not name banks |
//! | `description`, `keywords` | table, falling back to pinout | no |
//! | `reference_prefix` | both | yes |
//!
//! Pin citations are narrowed to the regions each pass was actually shown, then
//! unioned. That is not conflict resolution — it prevents a pin from carrying a
//! citation to evidence the model never saw.

use std::collections::{BTreeMap, BTreeSet};

use tokito_catalog::pipeline::error::Conflict;
use tokito_catalog::pipeline::spec::{SpecPin, SpecProperties};
use tokito_catalog::PipelineError;

use crate::reading::{Pass, Reading, ReadingPin};

/// The reconciled body of a `SymbolSpec`: everything except identity and
/// provenance, which the extractor owns.
#[derive(Debug, Clone)]
pub struct Reconciled {
    pub reference_prefix: String,
    pub pins: Vec<SpecPin>,
    pub properties: SpecProperties,
}

/// One reading plus the regions it was shown.
#[derive(Debug, Clone)]
pub struct PassReading<'a> {
    pub pass: Pass,
    pub reading: &'a Reading,
    pub region_ids: &'a [String],
}

/// Cross-check the pinout and table readings, or fail with explicit conflicts.
pub fn reconcile(
    pinout: &PassReading<'_>,
    table: &PassReading<'_>,
) -> Result<Reconciled, PipelineError> {
    debug_assert_eq!(pinout.pass, Pass::Pinout);
    debug_assert_eq!(table.pass, Pass::Table);

    // Abstention outranks reconciliation: there is nothing to compare against.
    let mut abstentions = Vec::new();
    for side in [pinout, table] {
        if side.reading.abstained {
            let reasons = if side.reading.abstain_reasons.is_empty() {
                vec!["no reason supplied".to_string()]
            } else {
                side.reading.abstain_reasons.clone()
            };
            for reason in reasons {
                abstentions.push(format!("{} pass abstained: {reason}", side.pass.label()));
            }
        }
    }
    if !abstentions.is_empty() {
        return Err(PipelineError::ExtractionAbstained {
            reasons: abstentions,
        });
    }

    let mut conflicts = Vec::new();
    let pinout_pins = index_by_number(pinout, &mut conflicts);
    let table_pins = index_by_number(table, &mut conflicts);

    if pinout_pins.len() != table_pins.len() {
        conflicts.push(Conflict {
            field: "pin_count".into(),
            pinout_value: Some(pinout_pins.len().to_string()),
            table_value: Some(table_pins.len().to_string()),
            detail: "the pinout drawing and the pin table describe a different number of pins"
                .into(),
        });
    }

    for number in pinout_pins.keys() {
        if !table_pins.contains_key(number) {
            conflicts.push(Conflict {
                field: format!("pin[{number}]"),
                pinout_value: Some(number.clone()),
                table_value: None,
                detail: "pin appears in the pinout drawing but not in the pin table".into(),
            });
        }
    }
    for number in table_pins.keys() {
        if !pinout_pins.contains_key(number) {
            conflicts.push(Conflict {
                field: format!("pin[{number}]"),
                pinout_value: None,
                table_value: Some(number.clone()),
                detail: "pin appears in the pin table but not in the pinout drawing".into(),
            });
        }
    }

    let prefix_a = normalize_prefix(&pinout.reading.reference_prefix);
    let prefix_b = normalize_prefix(&table.reading.reference_prefix);
    if prefix_a != prefix_b {
        conflicts.push(Conflict {
            field: "reference_prefix".into(),
            pinout_value: Some(prefix_a.clone()),
            table_value: Some(prefix_b.clone()),
            detail: "the two readings disagree about the reference designator prefix".into(),
        });
    }

    let mut pins = Vec::with_capacity(pinout_pins.len());
    for (number, drawn) in &pinout_pins {
        let Some(tabled) = table_pins.get(number) else {
            continue; // already reported as a missing-pin conflict
        };

        if drawn.name.trim() != tabled.name.trim() {
            conflicts.push(Conflict {
                field: format!("pin[{number}].name"),
                pinout_value: Some(drawn.name.clone()),
                table_value: Some(tabled.name.clone()),
                detail: "pin name differs between the drawing and the table".into(),
            });
        }
        if drawn.electrical != tabled.electrical {
            conflicts.push(Conflict {
                field: format!("pin[{number}].electrical"),
                pinout_value: Some(format!("{:?}", drawn.electrical)),
                table_value: Some(format!("{:?}", tabled.electrical)),
                detail: "electrical type differs between the drawing and the table".into(),
            });
        }
        if drawn.unit != tabled.unit {
            conflicts.push(Conflict {
                field: format!("pin[{number}].unit"),
                pinout_value: Some(drawn.unit.to_string()),
                table_value: Some(tabled.unit.to_string()),
                detail: "functional unit differs between the drawing and the table".into(),
            });
        }
        if drawn.hidden != tabled.hidden {
            conflicts.push(Conflict {
                field: format!("pin[{number}].hidden"),
                pinout_value: Some(drawn.hidden.to_string()),
                table_value: Some(tabled.hidden.to_string()),
                detail: "hidden flag differs between the drawing and the table".into(),
            });
        }

        let mut citations: BTreeSet<String> = BTreeSet::new();
        citations.extend(cited_within(drawn, pinout.region_ids));
        citations.extend(cited_within(tabled, table.region_ids));

        pins.push(SpecPin {
            number: number.clone(),
            name: drawn.name.trim().to_string(),
            electrical: drawn.electrical,
            // Decoration is only visible in the drawing.
            style: drawn.style,
            // Banks are only named in the table.
            group: tabled
                .group
                .as_ref()
                .map(|g| g.trim().to_string())
                .filter(|g| !g.is_empty()),
            unit: drawn.unit,
            hidden: drawn.hidden,
            // The lower of the two: a pin is only as trustworthy as its weakest
            // independent reading.
            confidence: drawn.confidence.min(tabled.confidence),
            evidence_region_ids: citations.into_iter().collect(),
        });
    }

    if !conflicts.is_empty() {
        return Err(PipelineError::Reconciliation { conflicts });
    }

    pins.sort_by_key(|pin| pin_order(&pin.number));

    Ok(Reconciled {
        reference_prefix: prefix_a,
        pins,
        properties: SpecProperties {
            // Filled by the caller from operator input — never by the model,
            // which cannot see a URL in a cropped figure.
            datasheet: String::new(),
            description: prefer(&table.reading.description, &pinout.reading.description),
            footprint: String::new(),
            keywords: prefer(&table.reading.keywords, &pinout.reading.keywords),
        },
    })
}

/// Index a reading's pins by trimmed number, reporting duplicates as conflicts.
fn index_by_number<'a>(
    side: &PassReading<'a>,
    conflicts: &mut Vec<Conflict>,
) -> BTreeMap<String, &'a ReadingPin> {
    let mut out: BTreeMap<String, &'a ReadingPin> = BTreeMap::new();
    for pin in &side.reading.pins {
        let number = pin.number.trim().to_string();
        if out.insert(number.clone(), pin).is_some() {
            let value = Some(number.clone());
            let (pinout_value, table_value) = match side.pass {
                Pass::Pinout => (value, None),
                Pass::Table => (None, value),
            };
            conflicts.push(Conflict {
                field: format!("pin[{number}]"),
                pinout_value,
                table_value,
                detail: format!(
                    "the {} reading lists pin {number} more than once",
                    side.pass.label()
                ),
            });
        }
    }
    out
}

/// Keep only citations to regions this pass was actually shown; if the model
/// cited nothing usable, fall back to the regions it did see.
fn cited_within(pin: &ReadingPin, shown: &[String]) -> Vec<String> {
    let kept: Vec<String> = pin
        .evidence_region_ids
        .iter()
        .map(|id| id.trim().to_string())
        .filter(|id| shown.iter().any(|s| s == id))
        .collect();
    if kept.is_empty() {
        shown.to_vec()
    } else {
        kept
    }
}

fn normalize_prefix(raw: &str) -> String {
    raw.trim().to_uppercase()
}

fn prefer(primary: &str, fallback: &str) -> String {
    let primary = primary.trim();
    if primary.is_empty() {
        fallback.trim().to_string()
    } else {
        primary.to_string()
    }
}

/// Sort key that puts `2` before `10` while still ordering `A1`-style numbers.
fn pin_order(number: &str) -> (u64, String) {
    let digits: String = number.chars().take_while(char::is_ascii_digit).collect();
    match digits.parse::<u64>() {
        Ok(n) if digits.len() == number.len() => (n, String::new()),
        _ => (u64::MAX, number.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokito_catalog::model::{PinElectrical, PinStyle};

    fn pin(number: &str, name: &str, electrical: PinElectrical) -> ReadingPin {
        ReadingPin {
            number: number.into(),
            name: name.into(),
            electrical,
            style: PinStyle::Line,
            group: None,
            unit: 1,
            hidden: false,
            confidence: 0.95,
            evidence_region_ids: vec![],
        }
    }

    fn reading(pins: Vec<ReadingPin>) -> Reading {
        Reading {
            abstained: false,
            abstain_reasons: vec![],
            reference_prefix: "U".into(),
            description: String::new(),
            keywords: String::new(),
            pins,
        }
    }

    fn run(pinout: &Reading, table: &Reading) -> Result<Reconciled, PipelineError> {
        let pinout_ids = vec!["r_pinout_01".to_string()];
        let table_ids = vec!["r_pin_table_01".to_string()];
        reconcile(
            &PassReading {
                pass: Pass::Pinout,
                reading: pinout,
                region_ids: &pinout_ids,
            },
            &PassReading {
                pass: Pass::Table,
                reading: table,
                region_ids: &table_ids,
            },
        )
    }

    #[test]
    fn agreeing_readings_merge() {
        let mut drawn = reading(vec![
            pin("1", "BOOT", PinElectrical::Passive),
            pin("7", "VIN", PinElectrical::PowerIn),
        ]);
        drawn.pins[0].style = PinStyle::Clock;
        drawn.pins[0].confidence = 0.90;

        let mut tabled = reading(vec![
            pin("7", "VIN", PinElectrical::PowerIn),
            pin("1", "BOOT", PinElectrical::Passive),
        ]);
        tabled.pins[1].group = Some("power".into());
        tabled.pins[1].confidence = 0.80;
        tabled.description = "3-A step-down converter".into();

        let merged = run(&drawn, &tabled).expect("readings agree");

        // Numeric order, not input order.
        assert_eq!(
            merged
                .pins
                .iter()
                .map(|p| p.number.as_str())
                .collect::<Vec<_>>(),
            vec!["1", "7"]
        );
        // Decoration from the drawing, grouping from the table.
        assert_eq!(merged.pins[0].style, PinStyle::Clock);
        assert_eq!(merged.pins[0].group.as_deref(), Some("power"));
        // Confidence is the weaker of the two readings.
        assert!((merged.pins[0].confidence - 0.80).abs() < f64::EPSILON);
        // Citations union both passes.
        assert_eq!(
            merged.pins[0].evidence_region_ids,
            vec!["r_pin_table_01".to_string(), "r_pinout_01".to_string()]
        );
        assert_eq!(merged.properties.description, "3-A step-down converter");
        // The model never supplies the datasheet URL.
        assert!(merged.properties.datasheet.is_empty());
    }

    #[test]
    fn pin_count_disagreement_is_a_conflict() {
        let drawn = reading(vec![
            pin("1", "BOOT", PinElectrical::Passive),
            pin("2", "GND", PinElectrical::PowerIn),
        ]);
        let tabled = reading(vec![pin("1", "BOOT", PinElectrical::Passive)]);

        match run(&drawn, &tabled) {
            Err(PipelineError::Reconciliation { conflicts }) => {
                assert!(conflicts.iter().any(|c| c.field == "pin_count"));
                assert!(conflicts.iter().any(|c| c.field == "pin[2]"));
            }
            other => panic!("expected reconciliation failure, got {other:?}"),
        }
    }

    #[test]
    fn name_and_electrical_disagreements_are_conflicts() {
        let drawn = reading(vec![pin("1", "BOOT", PinElectrical::Passive)]);
        let tabled = reading(vec![pin("1", "BOOTSTRAP", PinElectrical::Input)]);

        match run(&drawn, &tabled) {
            Err(PipelineError::Reconciliation { conflicts }) => {
                let fields: Vec<&str> = conflicts.iter().map(|c| c.field.as_str()).collect();
                assert!(fields.contains(&"pin[1].name"));
                assert!(fields.contains(&"pin[1].electrical"));
            }
            other => panic!("expected reconciliation failure, got {other:?}"),
        }
    }

    #[test]
    fn abstention_short_circuits_before_conflicts() {
        let mut drawn = reading(vec![]);
        drawn.abstained = true;
        drawn.abstain_reasons = vec!["crop cuts through the pin numbers".into()];
        let tabled = reading(vec![pin("1", "BOOT", PinElectrical::Passive)]);

        match run(&drawn, &tabled) {
            Err(PipelineError::ExtractionAbstained { reasons }) => {
                assert_eq!(reasons.len(), 1);
                assert!(reasons[0].starts_with("pinout pass abstained:"));
            }
            other => panic!("expected abstention, got {other:?}"),
        }
    }

    #[test]
    fn duplicate_numbers_within_one_reading_are_reported() {
        let drawn = reading(vec![
            pin("1", "BOOT", PinElectrical::Passive),
            pin("1", "BOOT", PinElectrical::Passive),
        ]);
        let tabled = reading(vec![pin("1", "BOOT", PinElectrical::Passive)]);
        match run(&drawn, &tabled) {
            Err(PipelineError::Reconciliation { conflicts }) => {
                assert!(conflicts
                    .iter()
                    .any(|c| c.detail.contains("more than once")));
            }
            other => panic!("expected reconciliation failure, got {other:?}"),
        }
    }

    #[test]
    fn citations_outside_the_shown_regions_are_dropped() {
        let mut drawn = reading(vec![pin("1", "BOOT", PinElectrical::Passive)]);
        drawn.pins[0].evidence_region_ids = vec!["r_not_shown".into()];
        let tabled = reading(vec![pin("1", "BOOT", PinElectrical::Passive)]);

        let merged = run(&drawn, &tabled).expect("citation narrowing is not a conflict");
        assert_eq!(
            merged.pins[0].evidence_region_ids,
            vec!["r_pin_table_01".to_string(), "r_pinout_01".to_string()]
        );
    }

    #[test]
    fn exposed_pad_numbers_sort_after_plain_pins() {
        let mut keys: Vec<(u64, String)> = ["10", "2", "A1", "1"]
            .iter()
            .map(|n| pin_order(n))
            .collect();
        keys.sort();
        assert_eq!(keys[0].0, 1);
        assert_eq!(keys[1].0, 2);
        assert_eq!(keys[2].0, 10);
        assert_eq!(keys[3].1, "A1");
    }
}
