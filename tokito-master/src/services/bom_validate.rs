//! Per-op BOM validators — the BOM-side mirror of
//! `services::schematic_validate::validate_op`.
//!
//! ## `validate_op` — projected-BOM ACI semantics
//!
//! [`validate_op`] runs at the tool boundary on every `propose_*_bom_*`
//! call. The `projected` argument is the base BOM snapshot with every
//! already-buffered op virtually applied (see the Runner's
//! `RunLoopState`). Failures bounce back as fixable tool errors so the
//! BOM editor self-corrects mid-turn. See `docs/CHAT_BOM_CONTROL.md`
//! §Proposals + §Snapshot+staleness for the canonical semantics.
//!
//! Every BOM op is keyed by `bom_line_id: Uuid` as canonical — *not* by
//! `part_id`. The `bom_lines` table has no `UNIQUE (design_id, part_id)`
//! constraint (variants / DNI / mounted+spare share an MPN legitimately).
//! When the editor passes a `part_id` instead of a `bom_line_id`, use
//! [`resolve_bom_line_by_part_id`] for disambiguation.

use crate::error::{AppError, AppResult};
use crate::models::{BomEditOp, BomLine, BomLineInput};
use chrono::Utc;
use uuid::Uuid;

/// Validate a single [`BomEditOp`] against a *projected* BOM (the base
/// snapshot with every already-buffered op virtually applied). Cross-op
/// conflicts (a `RemoveBomLine` followed by `SetBomQuantity` on the same
/// `bom_line_id`) are caught here, not at apply time.
///
/// Returns `AppError::BadRequest` for fixable errors so the editor agent
/// can self-correct via tool-error retry.
pub fn validate_op(op: &BomEditOp, projected: &[BomLine]) -> AppResult<()> {
    match op {
        BomEditOp::AddBomLine { quantity, .. } => validate_quantity(*quantity),
        BomEditOp::RemoveBomLine { bom_line_id, .. } => {
            require_line_exists(*bom_line_id, projected)
        }
        BomEditOp::SetBomQuantity {
            bom_line_id,
            quantity,
            ..
        } => {
            require_line_exists(*bom_line_id, projected)?;
            validate_quantity(*quantity)
        }
        BomEditOp::SetBomNotes { bom_line_id, .. } => require_line_exists(*bom_line_id, projected),
        BomEditOp::SwapBomPart { bom_line_id, .. } => {
            // `new_part_id`'s UUID-ness is enforced by `Uuid` deserialisation
            // upstream; catalog membership is slice-7 MCP work.
            require_line_exists(*bom_line_id, projected)
        }
        BomEditOp::ReplaceBomLines { lines, .. } => {
            for (idx, line) in lines.iter().enumerate() {
                if !(line.quantity > 0.0 && line.quantity.is_finite()) {
                    return Err(AppError::BadRequest(format!(
                        "ReplaceBomLines: line[{idx}] quantity {} must be > 0 and finite",
                        line.quantity
                    )));
                }
            }
            Ok(())
        }
    }
}

fn validate_quantity(quantity: f64) -> AppResult<()> {
    if !quantity.is_finite() {
        return Err(AppError::BadRequest(
            "quantity must be finite (no NaN/Inf)".into(),
        ));
    }
    if quantity <= 0.0 {
        return Err(AppError::BadRequest(format!(
            "quantity {quantity} must be > 0"
        )));
    }
    Ok(())
}

fn require_line_exists(bom_line_id: Uuid, projected: &[BomLine]) -> AppResult<()> {
    if !projected.iter().any(|l| l.id == bom_line_id) {
        return Err(AppError::NotFound(format!(
            "bom_line_id {bom_line_id} not found"
        )));
    }
    Ok(())
}

