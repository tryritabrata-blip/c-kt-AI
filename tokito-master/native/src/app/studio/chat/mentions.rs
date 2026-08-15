//! `@`-mention parser for the chat composer.
//!
//! Reads a user's free-text composer body and extracts a list of typed
//! [`EntityRef`]s. The composer keeps the literal `@…` token in the body —
//! these refs are emitted **alongside** the text, never as a replacement.
//!
//! ## Grammar (V1)
//!
//! | Form | Maps to |
//! |---|---|
//! | `@U3` | `EntityRef::Instance { ref_des: "U3" }` |
//! | `@VBUS` | `EntityRef::Net { name: "VBUS" }` |
//! | `@MPN:LM2596S-5.0/NOPB` | `EntityRef::Mpn { mpn }` (terminated by whitespace) |
//! | `@part:<uuid>` | `EntityRef::Part { part_id }` (only when uuid parses) |
//! | `@bom-line:<uuid>` | `EntityRef::BomLine { bom_line_id }` (only when uuid parses) |
//!
//! ### Bare `@<alphanum>` heuristic
//!
//! Distinguishing `@U3` (instance) from `@VBUS` (net) cleanly requires the
//! canvas's actual refdes + net set — which V1 does not yet plumb.
//! heuristic: if the token starts with an ASCII uppercase letter **and**
//! contains at least one ASCII digit, treat as `Instance`; otherwise `Net`.
//! Empirically this matches typical EDA naming (`U3`, `R7`, `C12` vs `VBUS`,
//! `GND`, `SCL`). Future work may add resolution via the canvas's actual set.
//!
//! Per `memory/ai-harness.md` §Reference resolution is hybrid, malformed
//! mentions (e.g. `@part:notauuid`) are **skipped**, not surfaced as errors
//! — the chat surface re-renders the body and the user can fix the typo.

use tokito::services::runner::EntityRef;
use uuid::Uuid;

/// Parse every `@…` mention in `text` into a typed [`EntityRef`]. Order is
/// preserved (first occurrence first). Malformed references (`@`, `@`, an
/// invalid uuid, etc.) are skipped silently.
pub fn parse_mentions(text: &str) -> Vec<EntityRef> {
    let bytes = text.as_bytes();
    let mut out: Vec<EntityRef> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        // Find next `@` that's at a word boundary (start of string or after
        // ASCII whitespace / common punctuation). This stops `email@host`
        // from being picked up as a mention.
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let at_boundary = i == 0
            || matches!(
                bytes[i - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b'(' | b'[' | b'{' | b','
            );
        if !at_boundary {
            i += 1;
            continue;
        }

        // Token = everything from `@` to the next whitespace.
        let start = i + 1;
        let mut end = start;
        while end < bytes.len() && !matches!(bytes[end], b' ' | b'\t' | b'\n' | b'\r') {
            end += 1;
        }
        let token = &text[start..end];

        if let Some(eref) = classify(token) {
            out.push(eref);
        }

        i = end;
    }
    out
}

/// Classify a single mention token (the substring **after** the leading `@`).
/// Returns `None` for malformed tokens so the caller can skip them.
fn classify(token: &str) -> Option<EntityRef> {
    if token.is_empty() {
        return None;
    }
    // Trim trailing punctuation users naturally type around mentions (commas,
    // closing brackets, sentence-ending periods/colons). Leading punctuation
    // is already excluded by the boundary check.
    let trimmed = token.trim_end_matches([',', '.', ';', ')', ']', '}', '!', '?']);
    if trimmed.is_empty() {
        return None;
    }

    // Prefixed forms — checked first so `@MPN:…` doesn't fall into the bare
    // path. Prefixes are case-sensitive to keep the grammar predictable.
    if let Some(rest) = trimmed.strip_prefix("MPN:") {
        if rest.is_empty() {
            return None;
        }
        return Some(EntityRef::Mpn { mpn: rest.into() });
    }
    if let Some(rest) = trimmed.strip_prefix("part:") {
        return Uuid::parse_str(rest)
            .ok()
            .map(|part_id| EntityRef::Part { part_id });
    }
    if let Some(rest) = trimmed.strip_prefix("bom-line:") {
        return Uuid::parse_str(rest)
            .ok()
            .map(|bom_line_id| EntityRef::BomLine { bom_line_id });
    }

    // Bare token. Must be at least one alphanumeric character.
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    if !trimmed.chars().next()?.is_ascii_alphanumeric() {
        return None;
    }

    // V1 heuristic — see module docs.
    let starts_upper = trimmed
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_uppercase());
    let has_digit = trimmed.chars().any(|c| c.is_ascii_digit());
    if starts_upper && has_digit {
        Some(EntityRef::Instance {
            ref_des: trimmed.into(),
        })
    } else {
        Some(EntityRef::Net {
            name: trimmed.into(),
        })
    }
}

