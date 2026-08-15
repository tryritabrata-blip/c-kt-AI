//! `tokito.symbol-spec.v1` — CONTRACTS.md §2.
//!
//! Emitted by the `tokito-ai` extractor, consumed by [`crate::compiler`]. This
//! is the boundary the core product rule runs along (pipeline doc preamble):
//!
//! > Models interpret datasheet evidence. Deterministic code constructs symbols.
//!
//! So a `SymbolSpec` carries *semantics* — pin numbers, names, electrical types,
//! functional groups — and deliberately carries **no geometry**. The model never
//! emits coordinates; the compiler derives them.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};

use crate::model::{PinElectrical, PinStyle};

use super::error::PipelineError;
use super::evidence::EvidenceBundle;
use super::{check_field, is_sha256_hex};

pub const SCHEMA_VERSION: &str = "tokito.symbol-spec.v1";

/// Per-pin confidence floor. Below this the whole spec is abstained.
///
/// **Why whole-spec:** CONTRACTS.md §2. A symbol with one guessed pin is not
/// 95% correct, it is unusable — the wrong pin silently miswires every board it
/// lands on. There is no partial-publish path.
pub const MIN_PIN_CONFIDENCE: f64 = 0.6;

/// Upper bound on pins in one spec. Comfortably above a 1000-ball BGA.
pub const MAX_PINS: usize = 2048;

/// Upper bound on `reference_prefix` length (`U`, `SW`, `RV`).
pub const MAX_REFERENCE_PREFIX_LEN: usize = 4;

fn de_schema_version<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    super::expect_schema_version(d, SCHEMA_VERSION)
}

