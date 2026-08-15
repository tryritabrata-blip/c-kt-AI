//! What one model pass reports about one class of evidence.
//!
//! A *reading* is deliberately not a [`SymbolSpec`](tokito_catalog::SymbolSpec):
//! it is one independent observation, still un-reconciled and carrying no
//! provenance. Provenance is stamped by the extractor (never by the model) and
//! identity is copied verbatim from the bundle, so a model that misreads the part
//! number cannot rename the part.

use serde::Deserialize;
use tokito_catalog::model::{PinElectrical, PinStyle};

/// Which evidence class a pass read, and therefore which fields it is
/// authoritative for during reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The package pinout drawing: the only place pin decoration is visible.
    Pinout,
    /// The pin-function table: the only place bank grouping and prose
    /// descriptions are written down.
    Table,
}

impl Pass {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pinout => "pinout",
            Self::Table => "table",
        }
    }
}

/// One model pass's reading of the evidence it was shown.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    /// True when the pass could not read the evidence confidently.
    ///
    /// **Why an explicit field rather than an empty pin list:** abstention is a
    /// first-class product outcome (CONTRACTS.md §6), and it must be
    /// distinguishable from "read the image and it genuinely has no pins".
    pub abstained: bool,
    pub abstain_reasons: Vec<String>,
    pub reference_prefix: String,
    pub description: String,
    pub keywords: String,
    pub pins: Vec<ReadingPin>,
}

/// One pin as a single pass understood it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingPin {
    pub number: String,
    pub name: String,
    pub electrical: PinElectrical,
    pub style: PinStyle,
    pub group: Option<String>,
    pub unit: u8,
    pub hidden: bool,
    pub confidence: f64,
    pub evidence_region_ids: Vec<String>,
}

/// The JSON Schema handed to the Messages API as `output_config.format`.
///
/// **Why the schema is hand-built rather than derived:** structured outputs
/// rejects several JSON Schema keywords (`minLength`, `minimum`, `maxItems`), and
/// requires `additionalProperties: false` plus a complete `required` list on
/// every object. A derive macro would emit the richer schema and 400. Numeric and
/// length bounds are therefore enforced after parsing, by
/// [`SymbolSpec::validate`](tokito_catalog::SymbolSpec::validate).
pub fn reading_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": [
            "abstained", "abstain_reasons", "reference_prefix",
            "description", "keywords", "pins"
        ],
        "properties": {
            "abstained": {
                "type": "boolean",
                "description": "True if you cannot read this evidence confidently. Abstaining is correct; guessing is not."
            },
            "abstain_reasons": {
                "type": "array",
                "items": { "type": "string" },
                "description": "One short reason per problem when abstained is true; otherwise an empty array."
            },
            "reference_prefix": {
                "type": "string",
                "description": "Reference designator prefix for this device family, uppercase ASCII letters only (U for ICs, Q transistor, D diode, R resistor, C capacitor, L inductor, Y crystal, J connector, K relay, SW switch)."
            },
            "description": {
                "type": "string",
                "description": "One-line component description read from the evidence. Empty string if the evidence does not state it."
            },
            "keywords": {
                "type": "string",
                "description": "Space-separated lowercase search keywords justified by the evidence. Empty string if unsure."
            },
            "pins": {
                "type": "array",
                "description": "Every pin visible in the evidence, exactly once.",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": [
                        "number", "name", "electrical", "style",
                        "group", "unit", "hidden", "confidence", "evidence_region_ids"
                    ],
                    "properties": {
                        "number": {
                            "type": "string",
                            "description": "Datasheet pin number verbatim, no whitespace (e.g. \"1\", \"A12\", \"9\" for an exposed pad)."
                        },
                        "name": {
                            "type": "string",
                            "description": "Pin function name verbatim (e.g. \"VIN\", \"BOOT\", \"GND\", \"PH\")."
                        },
                        "electrical": {
                            "enum": [
                                "input", "output", "bidirectional", "tri_state", "passive",
                                "free", "unspecified", "power_in", "power_out",
                                "open_collector", "open_emitter", "no_connect"
                            ],
                            "description": "Electrical type. Supply and ground pins are power_in; regulator/driver outputs that source current are power_out; unconnected pins are no_connect; use unspecified only when the evidence truly does not say."
                        },
                        "style": {
                            "enum": [
                                "line", "inverted", "clock", "inverted_clock",
                                "input_low", "clock_low", "output_low",
                                "edge_clock_high", "non_logic"
                            ],
                            "description": "Stub decoration. Use line unless the evidence marks the pin active-low (overbar or trailing #/n) or as a clock."
                        },
                        "group": {
                            "type": ["string", "null"],
                            "description": "Functional bank this pin belongs to when the evidence names one (e.g. \"port_a\", \"power\"); null otherwise."
                        },
                        "unit": {
                            "type": "integer",
                            "description": "Functional unit, 1 unless the device is explicitly multi-unit."
                        },
                        "hidden": {
                            "type": "boolean",
                            "description": "True only for pins the schematic should hide by default."
                        },
                        "confidence": {
                            "type": "number",
                            "description": "Your confidence in this pin, 0.0 to 1.0. Below 0.6 the whole symbol is rejected, so report honestly rather than padding."
                        },
                        "evidence_region_ids": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "The region ids you read this pin from. Use only ids listed in the prompt."
                        }
                    }
                }
            }
        }
    })
}