// ───────────────────────────────────────────────────────────────────────────
// Tests
// ───────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mentions_handles_all_variants() {
        let part_id = Uuid::parse_str("11111111-1111-1111-1111-111111111111").unwrap();
        let bom_id = Uuid::parse_str("22222222-2222-2222-2222-222222222222").unwrap();
        let text = format!(
            "Move @U3 to align with @VBUS, swap @MPN:LM2596S-5.0/NOPB for @part:{part_id} and update @bom-line:{bom_id}"
        );
        let refs = parse_mentions(&text);
        assert_eq!(
            refs,
            vec![
                EntityRef::Instance {
                    ref_des: "U3".into()
                },
                EntityRef::Net {
                    name: "VBUS".into()
                },
                EntityRef::Mpn {
                    mpn: "LM2596S-5.0/NOPB".into()
                },
                EntityRef::Part { part_id },
                EntityRef::BomLine {
                    bom_line_id: bom_id
                },
            ]
        );
    }

    #[test]
    fn heuristic_separates_instance_from_net() {
        // Starts-uppercase + contains-digit → Instance.
        for refdes in ["U3", "R7", "C12", "Q1", "TP4"] {
            let refs = parse_mentions(&format!("touch @{refdes} please"));
            assert_eq!(
                refs,
                vec![EntityRef::Instance {
                    ref_des: refdes.into()
                }]
            );
        }
        // Otherwise → Net.
        for net in ["VBUS", "GND", "VCC", "SCL", "VIN", "scl_local"] {
            let refs = parse_mentions(&format!("look at @{net}"));
            assert_eq!(refs, vec![EntityRef::Net { name: net.into() }]);
        }
    }

    #[test]
    fn malformed_mentions_are_skipped() {
        // Bad UUID in part:
        let refs = parse_mentions("@part:notauuid");
        assert!(refs.is_empty(), "invalid uuid in @part: must skip");

        // Bad UUID in bom-line:
        let refs = parse_mentions("@bom-line:nope");
        assert!(refs.is_empty(), "invalid uuid in @bom-line: must skip");

        // Bare `@`
        let refs = parse_mentions("Just @ a stray");
        assert!(refs.is_empty(), "bare @ must skip");

        // MPN with empty body
        let refs = parse_mentions("@MPN:");
        assert!(refs.is_empty(), "empty MPN must skip");

        // Mid-word @ (email-like) — must not register.
        let refs = parse_mentions("ping joel@example.com");
        assert!(refs.is_empty(), "mid-word @ (email-like) must not register");

        // Non-alphanumeric bare token.
        let refs = parse_mentions("@$$$");
        assert!(refs.is_empty(), "non-alphanumeric bare token must skip");
    }

    #[test]
    fn trailing_punctuation_is_trimmed() {
        // "Inspect @U3, then @VBUS." — the comma and period must not become
        // part of the refdes / net name.
        let refs = parse_mentions("Inspect @U3, then @VBUS.");
        assert_eq!(
            refs,
            vec![
                EntityRef::Instance {
                    ref_des: "U3".into()
                },
                EntityRef::Net {
                    name: "VBUS".into()
                },
            ]
        );
    }

    #[test]
    fn mentions_at_line_start_are_picked_up() {
        let refs = parse_mentions("@U3 first thing");
        assert_eq!(
            refs,
            vec![EntityRef::Instance {
                ref_des: "U3".into()
            }]
        );
    }
}