/// Resolve a `part_id` to a single `bom_line_id`. Returns:
///
/// - `Ok(bom_line_id)` on exactly one match.
/// - `Err(AppError::NotFound(...))` on zero matches.
/// - `Err(AppError::BadRequest(...))` on ≥2 matches, with every matching
///   `bom_line_id` in the message + a `@bom-line:<uuid>` hint so the
///   model can retry with a disambiguating reference.
///
/// Used by the propose-* BOM tool handlers when the model passes
/// `part_id` instead of `bom_line_id` (which it often will). See
/// `docs/CHAT_BOM_CONTROL.md` §Op vocabulary for the load-bearing
/// "part_id-resolves-to-multiple" case.
pub fn resolve_bom_line_by_part_id(projected: &[BomLine], part_id: Uuid) -> AppResult<Uuid> {
    let matches: Vec<Uuid> = projected
        .iter()
        .filter(|l| l.part_id == part_id)
        .map(|l| l.id)
        .collect();
    match matches.len() {
        0 => Err(AppError::NotFound(format!(
            "part_id {part_id} matches no BOM line"
        ))),
        1 => Ok(matches[0]),
        _ => {
            let id_list = matches
                .iter()
                .map(|u| u.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Err(AppError::BadRequest(format!(
                "part_id {part_id} matches multiple BOM lines ({id_list}) — disambiguate with @bom-line:<uuid>"
            )))
        }
    }
}

/// Virtually apply `op` to `projected` so subsequent `validate_op` calls
/// against the same buffer state see the change. Mirrors the Runner's
/// per-op buffer accumulation; the authoritative apply still happens at
/// `store::bom`.
///
/// `AddBomLine` allocates a fresh `Uuid` so a follow-up op in the same
/// buffer can address the new line — that id is **not** the one the real
/// apply will assign, so it is only meaningful within the projected-state
/// scope of a single Runner::run.
pub fn apply_op_to_projected(projected: &mut Vec<BomLine>, op: &BomEditOp) {
    match op {
        BomEditOp::AddBomLine {
            part_id,
            quantity,
            notes,
            ..
        } => {
            let design_id = projected
                .first()
                .map(|l| l.design_id)
                .unwrap_or_else(Uuid::nil);
            let next_sort = projected.iter().map(|l| l.sort_order).max().unwrap_or(0) + 1;
            projected.push(BomLine {
                id: Uuid::new_v4(),
                design_id,
                part_id: *part_id,
                quantity: *quantity,
                sort_order: next_sort,
                notes: notes.clone(),
                updated_at: Utc::now(),
            });
        }
        BomEditOp::RemoveBomLine { bom_line_id, .. } => {
            projected.retain(|l| l.id != *bom_line_id);
        }
        BomEditOp::SetBomQuantity {
            bom_line_id,
            quantity,
            ..
        } => {
            if let Some(line) = projected.iter_mut().find(|l| l.id == *bom_line_id) {
                line.quantity = *quantity;
            }
        }
        BomEditOp::SetBomNotes {
            bom_line_id, notes, ..
        } => {
            if let Some(line) = projected.iter_mut().find(|l| l.id == *bom_line_id) {
                line.notes = notes.clone();
            }
        }
        BomEditOp::SwapBomPart {
            bom_line_id,
            new_part_id,
            ..
        } => {
            if let Some(line) = projected.iter_mut().find(|l| l.id == *bom_line_id) {
                line.part_id = *new_part_id;
            }
        }
        BomEditOp::ReplaceBomLines { lines, .. } => {
            let design_id = projected
                .first()
                .map(|l| l.design_id)
                .unwrap_or_else(Uuid::nil);
            *projected = lines
                .iter()
                .enumerate()
                .map(|(idx, input)| BomLine {
                    id: Uuid::new_v4(),
                    design_id,
                    part_id: input.part_id,
                    quantity: input.quantity,
                    sort_order: if input.sort_order == 0 {
                        idx as i32 + 1
                    } else {
                        input.sort_order
                    },
                    notes: input.notes.clone(),
                    updated_at: Utc::now(),
                })
                .collect();
        }
    }
}

// Silence unused import in the no-test build — `BomLineInput` is only
// referenced inside the test module below.
#[allow(dead_code)]
fn _bom_line_input_typecheck(_: BomLineInput) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::BomLineInput;
    use chrono::TimeZone;

    fn line(part_id: Uuid, quantity: f64) -> BomLine {
        BomLine {
            id: Uuid::new_v4(),
            design_id: Uuid::nil(),
            part_id,
            quantity,
            sort_order: 1,
            notes: None,
            updated_at: Utc.timestamp_opt(0, 0).unwrap(),
        }
    }

    #[test]
    fn validate_add_rejects_non_positive_quantity() {
        let projected: Vec<BomLine> = Vec::new();
        let op = BomEditOp::AddBomLine {
            part_id: Uuid::new_v4(),
            quantity: 0.0,
            notes: None,
            summary: "zero".into(),
        };
        let err = validate_op(&op, &projected).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[test]
    fn validate_set_quantity_rejects_unknown_id() {
        let projected = vec![line(Uuid::new_v4(), 1.0)];
        let op = BomEditOp::SetBomQuantity {
            bom_line_id: Uuid::new_v4(),
            quantity: 3.0,
            summary: "ghost".into(),
        };
        let err = validate_op(&op, &projected).unwrap_err();
        assert!(matches!(err, AppError::NotFound(_)));
    }

    #[test]
    fn validate_set_quantity_rejects_zero_quantity() {
        let l = line(Uuid::new_v4(), 1.0);
        let id = l.id;
        let projected = vec![l];
        let op = BomEditOp::SetBomQuantity {
            bom_line_id: id,
            quantity: 0.0,
            summary: "zero".into(),
        };
        assert!(matches!(
            validate_op(&op, &projected).unwrap_err(),
            AppError::BadRequest(_)
        ));
    }

    #[test]
    fn validate_replace_bom_rejects_zero_quantity_in_lines() {
        let projected: Vec<BomLine> = Vec::new();
        let op = BomEditOp::ReplaceBomLines {
            lines: vec![
                BomLineInput {
                    part_id: Uuid::new_v4(),
                    quantity: 1.0,
                    sort_order: 1,
                    notes: None,
                },
                BomLineInput {
                    part_id: Uuid::new_v4(),
                    quantity: 0.0,
                    sort_order: 2,
                    notes: None,
                },
            ],
            summary: "replace".into(),
        };
        assert!(validate_op(&op, &projected).is_err());
    }

    #[test]
    fn resolve_bom_line_by_part_id_errors_on_missing() {
        let projected: Vec<BomLine> = Vec::new();
        let err = resolve_bom_line_by_part_id(&projected, Uuid::new_v4()).unwrap_err();
        assert!(matches!(err, AppError::NotFound(_)));
    }

    #[test]
    fn resolve_bom_line_by_part_id_errors_on_ambiguity() {
        let part_id = Uuid::new_v4();
        let l1 = line(part_id, 1.0);
        let l2 = line(part_id, 2.0);
        let id1 = l1.id;
        let id2 = l2.id;
        let projected = vec![l1, l2];
        let err = resolve_bom_line_by_part_id(&projected, part_id).unwrap_err();
        match err {
            AppError::BadRequest(msg) => {
                assert!(msg.contains(&id1.to_string()), "msg missing id1: {msg}");
                assert!(msg.contains(&id2.to_string()), "msg missing id2: {msg}");
                assert!(
                    msg.contains("@bom-line:"),
                    "msg missing disambiguation hint: {msg}"
                );
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[test]
    fn resolve_bom_line_by_part_id_returns_the_one_match() {
        let pid = Uuid::new_v4();
        let l = line(pid, 1.0);
        let id = l.id;
        let projected = vec![l];
        assert_eq!(resolve_bom_line_by_part_id(&projected, pid).unwrap(), id);
    }

    #[test]
    fn apply_add_then_validate_set_qty_uses_projected_id() {
        let mut projected: Vec<BomLine> = Vec::new();
        let pid = Uuid::new_v4();
        let add = BomEditOp::AddBomLine {
            part_id: pid,
            quantity: 1.0,
            notes: None,
            summary: "add".into(),
        };
        validate_op(&add, &projected).unwrap();
        apply_op_to_projected(&mut projected, &add);
        let new_id = projected[0].id;
        let set = BomEditOp::SetBomQuantity {
            bom_line_id: new_id,
            quantity: 4.0,
            summary: "qty=4".into(),
        };
        validate_op(&set, &projected).expect("set_quantity sees the freshly-added line");
    }
}