/// True when `id` matches the pipeline's region-id shape, `^r_[a-z0-9_]+$`.
fn is_region_id(id: &str) -> bool {
    match id.strip_prefix("r_") {
        Some(rest) => {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        }
        None => false,
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SymbolSpec {
    #[serde(deserialize_with = "de_schema_version")]
    pub schema_version: String,
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
    /// Reference designator prefix chosen by device family (`U`, `Q`, `D`, …).
    /// The compiler passes it through as the `Reference` property default.
    pub reference_prefix: String,
    pub pins: Vec<SpecPin>,
    pub properties: SpecProperties,
    pub provenance: SpecProvenance,
}

impl SymbolSpec {
    /// Enforce the semantic rules in CONTRACTS.md §2.
    ///
    /// Returns [`PipelineError::ExtractionAbstained`] when the spec is
    /// well-formed but under-confident, and [`PipelineError::SpecInvalid`] when
    /// it is structurally wrong. The distinction matters downstream: abstention
    /// is a normal outcome to record and move on from, invalidity is a bug in
    /// the producer.
    pub fn validate(&self) -> Result<(), PipelineError> {
        check_field("manufacturer", &self.manufacturer).map_err(PipelineError::spec_invalid)?;
        check_field("mpn", &self.mpn).map_err(PipelineError::spec_invalid)?;
        check_field("package", &self.package).map_err(PipelineError::spec_invalid)?;

        check_field("reference_prefix", &self.reference_prefix)
            .map_err(PipelineError::spec_invalid)?;
        if self.reference_prefix.chars().count() > MAX_REFERENCE_PREFIX_LEN {
            return Err(invalid(
                "reference_prefix",
                &format!("longer than {MAX_REFERENCE_PREFIX_LEN} characters"),
            ));
        }
        if !self
            .reference_prefix
            .bytes()
            .all(|b| b.is_ascii_uppercase())
        {
            return Err(invalid(
                "reference_prefix",
                "must be uppercase ASCII letters only",
            ));
        }

        if self.pins.is_empty() {
            return Err(invalid("pins", "must not be empty"));
        }
        if self.pins.len() > MAX_PINS {
            return Err(invalid(
                "pins",
                &format!("has {} entries, limit is {MAX_PINS}", self.pins.len()),
            ));
        }

        let mut seen_numbers = std::collections::BTreeSet::new();
        let mut low_confidence = Vec::new();

        for (index, pin) in self.pins.iter().enumerate() {
            pin.validate(index)?;

            // CONTRACTS.md §2 admits duplicate pin numbers only when they are
            // tagged as intentional jumpers. The frozen v1 schema has no field
            // to carry that tag, so duplicates are a hard error here. Adding
            // the tag is an additive `v1.1` change — see the module note in
            // `pipeline/mod.rs` and issue #1's follow-up.
            if !seen_numbers.insert(pin.number.as_str()) {
                return Err(invalid(
                    &format!("pins[{index}].number"),
                    &format!(
                        "duplicate pin number {:?}; jumper tagging is not in schema v1",
                        pin.number
                    ),
                ));
            }

            if pin.confidence < MIN_PIN_CONFIDENCE {
                low_confidence.push(format!(
                    "pin {:?} ({}) confidence {:.2} is below the {MIN_PIN_CONFIDENCE} floor",
                    pin.number, pin.name, pin.confidence
                ));
            }
        }

        if !low_confidence.is_empty() {
            return Err(PipelineError::ExtractionAbstained {
                reasons: low_confidence,
            });
        }

        self.provenance.validate()?;
        self.properties.validate()?;

        Ok(())
    }

    /// Cross-check the spec against the bundle it was extracted from.
    ///
    /// CONTRACTS.md §2 requires every pin to cite regions that actually exist in
    /// the source bundle — that citation is what makes product completion gate
    /// 10 ("audit every pin back to exact datasheet evidence") possible. Call
    /// this in addition to [`Self::validate`] whenever the parent bundle is at
    /// hand; the compiler cannot, since it only receives the spec.
    pub fn validate_against(&self, bundle: &EvidenceBundle) -> Result<(), PipelineError> {
        if self.provenance.evidence_datasheet_id != bundle.datasheet.id {
            return Err(invalid(
                "provenance.evidence_datasheet_id",
                &format!(
                    "{:?} does not match bundle datasheet {:?}",
                    self.provenance.evidence_datasheet_id, bundle.datasheet.id
                ),
            ));
        }
        if self.provenance.evidence_content_sha256 != bundle.datasheet.content_sha256 {
            return Err(invalid(
                "provenance.evidence_content_sha256",
                "does not match the bundle's datasheet digest",
            ));
        }

        for (index, pin) in self.pins.iter().enumerate() {
            for region_id in &pin.evidence_region_ids {
                if bundle.region(region_id).is_none() {
                    return Err(invalid(
                        &format!("pins[{index}].evidence_region_ids"),
                        &format!("region {region_id:?} is not present in the evidence bundle"),
                    ));
                }
            }
        }

        Ok(())
    }

    /// Highest `unit` referenced by any pin — `1` for a single-unit part.
    pub fn unit_count(&self) -> u8 {
        self.pins.iter().map(|p| p.unit).max().unwrap_or(1).max(1)
    }
}

fn invalid(field: &str, reason: &str) -> PipelineError {
    PipelineError::SpecInvalid {
        field: field.to_string(),
        reason: reason.to_string(),
    }
}

/// One pin as the model understood it — semantics only, no coordinates.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SpecPin {
    /// Datasheet pin number — the connectivity key, preserved verbatim.
    pub number: String,
    /// Function name (`"VDD"`, `"PE2"`).
    pub name: String,
    pub electrical: PinElectrical,
    /// Stub decoration; `line` for an undecorated pin.
    ///
    /// **Required, despite CONTRACTS.md §2 calling `line` the "default".** The
    /// JSON Schema mirror lists `style`, `unit` and `hidden` under `required`,
    /// and a serde `#[default]` here would accept payloads that the Python
    /// validator rejects — the two producers would then disagree about whether a
    /// spec is valid. `group` is the one genuinely optional pin field.
    pub style: PinStyle,
    /// Functional bank used by the compiler to group pins on a side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// 1-based functional unit; `1` unless the device has multiple units.
    pub unit: u8,
    pub hidden: bool,
    /// Extractor confidence in `[0, 1]`; see [`MIN_PIN_CONFIDENCE`].
    pub confidence: f64,
    /// Regions in the parent bundle that justify this pin. Non-empty.
    pub evidence_region_ids: Vec<String>,
}

impl SpecPin {
    fn validate(&self, index: usize) -> Result<(), PipelineError> {
        check_field(&format!("pins[{index}].number"), &self.number)
            .map_err(PipelineError::spec_invalid)?;

        // Non-empty per the schema mirror's `minLength: 1`. An extractor that
        // cannot read a pin's function name has not understood the pin, so a
        // blank name is an extraction failure rather than an unnamed pin.
        check_field(&format!("pins[{index}].name"), &self.name)
            .map_err(PipelineError::spec_invalid)?;

        if self.number.chars().any(char::is_whitespace) {
            return Err(invalid(
                &format!("pins[{index}].number"),
                "must not contain whitespace",
            ));
        }

        if let Some(group) = &self.group {
            check_field(&format!("pins[{index}].group"), group)
                .map_err(PipelineError::spec_invalid)?;
        }

        if self.unit == 0 {
            return Err(invalid(&format!("pins[{index}].unit"), "must be 1 or more"));
        }

        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            return Err(invalid(
                &format!("pins[{index}].confidence"),
                "must lie in [0, 1]",
            ));
        }

        if self.evidence_region_ids.is_empty() {
            return Err(invalid(
                &format!("pins[{index}].evidence_region_ids"),
                "must cite at least one evidence region",
            ));
        }

        for region_id in &self.evidence_region_ids {
            if !is_region_id(region_id) {
                return Err(invalid(
                    &format!("pins[{index}].evidence_region_ids"),
                    &format!("{region_id:?} is not of the form r_<lowercase/digits/underscore>"),
                ));
            }
        }

        Ok(())
    }

    /// Group key for deterministic layout — `""` when the pin is ungrouped.
    pub fn group_key(&self) -> &str {
        self.group.as_deref().unwrap_or("")
    }
}

