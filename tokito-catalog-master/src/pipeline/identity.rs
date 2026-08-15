//! Part, library, and revision identity — CONTRACTS.md §3.
//!
//! Pipeline doc §3 is emphatic that these three are *not* interchangeable:
//!
//! - [`PartId`] — the manufacturer component. BOM, procurement, and saved parts
//!   key off this.
//! - [`LibraryId`] — the symbol *geometry* served by the catalog. A presentation
//!   label, not a revision.
//! - [`SymbolRevisionId`] — the immutable content-addressed revision. The only
//!   identifier safe to embed in a saved schematic.

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::error::IdentityError;
use super::{is_sha256_hex, MAX_FIELD_LEN};

/// Prefix on every generated revision id (`gen_sha256_<64 hex>`).
pub const GENERATED_REVISION_PREFIX: &str = "gen_sha256_";

/// Namespace prefix for generated symbol libraries (`generated:<manufacturer>`).
pub const GENERATED_LIB_PREFIX: &str = "generated:";

/// Durable natural key for a manufacturer component and package variant.
///
/// **Why the package is part of the key:** pipeline doc §3.1 — MPN suffixes
/// routinely select materially different pinouts, so two parts that differ only
/// by package must not collapse into one identity.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct PartId {
    /// NFC-normalized, lowercased, whitespace-collapsed manufacturer.
    pub manufacturer_norm: String,
    /// Exact, case-sensitive manufacturer part number.
    pub mpn: String,
    /// Exact package/variant designator.
    pub package: String,
}

impl PartId {
    /// The single constructor — normalization cannot be bypassed.
    ///
    /// **Why one constructor:** CONTRACTS.md §3 requires the normalization
    /// rules to live in exactly one place. `manufacturer_norm` is public for
    /// deserialization of already-normalized records, so any *new* identity must
    /// come through here or two services will disagree about whether
    /// `"ST Microelectronics"` and `"ST  Microelectronics"` are the same vendor.
    ///
    /// `mpn` and `package` are only trimmed: their case and punctuation are
    /// significant (`TPS5430DDAR` ≠ `tps5430ddar` in a procurement query).
    pub fn new(manufacturer: &str, mpn: &str, package: &str) -> Result<Self, IdentityError> {
        let manufacturer_norm = normalize_manufacturer(manufacturer);
        let mpn = mpn.trim().to_string();
        let package = package.trim().to_string();

        for (field, value) in [
            ("manufacturer", &manufacturer_norm),
            ("mpn", &mpn),
            ("package", &package),
        ] {
            if value.is_empty() {
                return Err(IdentityError::EmptyField { field });
            }
            if value.chars().count() > MAX_FIELD_LEN {
                return Err(IdentityError::FieldTooLong {
                    field,
                    max: MAX_FIELD_LEN,
                });
            }
        }

        Ok(Self {
            manufacturer_norm,
            mpn,
            package,
        })
    }

    /// The generated-namespace library this part's symbol is published into.
    ///
    /// **Why the manufacturer is slugified here but not in
    /// [`Self::manufacturer_norm`]:** the two strings answer different
    /// questions. `manufacturer_norm` is a *natural key* and keeps its spaces
    /// (`"texas instruments"`), because collapsing them would merge vendors that
    /// differ only by spacing. A `lib` string is an *identifier* — the
    /// provenance schema constrains it to
    /// `^(generated|official):[A-Za-z0-9_\-]+$`, so `"texas instruments"` has to
    /// become `"texas-instruments"` or every TI part would publish an
    /// unaddressable library id.
    pub fn generated_library_id(&self) -> LibraryId {
        LibraryId {
            lib: format!("{GENERATED_LIB_PREFIX}{}", slugify(&self.manufacturer_norm)),
            name: self.mpn.clone(),
        }
    }
}

