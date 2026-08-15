//! KiCad-style bus-name semantics: parsing, normalization, member expansion.
//!
//! A [`BusName`] is a hard-validated value: it can only exist in one of two
//! normalized forms, and it (de)serializes through its canonical string so a
//! malformed bus name can never enter the document via JSON.
//!
//! * **Vector** — `NAME[a..b]`, inclusive on both ends, either direction. The
//!   parser normalizes the range to `lo <= hi`; vector *direction is discarded*
//!   (member identity is direction-independent, so `DATA[7..0]` and
//!   `DATA[0..7]` are the same bus). Member `i` has canonical net name
//!   `format!("{base}{i}")` (e.g. `DATA3`), matching KiCad's flattened vector
//!   member naming.
//! * **Group** — `NAME{SIG1 SIG2 ...}`, an explicit member list. Members are
//!   sorted and de-duplicated so equality (and therefore member-wise
//!   unification) is set-based and order-independent. Member `m` has canonical
//!   net name `format!("{base}.{m}")` (e.g. `USB.DP`), matching KiCad's
//!   dotted group-member naming and avoiding cross-bus collisions.
//!
//! Nesting is *not* supported and is rejected at parse time.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Hard cap on how many members a single vector bus may span. Enforced at parse
/// time (`RangeTooLarge`) so a `DATA[0..4000000000]` can never expand in memory.
/// [`crate::ResourceLimits`] carries the same value for document-level checks.
pub const MAX_BUS_VECTOR_SPAN: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BusNameError {
    #[error("bus name is empty")]
    Empty,
    #[error("bus base name '{0}' is empty or contains invalid characters")]
    InvalidBase(String),
    #[error("bus vector range '{0}' is not a pair of integers")]
    InvalidRange(String),
    #[error("bus vector range spans {span} members, exceeding the cap {cap}")]
    RangeTooLarge { span: usize, cap: usize },
    #[error("bus group has no members")]
    EmptyGroup,
    #[error("bus group member '{0}' is empty or contains invalid characters")]
    InvalidMember(String),
    #[error("bus group has a duplicate member '{0}'")]
    DuplicateMember(String),
    #[error("nested bus expressions are not supported")]
    Nested,
    #[error("'{0}' is not a bus expression (needs [a..b] or {{...}})")]
    NotABus(String),
}

/// A parsed, normalized bus name with member semantics.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BusName {
    /// `base[lo..hi]`, normalized so `lo <= hi`; members are `lo..=hi`.
    Vector { base: String, lo: u32, hi: u32 },
    /// `base{members}`, members sorted and de-duplicated.
    Group { base: String, members: Vec<String> },
}