/// The shared framing for both passes.
pub const SYSTEM_PROMPT: &str = "\
You are a hardware librarian reading bounded crops from a semiconductor \
datasheet in order to build a schematic symbol. You report only what the images \
in front of you show.

Rules that matter more than completeness:
- Never supply a pin from prior knowledge of the part. If the crop does not show \
  a pin, it is not in your answer.
- Never invent, renumber, or reorder pin numbers to make a count look right.
- An exposed thermal pad is a real pin when the evidence numbers it; give it the \
  number shown.
- Report confidence per pin honestly. A guessed pin at 0.9 is worse than an \
  abstention: a wrong pin silently miswires every board that places this symbol.
- If the image is unreadable, cropped through the pin data, or inconsistent with \
  itself, set abstained to true and explain why. Abstaining is a correct outcome.
- Read names and numbers character-for-character, including case and \
  punctuation. Do not normalize or expand them.";

/// The pass-specific instruction appended after the images.
pub fn pass_instruction(pass: Pass, part: &PartFraming<'_>, region_ids: &[String]) -> String {
    let ids = region_ids.join(", ");
    let common = format!(
        "The part identity is already known and is NOT your job to determine: \
         manufacturer {manufacturer:?}, MPN {mpn:?}, package {package:?}. \
         Cite pins using only these region ids: {ids}.",
        manufacturer = part.manufacturer,
        mpn = part.mpn,
        package = part.package,
    );

    match pass {
        Pass::Pinout => format!(
            "{common}\n\nYou are reading the PACKAGE PINOUT DRAWING. Work around \
             the outline in order and record every numbered pin you can see, with \
             the name printed against it. This drawing is the authority on pin \
             decoration (active-low overbars, clock wedges), so set `style` from \
             what is drawn. Leave `group` null and `description`/`keywords` empty \
             unless the drawing itself states them."
        ),
        Pass::Table => format!(
            "{common}\n\nYou are reading the PIN FUNCTION TABLE. Record one entry \
             per table row: the pin number, its name, and the electrical type its \
             description implies. This table is the authority on functional \
             grouping, so set `group` when the table names banks. Set `style` to \
             line unless the table's own text marks a pin active-low. You may fill \
             `description` and `keywords` from the table's prose."
        ),
    }
}

/// Identity handed to the model as context (it never gets to change it).
#[derive(Debug, Clone, Copy)]
pub struct PartFraming<'a> {
    pub manufacturer: &'a str,
    pub mpn: &'a str,
    pub package: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Structured outputs rejects `minLength`/`minimum`-style keywords, and
    /// requires every object to be closed with a complete `required` list.
    #[test]
    fn schema_obeys_structured_output_constraints() {
        let schema = reading_schema();
        let text = serde_json::to_string(&schema).unwrap();
        for banned in [
            "minLength",
            "maxLength",
            "minimum",
            "maximum",
            "minItems",
            "maxItems",
            "multipleOf",
            "pattern",
        ] {
            assert!(!text.contains(banned), "schema must not use {banned}");
        }

        fn assert_closed(node: &serde_json::Value) {
            if node.get("type").and_then(|t| t.as_str()) == Some("object") {
                assert_eq!(
                    node.get("additionalProperties"),
                    Some(&serde_json::Value::Bool(false)),
                    "object nodes must be closed"
                );
                let props = node["properties"].as_object().expect("properties");
                let required: Vec<&str> = node["required"]
                    .as_array()
                    .expect("required")
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect();
                for key in props.keys() {
                    assert!(required.contains(&key.as_str()), "{key} must be required");
                }
                for value in props.values() {
                    assert_closed(value);
                }
            }
            if let Some(items) = node.get("items") {
                assert_closed(items);
            }
        }
        assert_closed(&schema);
    }

    #[test]
    fn pass_instructions_pin_identity_and_regions() {
        let part = PartFraming {
            manufacturer: "Texas Instruments",
            mpn: "TPS5430DDAR",
            package: "SO-PowerPAD-8",
        };
        let ids = vec!["r_pinout_01".to_string()];
        let pinout = pass_instruction(Pass::Pinout, &part, &ids);
        assert!(pinout.contains("TPS5430DDAR"));
        assert!(pinout.contains("r_pinout_01"));
        assert!(pinout.contains("PACKAGE PINOUT DRAWING"));

        let table = pass_instruction(Pass::Table, &part, &ids);
        assert!(table.contains("PIN FUNCTION TABLE"));
    }

    #[test]
    fn reading_rejects_unknown_fields() {
        let json = r#"{
            "abstained": false, "abstain_reasons": [], "reference_prefix": "U",
            "description": "", "keywords": "", "pins": [], "extra": 1
        }"#;
        assert!(serde_json::from_str::<Reading>(json).is_err());
    }
}