/// Reduce a normalized manufacturer to an identifier-safe slug.
///
/// Runs of characters outside `[a-z0-9_-]` collapse to a single `-`, and leading
/// or trailing separators are trimmed. Applied to an already-normalized name, so
/// case folding has happened by this point.
fn slugify(manufacturer_norm: &str) -> String {
    let mut out = String::with_capacity(manufacturer_norm.len());
    for ch in manufacturer_norm.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// NFC + lowercase + whitespace-collapse.
///
/// **Why NFC first:** lowercasing a decomposed string leaves the combining
/// marks in place, so `"Würth"` typed two different ways would produce two
/// different keys. Composing before folding makes the result canonical.
fn normalize_manufacturer(raw: &str) -> String {
    raw.nfc()
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Catalog-side identity for symbol geometry.
///
/// `lib` is either `official:<KiCad library>` or `generated:<manufacturer slug>`
/// (see [`PartId::generated_library_id`]); the prefix is how `tokito-mcp`
/// dispatches a `get_symbol` call between the immutable official pack and the
/// generated store. Both forms satisfy the provenance schema's
/// `^(generated|official):[A-Za-z0-9_\-]+$`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct LibraryId {
    pub lib: String,
    pub name: String,
}

impl LibraryId {
    /// True when this id addresses the generated store rather than the
    /// official pack.
    pub fn is_generated(&self) -> bool {
        self.lib.starts_with(GENERATED_LIB_PREFIX)
    }
}

/// Immutable, content-derived revision id: `gen_sha256_<64 lowercase hex>`.
///
/// **Why content-derived:** pipeline doc §2 requires the workflow to be
/// idempotent. Deriving the id from the compiled bytes means re-running the
/// pipeline on unchanged evidence lands on the same revision instead of
/// creating a duplicate catalog entry.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct SymbolRevisionId(pub String);

impl SymbolRevisionId {
    /// Build a revision id from the hex digest of the canonical symbol bytes.
    ///
    /// Accepts a bare digest or one already carrying the `sha256:` prefix used
    /// on the provenance wire.
    pub fn from_sha256_hex(digest: &str) -> Result<Self, IdentityError> {
        let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
        if !is_sha256_hex(hex) {
            return Err(IdentityError::NotSha256Hex {
                found: digest.to_string(),
            });
        }
        Ok(Self(format!("{GENERATED_REVISION_PREFIX}{hex}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SymbolRevisionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manufacturer_normalization_collapses_case_and_whitespace() {
        let a = PartId::new("  ST   Microelectronics ", "STM32H743VIT6", "LQFP100").unwrap();
        let b = PartId::new("st microelectronics", "STM32H743VIT6", "LQFP100").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.manufacturer_norm, "st microelectronics");
    }

    #[test]
    fn mpn_case_is_significant() {
        let upper = PartId::new("TI", "TPS5430DDAR", "SO-PowerPAD-8").unwrap();
        let lower = PartId::new("TI", "tps5430ddar", "SO-PowerPAD-8").unwrap();
        assert_ne!(upper, lower, "MPN case must not be folded");
        assert_eq!(upper.mpn, "TPS5430DDAR");
    }

    /// Decomposed and precomposed spellings of the same vendor must key alike.
    #[test]
    fn nfc_runs_before_case_folding() {
        let precomposed = PartId::new("Würth", "742792631", "0805").unwrap();
        let decomposed = PartId::new("Wu\u{0308}rth", "742792631", "0805").unwrap();
        assert_eq!(precomposed, decomposed);
    }

    #[test]
    fn package_is_part_of_the_key() {
        let lqfp = PartId::new("ST", "STM32H743VIT6", "LQFP100").unwrap();
        let tfbga = PartId::new("ST", "STM32H743VIT6", "TFBGA100").unwrap();
        assert_ne!(lqfp, tfbga);
    }

    #[test]
    fn empty_components_are_rejected() {
        assert_eq!(
            PartId::new("   ", "X", "Y"),
            Err(IdentityError::EmptyField {
                field: "manufacturer"
            })
        );
        assert_eq!(
            PartId::new("ST", "", "Y"),
            Err(IdentityError::EmptyField { field: "mpn" })
        );
        assert_eq!(
            PartId::new("ST", "X", " "),
            Err(IdentityError::EmptyField { field: "package" })
        );
    }

    #[test]
    fn generated_library_id_uses_the_normalized_manufacturer() {
        let part = PartId::new("STMicroelectronics", "STM32H743VIT6", "LQFP100").unwrap();
        let lib = part.generated_library_id();
        assert_eq!(lib.lib, "generated:stmicroelectronics");
        assert_eq!(lib.name, "STM32H743VIT6");
        assert!(lib.is_generated());
    }

    /// A multi-word vendor must still yield an identifier-safe `lib`.
    ///
    /// The provenance schema constrains `lib` to
    /// `^(generated|official):[A-Za-z0-9_\-]+$`, so the space in
    /// `"texas instruments"` cannot survive into the library id — and Texas
    /// Instruments is the vendor of the slice's own TPS5430DDAR fixture, so this
    /// is the common case, not an edge case.
    #[test]
    fn generated_library_id_is_identifier_safe() {
        let part = PartId::new("Texas Instruments", "TPS5430DDAR", "SO-PowerPAD-8").unwrap();

        // The natural key keeps its space; only the library id is slugified.
        assert_eq!(part.manufacturer_norm, "texas instruments");
        assert_eq!(
            part.generated_library_id().lib,
            "generated:texas-instruments"
        );

        for vendor in [
            "Texas Instruments",
            "ON Semiconductor / onsemi",
            "Panasonic — Electronic Components",
            "Würth Elektronik",
        ] {
            let lib = PartId::new(vendor, "X1", "PKG")
                .unwrap()
                .generated_library_id()
                .lib;
            let slug = lib.strip_prefix(GENERATED_LIB_PREFIX).expect("prefix");
            assert!(!slug.is_empty(), "{vendor} produced an empty slug");
            assert!(
                slug.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
                "{vendor} -> {lib:?} violates the provenance lib pattern"
            );
            assert!(
                !slug.starts_with('-') && !slug.ends_with('-'),
                "{vendor} -> {lib:?} has a dangling separator"
            );
        }
    }

    #[test]
    fn revision_id_requires_a_full_digest() {
        let hex = "a".repeat(64);
        let id = SymbolRevisionId::from_sha256_hex(&hex).unwrap();
        assert_eq!(id.as_str(), format!("gen_sha256_{hex}"));
        // The `sha256:` wire prefix is accepted and stripped.
        assert_eq!(
            SymbolRevisionId::from_sha256_hex(&format!("sha256:{hex}")).unwrap(),
            id
        );
        // Truncated / uppercase digests are not.
        assert!(SymbolRevisionId::from_sha256_hex("ab12").is_err());
        assert!(SymbolRevisionId::from_sha256_hex(&"A".repeat(64)).is_err());
    }

    #[test]
    fn revision_id_serializes_as_a_bare_string() {
        let id = SymbolRevisionId::from_sha256_hex(&"b".repeat(64)).unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert!(json.starts_with("\"gen_sha256_bbbb"), "got {json}");
    }
}