impl BusName {
    /// Parse a bus expression. A scalar with no `[]`/`{}` is *not* a bus and is
    /// rejected with [`BusNameError::NotABus`]; use [`BusName::single_group`] to
    /// build a one-member group from a scalar (the migration path).
    pub fn parse(input: &str) -> Result<Self, BusNameError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(BusNameError::Empty);
        }
        match (trimmed.find('{'), trimmed.find('[')) {
            // Whichever punctuation appears first selects the form; a `{` before
            // any `[` is a group, otherwise a `[` makes it a vector.
            (Some(brace), bracket) if bracket.is_none_or(|b| brace < b) => {
                Self::parse_group(trimmed, brace)
            }
            (_, Some(bracket)) => Self::parse_vector(trimmed, bracket),
            (Some(brace), None) => Self::parse_group(trimmed, brace),
            (None, None) => Err(BusNameError::NotABus(trimmed.to_string())),
        }
    }

    fn parse_group(trimmed: &str, brace: usize) -> Result<Self, BusNameError> {
        if !trimmed.ends_with('}') {
            return Err(BusNameError::NotABus(trimmed.to_string()));
        }
        let base = &trimmed[..brace];
        validate_base(base)?;
        let body = &trimmed[brace + 1..trimmed.len() - 1];
        if body.contains('{') || body.contains('}') || body.contains('[') || body.contains(']') {
            return Err(BusNameError::Nested);
        }
        let mut members: Vec<String> = Vec::new();
        for token in body.split_whitespace() {
            validate_member(token)?;
            if members.iter().any(|existing| existing == token) {
                return Err(BusNameError::DuplicateMember(token.to_string()));
            }
            members.push(token.to_string());
        }
        if members.is_empty() {
            return Err(BusNameError::EmptyGroup);
        }
        members.sort();
        Ok(BusName::Group {
            base: base.to_string(),
            members,
        })
    }

    fn parse_vector(trimmed: &str, bracket: usize) -> Result<Self, BusNameError> {
        if !trimmed.ends_with(']') {
            return Err(BusNameError::NotABus(trimmed.to_string()));
        }
        let base = &trimmed[..bracket];
        validate_base(base)?;
        let body = &trimmed[bracket + 1..trimmed.len() - 1];
        if body.contains('[') || body.contains(']') || body.contains('{') || body.contains('}') {
            return Err(BusNameError::Nested);
        }
        let (first, second) = body
            .split_once("..")
            .ok_or_else(|| BusNameError::InvalidRange(body.to_string()))?;
        let first: u32 = first
            .trim()
            .parse()
            .map_err(|_| BusNameError::InvalidRange(body.to_string()))?;
        let second: u32 = second
            .trim()
            .parse()
            .map_err(|_| BusNameError::InvalidRange(body.to_string()))?;
        let (lo, hi) = (first.min(second), first.max(second));
        let span = (hi - lo) as usize + 1;
        if span > MAX_BUS_VECTOR_SPAN {
            return Err(BusNameError::RangeTooLarge {
                span,
                cap: MAX_BUS_VECTOR_SPAN,
            });
        }
        Ok(BusName::Vector {
            base: base.to_string(),
            lo,
            hi,
        })
    }

    /// Build a one-member group bus `base{base}` from a scalar name. Used by the
    /// legacy-stub migration, which has only a plain net name to work with.
    pub fn single_group(base: &str) -> Result<Self, BusNameError> {
        validate_base(base)?;
        validate_member(base)?;
        Ok(BusName::Group {
            base: base.to_string(),
            members: vec![base.to_string()],
        })
    }

    /// The base identifier shared by every member.
    pub fn base(&self) -> &str {
        match self {
            BusName::Vector { base, .. } | BusName::Group { base, .. } => base,
        }
    }

    /// Number of members this bus expands to.
    pub fn member_count(&self) -> usize {
        match self {
            BusName::Vector { lo, hi, .. } => (hi - lo) as usize + 1,
            BusName::Group { members, .. } => members.len(),
        }
    }

    /// The vector span (member count) if this is a vector bus, else `None`.
    /// Used by resource-limit checks.
    pub fn vector_span(&self) -> Option<usize> {
        match self {
            BusName::Vector { lo, hi, .. } => Some((hi - lo) as usize + 1),
            BusName::Group { .. } => None,
        }
    }

    /// The canonical net names of every member, in deterministic order.
    /// Bounded by [`MAX_BUS_VECTOR_SPAN`] for vectors and by the member list for
    /// groups.
    pub fn member_nets(&self) -> Vec<String> {
        match self {
            BusName::Vector { base, lo, hi } => {
                (*lo..=*hi).map(|index| format!("{base}{index}")).collect()
            }
            BusName::Group { base, members } => members
                .iter()
                .map(|member| format!("{base}.{member}"))
                .collect(),
        }
    }

    /// Whether `net_name` is the canonical net name of one of this bus's
    /// members. Allocation-free (never expands a huge vector).
    pub fn contains_member(&self, net_name: &str) -> bool {
        match self {
            BusName::Vector { base, lo, hi } => {
                let Some(suffix) = net_name.strip_prefix(base.as_str()) else {
                    return false;
                };
                // Reject empty and non-canonical (leading-zero) suffixes.
                match suffix.parse::<u32>() {
                    Ok(index) => format!("{index}") == suffix && *lo <= index && index <= *hi,
                    Err(_) => false,
                }
            }
            BusName::Group { base, members } => {
                let prefix = format!("{base}.");
                let Some(member) = net_name.strip_prefix(&prefix) else {
                    return false;
                };
                members.iter().any(|existing| existing == member)
            }
        }
    }
}

/// A base is valid if it is non-empty and contains no whitespace or bus
/// punctuation (`[]{}`). A `[`/`{` in the base means a nested expression.
fn validate_base(base: &str) -> Result<(), BusNameError> {
    if base.is_empty() {
        return Err(BusNameError::InvalidBase(base.to_string()));
    }
    if base.contains('[') || base.contains('{') {
        return Err(BusNameError::Nested);
    }
    if base
        .chars()
        .any(|character| character.is_whitespace() || matches!(character, ']' | '}'))
    {
        return Err(BusNameError::InvalidBase(base.to_string()));
    }
    Ok(())
}

/// A group member is valid if it is non-empty, whitespace-free, carries no bus
/// punctuation, and no `.` (the group net-name separator).
fn validate_member(member: &str) -> Result<(), BusNameError> {
    if member.is_empty() {
        return Err(BusNameError::InvalidMember(member.to_string()));
    }
    if member.contains('[') || member.contains('{') || member.contains(']') || member.contains('}')
    {
        return Err(BusNameError::Nested);
    }
    if member
        .chars()
        .any(|character| character.is_whitespace() || character == '.')
    {
        return Err(BusNameError::InvalidMember(member.to_string()));
    }
    Ok(())
}

impl std::fmt::Display for BusName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BusName::Vector { base, lo, hi } => write!(formatter, "{base}[{lo}..{hi}]"),
            BusName::Group { base, members } => {
                write!(formatter, "{base}{{{}}}", members.join(" "))
            }
        }
    }
}

