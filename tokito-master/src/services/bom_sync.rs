//! Propose BOM lines from placed schematic instances.

use crate::error::{AppError, AppResult};
use crate::models::{BomLineInput, DocumentSymbol, ReplaceSchematic, SchematicDocument};
use crate::store::{manufacturers, parts};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

pub const SCHEMATIC_PART_MANUFACTURER: &str = "Tokito Schematic";

#[derive(Debug, Clone, serde::Serialize)]
pub struct ProposedBomLine {
    pub part_id: Uuid,
    pub quantity: f64,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchematicPartDescriptor {
    pub manufacturer: String,
    pub mpn: String,
    pub description: Option<String>,
    pub package_name: Option<String>,
}

/// Group schematic instances by `part_id` and count quantities.
pub fn propose_from_schematic(s: &ReplaceSchematic) -> Vec<ProposedBomLine> {
    let mut counts: HashMap<Uuid, u32> = HashMap::new();
    for inst in &s.instances {
        let Some(pid) = inst.part_id else {
            continue;
        };
        *counts.entry(pid).or_insert(0) += 1;
    }
    let mut out: Vec<ProposedBomLine> = counts
        .into_iter()
        .map(|(part_id, qty)| ProposedBomLine {
            part_id,
            quantity: qty as f64,
            notes: None,
        })
        .collect();
    out.sort_by_key(|a| a.part_id);
    out
}

/// Derive a stable BOM part identity for schematic symbol metadata that has no
/// persisted `part_id` yet. This keeps BOM sync useful for MCP/library symbols
/// while preserving the database invariant that BOM rows point at real
/// `parts` rows.
pub fn descriptor_for_symbol_only_part(
    symbol_id: Option<&str>,
    value: Option<&str>,
    footprint_ref: Option<&str>,
    fields: &BTreeMap<String, String>,
) -> Option<SchematicPartDescriptor> {
    let explicit_mpn = first_field(fields, MPN_FIELD_KEYS);
    let manufacturer = first_field(fields, MANUFACTURER_FIELD_KEYS)
        .unwrap_or(SCHEMATIC_PART_MANUFACTURER)
        .to_string();
    let package_name = clean_str(footprint_ref)
        .or_else(|| first_field(fields, PACKAGE_FIELD_KEYS))
        .map(str::to_string);
    let description = first_field(fields, DESCRIPTION_FIELD_KEYS)
        .map(str::to_string)
        .or_else(|| {
            symbol_description(symbol_id, value).map(|label| {
                format!("Derived from schematic symbol {label}; replace with exact MPN when known.")
            })
        });
    let mpn = explicit_mpn
        .map(str::to_string)
        .or_else(|| derived_symbol_mpn(symbol_id, value, package_name.as_deref()))?;

    Some(SchematicPartDescriptor {
        manufacturer,
        mpn,
        description,
        package_name,
    })
}

/// Derive the part identity that backs a schematic-only document symbol.
///
/// A real `MPN`/`MFR` field wins. Otherwise symbols are grouped by schematic
/// library id + value + footprint under a synthetic manufacturer. Auxiliary
/// labels/power markers are intentionally not BOM-bearing.
pub fn descriptor_for_document_symbol(symbol: &DocumentSymbol) -> Option<SchematicPartDescriptor> {
    if symbol.part_id.is_some() {
        return None;
    }
    let symbol_id = symbol.symbol_id.as_deref()?.trim();
    if symbol_id.is_empty() || symbol_id.starts_with("aux:") {
        return None;
    }
    descriptor_for_symbol_only_part(
        Some(symbol_id),
        symbol.value.as_deref(),
        symbol.footprint_ref.as_deref(),
        &symbol.fields,
    )
}

/// Lookup/create stable `parts` rows for schematic-only symbols, stamp their
/// `part_id`s into the document, and return the symbol uid -> part id mapping.
pub async fn materialize_symbol_only_parts(
    pool: &sqlx::PgPool,
    doc: &mut SchematicDocument,
) -> AppResult<BTreeMap<Uuid, Uuid>> {
    let mut out = BTreeMap::new();
    for symbol in &mut doc.symbols {
        let Some(descriptor) = descriptor_for_document_symbol(symbol) else {
            continue;
        };
        let manufacturer =
            manufacturers::find_or_create_by_name(pool, &descriptor.manufacturer).await?;
        let part = parts::find_or_create(
            pool,
            manufacturer.id,
            &descriptor.mpn,
            descriptor.description,
            descriptor.package_name,
        )
        .await
        .map_err(|e| match e {
            AppError::BadRequest(msg) => {
                AppError::BadRequest(format!("could not materialize {}: {msg}", symbol.ref_des))
            }
            other => other,
        })?;
        symbol.part_id = Some(part.id);
        out.insert(symbol.id, part.id);
    }
    Ok(out)
}

const MPN_FIELD_KEYS: &[&str] = &[
    "mpn",
    "manufacturer_part_number",
    "manufacturer part number",
    "part_number",
    "part number",
    "partno",
    "pn",
];
const MANUFACTURER_FIELD_KEYS: &[&str] = &["manufacturer", "mfr", "maker"];
const PACKAGE_FIELD_KEYS: &[&str] = &["package", "package_name", "footprint", "pkg"];
const DESCRIPTION_FIELD_KEYS: &[&str] = &["description", "desc"];

fn derived_symbol_mpn(
    symbol_id: Option<&str>,
    value: Option<&str>,
    package_name: Option<&str>,
) -> Option<String> {
    let symbol = clean_str(symbol_id);
    let short_symbol = symbol
        .and_then(|s| s.rsplit(':').next())
        .filter(|s| !s.trim().is_empty());
    let value = clean_value(value, short_symbol);

    let mut label = match (symbol, value) {
        (Some(symbol), Some(value)) => format!("{symbol} {value}"),
        (Some(symbol), None) => symbol.to_string(),
        (None, Some(value)) => value.to_string(),
        (None, None) => return None,
    };
    if let Some(package) = clean_str(package_name) {
        label.push_str(" [");
        label.push_str(package);
        label.push(']');
    }
    Some(label)
}

fn symbol_description(symbol_id: Option<&str>, value: Option<&str>) -> Option<String> {
    match (clean_str(symbol_id), clean_str(value)) {
        (Some(symbol), Some(value)) if !is_placeholder_value(value, symbol.rsplit(':').next()) => {
            Some(format!("{symbol} ({value})"))
        }
        (Some(symbol), _) => Some(symbol.to_string()),
        (_, Some(value)) if !is_placeholder_value(value, None) => Some(value.to_string()),
        _ => None,
    }
}

fn first_field<'a>(fields: &'a BTreeMap<String, String>, keys: &[&str]) -> Option<&'a str> {
    fields.iter().find_map(|(key, value)| {
        let normalized = normalize_field_key(key);
        keys.iter()
            .any(|candidate| normalize_field_key(candidate) == normalized)
            .then_some(value.as_str())
            .and_then(|value| clean_str(Some(value)))
    })
}