/// Schematic field values the extractor read off the datasheet.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct SpecProperties {
    pub datasheet: String,
    pub description: String,
    /// Usually empty — footprint linkage is a separate subsystem.
    pub footprint: String,
    pub keywords: String,
}

impl SpecProperties {
    fn validate(&self) -> Result<(), PipelineError> {
        // All four are allowed to be empty (a part may have no public datasheet
        // URL), so only the length ceiling applies.
        for (field, value) in [
            ("properties.datasheet", &self.datasheet),
            ("properties.description", &self.description),
            ("properties.footprint", &self.footprint),
            ("properties.keywords", &self.keywords),
        ] {
            if value.chars().count() > super::MAX_FIELD_LEN {
                return Err(invalid(
                    field,
                    &format!("longer than {} characters", super::MAX_FIELD_LEN),
                ));
            }
        }
        Ok(())
    }
}

/// Where this spec came from. Persisted into the published
/// [`super::status::Provenance`] record.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SpecProvenance {
    pub evidence_datasheet_id: String,
    /// Bare sha256 hex of the source PDF.
    pub evidence_content_sha256: String,
    /// e.g. `"tokito-ai.symbol-extractor@0.1.0"`.
    pub extractor_version: String,
    /// Model snapshot used for extraction, e.g. `"claude-sonnet-4-6"`.
    pub model: String,
    pub extracted_at: DateTime<Utc>,
}

impl SpecProvenance {
    fn validate(&self) -> Result<(), PipelineError> {
        check_field(
            "provenance.evidence_datasheet_id",
            &self.evidence_datasheet_id,
        )
        .map_err(PipelineError::spec_invalid)?;
        check_field("provenance.extractor_version", &self.extractor_version)
            .map_err(PipelineError::spec_invalid)?;
        check_field("provenance.model", &self.model).map_err(PipelineError::spec_invalid)?;

        if !is_sha256_hex(&self.evidence_content_sha256) {
            return Err(invalid(
                "provenance.evidence_content_sha256",
                "must be 64 lowercase hex characters",
            ));
        }

        Ok(())
    }
}