impl Serialize for BusName {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for BusName {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        BusName::parse(&raw).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_parses_and_normalizes_direction() {
        let ascending = BusName::parse("DATA[0..3]").expect("valid");
        let descending = BusName::parse("DATA[3..0]").expect("valid");
        assert_eq!(ascending, descending, "direction is normalized away");
        assert_eq!(
            ascending,
            BusName::Vector {
                base: "DATA".into(),
                lo: 0,
                hi: 3,
            }
        );
        assert_eq!(ascending.member_count(), 4);
        assert_eq!(
            ascending.member_nets(),
            vec!["DATA0", "DATA1", "DATA2", "DATA3"]
        );
    }

    #[test]
    fn single_index_vector_is_one_member() {
        let single = BusName::parse("A[0..0]").expect("valid");
        assert_eq!(single.member_count(), 1);
        assert_eq!(single.member_nets(), vec!["A0"]);
        assert!(single.contains_member("A0"));
        assert!(!single.contains_member("A1"));
    }

    #[test]
    fn group_parses_sorts_and_dedups_semantics() {
        let one = BusName::parse("USB{DP DM}").expect("valid");
        let two = BusName::parse("USB{DM DP}").expect("valid");
        assert_eq!(one, two, "member order is normalized away");
        assert_eq!(one.member_nets(), vec!["USB.DM", "USB.DP"]);
        assert!(one.contains_member("USB.DP"));
        assert!(!one.contains_member("USB.CC"));
        assert!(!one.contains_member("DP"));
    }

    #[test]
    fn duplicate_group_member_is_rejected() {
        assert_eq!(
            BusName::parse("X{A A}"),
            Err(BusNameError::DuplicateMember("A".into()))
        );
    }

    #[test]
    fn empty_and_scalar_names_are_rejected() {
        assert_eq!(BusName::parse(""), Err(BusNameError::Empty));
        assert_eq!(BusName::parse("   "), Err(BusNameError::Empty));
        assert!(matches!(
            BusName::parse("DATA"),
            Err(BusNameError::NotABus(_))
        ));
        assert!(matches!(
            BusName::parse("{A}"),
            Err(BusNameError::InvalidBase(_))
        ));
        assert_eq!(BusName::parse("X{}"), Err(BusNameError::EmptyGroup));
    }

    #[test]
    fn nesting_is_rejected() {
        assert_eq!(BusName::parse("A[0..1][0..1]"), Err(BusNameError::Nested));
        assert_eq!(BusName::parse("A{B{C}}"), Err(BusNameError::Nested));
        assert_eq!(BusName::parse("A{B[0..1]}"), Err(BusNameError::Nested));
    }

    #[test]
    fn reversed_and_huge_ranges() {
        assert!(matches!(
            BusName::parse("A[0..2..3]"),
            Err(BusNameError::InvalidRange(_))
        ));
        let huge = format!("A[0..{}]", MAX_BUS_VECTOR_SPAN);
        assert!(matches!(
            BusName::parse(&huge),
            Err(BusNameError::RangeTooLarge { .. })
        ));
        // Exactly at the cap is allowed.
        let at_cap = format!("A[0..{}]", MAX_BUS_VECTOR_SPAN - 1);
        assert!(BusName::parse(&at_cap).is_ok());
    }

    #[test]
    fn display_round_trips_through_parse() {
        for input in ["DATA[7..0]", "USB{DM DP}", "N[0..0]", "ADDR{a b c}"] {
            let parsed = BusName::parse(input).expect("valid");
            let reparsed = BusName::parse(&parsed.to_string()).expect("valid");
            assert_eq!(parsed, reparsed);
        }
    }

    #[test]
    fn single_group_from_scalar() {
        let bus = BusName::single_group("DATA").expect("valid");
        assert_eq!(bus.member_nets(), vec!["DATA.DATA"]);
        assert!(bus.contains_member("DATA.DATA"));
    }

    #[test]
    fn contains_member_rejects_non_canonical_index() {
        let bus = BusName::parse("A[0..15]").expect("valid");
        assert!(bus.contains_member("A7"));
        assert!(!bus.contains_member("A07"), "leading zero is not canonical");
        assert!(!bus.contains_member("A"), "empty index is not a member");
        assert!(!bus.contains_member("A16"), "out of range");
    }

    #[test]
    fn serde_round_trips_and_rejects_malformed() {
        let bus = BusName::parse("DATA[0..3]").expect("valid");
        let json = serde_json::to_string(&bus).expect("serialize");
        assert_eq!(json, "\"DATA[0..3]\"");
        let back: BusName = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(bus, back);
        assert!(serde_json::from_str::<BusName>("\"DATA\"").is_err());
        assert!(serde_json::from_str::<BusName>("\"A[9..9][0..1]\"").is_err());
    }
}