fn normalize_field_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn clean_value<'a>(value: Option<&'a str>, short_symbol: Option<&str>) -> Option<&'a str> {
    let value = clean_str(value)?;
    (!is_placeholder_value(value, short_symbol)).then_some(value)
}

fn clean_str(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn is_placeholder_value(value: &str, short_symbol: Option<&str>) -> bool {
    let trimmed = value.trim();
    trimmed.is_empty()
        || trimmed == "-"
        || trimmed == "???"
        || short_symbol.is_some_and(|short| trimmed.eq_ignore_ascii_case(short.trim()))
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BomDiffSummary {
    pub in_sync: bool,
    pub db_line_count: usize,
    pub proposed_line_count: usize,
    pub quantity_delta: f64,
    pub message: String,
}

pub fn diff_summary(
    db_lines: &[crate::models::BomLine],
    schematic: &ReplaceSchematic,
) -> BomDiffSummary {
    let proposed = propose_from_schematic(schematic);
    let db_qty: f64 = db_lines.iter().map(|l| l.quantity).sum();
    let prop_qty: f64 = proposed.iter().map(|l| l.quantity).sum();
    let in_sync = db_lines.len() == proposed.len() && (db_qty - prop_qty).abs() < 0.01;
    let message = if in_sync {
        "BOM matches schematic instance counts".into()
    } else {
        format!(
            "BOM has {} line(s), schematic suggests {} (qty {} vs {})",
            db_lines.len(),
            proposed.len(),
            db_qty,
            prop_qty
        )
    };
    BomDiffSummary {
        in_sync,
        db_line_count: db_lines.len(),
        proposed_line_count: proposed.len(),
        quantity_delta: prop_qty - db_qty,
        message,
    }
}

pub fn to_bom_inputs(lines: &[ProposedBomLine]) -> Vec<BomLineInput> {
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| BomLineInput {
            part_id: l.part_id,
            quantity: l.quantity,
            sort_order: i as i32,
            notes: l.notes.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        DocumentPoint, DocumentSymbol, MirrorMode, ReplaceSchematic, SchematicInstanceInput,
    };

    #[test]
    fn counts_instances_per_part() {
        let pid = Uuid::new_v4();
        let s = ReplaceSchematic {
            instances: vec![
                SchematicInstanceInput {
                    id: None,
                    ref_des: "R1".into(),
                    part_id: Some(pid),
                    position: None,
                    rotation: 0.0,
                    meta: None,
                },
                SchematicInstanceInput {
                    id: None,
                    ref_des: "R2".into(),
                    part_id: Some(pid),
                    position: None,
                    rotation: 0.0,
                    meta: None,
                },
            ],
            nets: vec![],
            pins: vec![],
        };
        let p = propose_from_schematic(&s);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].quantity, 2.0);
    }

    #[test]
    fn descriptor_uses_explicit_mpn_fields() {
        let mut fields = BTreeMap::new();
        fields.insert("MPN".into(), "RC0603FR-0710KL".into());
        fields.insert("Manufacturer".into(), "Yageo".into());
        fields.insert("Footprint".into(), "R_0603".into());

        let desc = descriptor_for_symbol_only_part(Some("Device:R"), Some("10k"), None, &fields)
            .expect("descriptor");

        assert_eq!(desc.manufacturer, "Yageo");
        assert_eq!(desc.mpn, "RC0603FR-0710KL");
        assert_eq!(desc.package_name.as_deref(), Some("R_0603"));
    }

    #[test]
    fn descriptor_groups_by_symbol_value_and_package() {
        let fields = BTreeMap::new();

        let desc =
            descriptor_for_symbol_only_part(Some("Device:R"), Some("330"), Some("R_0603"), &fields)
                .expect("descriptor");

        assert_eq!(desc.manufacturer, SCHEMATIC_PART_MANUFACTURER);
        assert_eq!(desc.mpn, "Device:R 330 [R_0603]");
    }

    #[test]
    fn descriptor_skips_blank_identity() {
        let fields = BTreeMap::new();
        let desc = descriptor_for_symbol_only_part(None, Some("???"), None, &fields);

        assert!(desc.is_none());
    }

    #[test]
    fn document_descriptor_skips_aux_and_existing_parts() {
        let mut sym = test_symbol("D1", Some("aux:power"), Some("GND"));
        assert!(descriptor_for_document_symbol(&sym).is_none());

        sym.symbol_id = Some("Device:LED".into());
        sym.part_id = Some(Uuid::new_v4());
        assert!(descriptor_for_document_symbol(&sym).is_none());
    }

    #[test]
    fn document_descriptor_uses_document_fields() {
        let mut sym = test_symbol("R1", Some("Device:R"), Some("330"));
        sym.fields = BTreeMap::from([
            ("MPN".into(), "CRCW0603330RFKEA".into()),
            ("MFR".into(), "Vishay".into()),
        ]);
        sym.footprint_ref = Some("R_0603".into());

        let desc = descriptor_for_document_symbol(&sym).expect("descriptor");
        assert_eq!(desc.manufacturer, "Vishay");
        assert_eq!(desc.mpn, "CRCW0603330RFKEA");
        assert_eq!(desc.package_name.as_deref(), Some("R_0603"));
    }

    fn test_symbol(ref_des: &str, symbol_id: Option<&str>, value: Option<&str>) -> DocumentSymbol {
        DocumentSymbol {
            id: Uuid::new_v4(),
            sheet_id: "root".into(),
            part_id: None,
            symbol_id: symbol_id.map(str::to_string),
            ref_des: ref_des.into(),
            value: value.map(str::to_string),
            position: DocumentPoint { x: 0.0, y: 0.0 },
            rotation: 0.0,
            mirror: MirrorMode::None,
            fields: BTreeMap::new(),
            footprint_ref: None,
            pins: vec![],
        }
    }
}
