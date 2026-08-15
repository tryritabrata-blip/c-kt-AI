//! Reviewable schematic / BOM edit operations (Flux-style copilot apply flow).
//!
//! See `docs/CHAT_SCHEMATIC_CONTROL.md` and `docs/CHAT_BOM_CONTROL.md` for the
//! op vocabulary, batch shape, and `base_document_revision` semantics. See
//! `memory/architecture.md` for the KiCad invariants the validators enforce
//! (40-unit grid, 8-state rotation, refdes rename cascade).

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{BomLineInput, Position};

/// 16-byte content hash identifying a schematic or BOM document at a point in
/// time. Computed by [`compute_doc_revision`] (xxhash3-128 with a pinned seed)
/// over a canonical JSON form — stable across processes and across
/// `updated_at` TIMESTAMPTZ collisions.
///
/// See `docs/CHAT_SCHEMATIC_CONTROL.md` §Snapshot + staleness.
pub type DocRevision = [u8; 16];

/// Pinned xxhash3 seed for [`compute_doc_revision`].
///
/// Stable across releases — changing this would invalidate every in-flight
/// `SchematicEditBatch` / `BomEditBatch` `base_document_revision` and is
/// therefore semver-significant. The bytes spell `"tokito_1"` in big-endian
/// ASCII for greppability.
const DOC_REVISION_SEED: u64 = u64::from_be_bytes(*b"tokito_1");

/// xxhash3-128 of a serialised JSON value, using the pinned [`DOC_REVISION_SEED`].
/// The 128-bit digest is returned as 16 bytes (big-endian).
///
/// The caller is responsible for any canonicalisation the document shape
/// requires (schematic sorts instances by `id`, BOM sorts lines by
/// `(sort_order, id)`). Because `serde_json::Map` is backed by `BTreeMap`
/// in our default feature set, top-level object key order is already
/// deterministic — but nested array order is preserved as-is.
pub fn compute_doc_revision(value: &serde_json::Value) -> DocRevision {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let digest = xxhash_rust::xxh3::xxh3_128_with_seed(&bytes, DOC_REVISION_SEED);
    digest.to_be_bytes()
}

/// Provenance for a single proposed edit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EditProvenance {
    ModelInference,
    BomLine {
        part_id: Uuid,
    },
    ResearchArtifact {
        artifact_id: Uuid,
    },
    UserRequest,
    ErcFix {
        code: String,
    },
    /// Chat-driven edit. Records the chat message UUID that triggered the op
    /// so the audit trail can answer "who asked, when, which agent turn
    /// produced it" — see `docs/CHAT_SCHEMATIC_CONTROL.md` §Provenance.
    ChatTurn {
        chat_message_id: Uuid,
    },
}

/// One inspectable schematic change the user can approve or reject.
///
/// Six V2 variants — `MoveInstance`, `RotateInstance`, `DisconnectPin`,
/// `RenameNet`, `RenameInstance`, `SwapPart` — extend the original four;
/// see `docs/CHAT_SCHEMATIC_CONTROL.md` §Op vocabulary. This module holds
/// the variant declarations + summary coverage; per-op validation lives
/// in `services::schematic_validate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SchematicEditOp {
    AddInstance {
        ref_des: String,
        part_id: Option<Uuid>,
        /// Optional library symbol id (for example `Device:R`) selected by
        /// the planner from the Place panel or symbol catalog. This lets chat
        /// additions render through the same symbol art as manual placement.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        symbol_id: Option<String>,
        /// Optional explicit schematic Value field. When absent, native apply
        /// derives the same default value used by the Place panel.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        position: Position,
        rotation: f64,
        summary: String,
    },
    RemoveInstance {
        ref_des: String,
        summary: String,
    },
    ConnectPins {
        net_name: String,
        pins: Vec<(String, String)>,
        summary: String,
    },
    SetInstanceField {
        ref_des: String,
        field: String,
        value: String,
        summary: String,
    },
    /// Relative position delta in world units (same coordinate system as
    /// `AddInstance.position`). Validator rejects NaN/Inf and any
    /// delta that would put the resulting position off the 40-unit grid.
    MoveInstance {
        ref_des: String,
        dx: f64,
        dy: f64,
        summary: String,
    },
    /// Rotation delta. `degrees` must be one of `{0, 90, 180, 270}` — KiCad's
    /// 8-state orientation model in `memory/architecture.md` does not support
    /// arbitrary angles. Validator enforces.
    RotateInstance {
        ref_des: String,
        degrees: i32,
        summary: String,
    },
    /// Remove `(ref_des, pin_name)` from whichever net it currently rides.
    /// `ConnectPins` with an empty `pins` vec reads wrong and won't survive
    /// review — use this op for disconnection.
    DisconnectPin {
        ref_des: String,
        pin_name: String,
        summary: String,
    },
    /// Atomic net rename — cascades across every pin reference.
    RenameNet {
        from: String,
        to: String,
        summary: String,
    },
    /// Refdes rename. **Must** go through `SchematicEditor::rename_symbol` at
    /// apply time so wire anchors resolve correctly (see the connectivity
    /// invariant in `memory/architecture.md`).
    RenameInstance {
        from_ref_des: String,
        to_ref_des: String,
        summary: String,
    },
    /// Swap an instance's catalog reference. Cascades to footprint via the
    /// part's default footprint inside `apply_op`. Validator
    /// confirms `new_part_id ∈ design BOM` and that pin counts match.
    SwapPart {
        ref_des: String,
        new_part_id: Uuid,
        summary: String,
    },
}

impl SchematicEditOp {
    pub fn summary(&self) -> &str {
        match self {
            Self::AddInstance { summary, .. }
            | Self::RemoveInstance { summary, .. }
            | Self::ConnectPins { summary, .. }
            | Self::SetInstanceField { summary, .. }
            | Self::MoveInstance { summary, .. }
            | Self::RotateInstance { summary, .. }
            | Self::DisconnectPin { summary, .. }
            | Self::RenameNet { summary, .. }
            | Self::RenameInstance { summary, .. }
            | Self::SwapPart { summary, .. } => summary,
        }
    }
}

/// Batch returned by generation / suggest endpoints for native review UI.
///
/// `base_document_revision` is the 16-byte content hash of the schematic
/// document at the moment the agent called `commit_batch`. On Apply, if the
/// revision has drifted, the batch is rejected with a chat message ("schematic
/// changed, re-ask") — see `docs/CHAT_SCHEMATIC_CONTROL.md` §Snapshot + staleness.
///
/// `failure_note` is set by the editor agent when `commit_batch` was *forced*
/// (iteration cap hit, or `fixable: false` validation error) rather than
/// chosen — buffers never silently drop on cap. The chat surface renders this
/// as a warning chip on the suggestion card.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SchematicEditBatch {
    pub ops: Vec<SchematicEditOp>,
    /// Per-operation provenance (`ops[i]` → `op_provenance[i]` when present).
    #[serde(default)]
    pub op_provenance: Vec<EditProvenance>,
    /// Batch-level provenance (pipeline / user action).
    #[serde(default)]
    pub provenance: Vec<EditProvenance>,
    /// Content hash of the schematic document at the moment `commit_batch`
    /// fired. Build's nuclear path (`from_replace`) sets `[0u8; 16]` —
    /// the Build pipeline does not yet hash the pre-replace doc (see
    /// `docs/AI_ROADMAP.md` for the follow-up). The all-zero value is
    /// the documented "no revision check" sentinel.
    #[serde(default)]
    pub base_document_revision: DocRevision,
    /// `Some(...)` when the editor was forced to commit (iteration cap or
    /// non-fixable validation error); `None` on the happy path.
    #[serde(default)]
    pub failure_note: Option<String>,
}

impl SchematicEditBatch {
    pub fn provenance_for_op(&self, index: usize) -> EditProvenance {
        self.op_provenance
            .get(index)
            .cloned()
            .or_else(|| self.provenance.first().cloned())
            .unwrap_or(EditProvenance::ModelInference)
    }
}

/// One inspectable BOM change the user can approve or reject.
///
/// Every variant is keyed by `bom_line_id: Uuid` as canonical — *not* by
/// `part_id`. The `bom_lines` table has no `UNIQUE (design_id, part_id)`
/// constraint (one design can carry two lines for the same MPN: variants,
/// DNI/DNP, mounted vs spare). See `docs/CHAT_BOM_CONTROL.md` §Op vocabulary.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BomEditOp {
    /// Add a new BOM line. `bom_line_id` does not exist yet — allocated at
    /// apply time by the store layer.
    AddBomLine {
        part_id: Uuid,
        quantity: f64,
        notes: Option<String>,
        summary: String,
    },
    RemoveBomLine {
        bom_line_id: Uuid,
        summary: String,
    },
    SetBomQuantity {
        bom_line_id: Uuid,
        quantity: f64,
        summary: String,
    },
    SetBomNotes {
        bom_line_id: Uuid,
        notes: Option<String>,
        summary: String,
    },
    SwapBomPart {
        bom_line_id: Uuid,
        new_part_id: Uuid,
        /// `false` → use the catalog's default qty for the new part.
        preserve_quantity: bool,
        summary: String,
    },
    /// Whole-BOM replacement. Used by AI Build's nuclear path; not used by the
    /// chat editor (which composes finer-grained ops).
    ReplaceBomLines {
        lines: Vec<BomLineInput>,
        summary: String,
    },
}

impl BomEditOp {
    pub fn summary(&self) -> &str {
        match self {
            Self::AddBomLine { summary, .. }
            | Self::RemoveBomLine { summary, .. }
            | Self::SetBomQuantity { summary, .. }
            | Self::SetBomNotes { summary, .. }
            | Self::SwapBomPart { summary, .. }
            | Self::ReplaceBomLines { summary, .. } => summary,
        }
    }
}

/// BOM-side mirror of [`SchematicEditBatch`]. See `docs/CHAT_BOM_CONTROL.md`
/// for the snapshot semantics — the schematic and BOM sides use the same
/// `DocRevision` type but each document is versioned independently.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BomEditBatch {
    pub ops: Vec<BomEditOp>,
    /// Per-operation provenance (`ops[i]` → `op_provenance[i]` when present).
    #[serde(default)]
    pub op_provenance: Vec<EditProvenance>,
    /// Batch-level provenance (pipeline / user action).
    #[serde(default)]
    pub provenance: Vec<EditProvenance>,
    pub summary: String,
    /// Content hash of the BOM at the moment `commit_batch` fired.
    /// `[0u8; 16]` is the "no revision check" sentinel (see docs/AI_ROADMAP.md for the
    /// real hash for Build / chat both).
    #[serde(default)]
    pub base_document_revision: DocRevision,
    /// `Some(...)` when the editor was forced to commit.
    #[serde(default)]
    pub failure_note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `compute_doc_revision` is stable across calls on the same input — the
    /// xxhash3 seed is pinned, and `serde_json::to_vec` writes a `Map` in
    /// `BTreeMap` order (the default feature set), so the bytes are
    /// deterministic across processes too.
    #[test]
    fn compute_doc_revision_is_stable_across_processes() {
        let v1 = serde_json::json!({
            "instances": [
                { "id": "11111111-1111-1111-1111-111111111111", "ref_des": "R1" },
                { "id": "22222222-2222-2222-2222-222222222222", "ref_des": "R2" },
            ],
            "nets": [ { "name": "GND" } ],
        });
        let v2 = v1.clone();
        let r1 = compute_doc_revision(&v1);
        let r2 = compute_doc_revision(&v2);
        assert_eq!(r1, r2);

        // Different content → different hash (sanity: not a stuck zero).
        let v3 = serde_json::json!({ "instances": [], "nets": [] });
        let r3 = compute_doc_revision(&v3);
        assert_ne!(r1, r3);
        assert_ne!(r1, [0u8; 16]);
    }

    #[test]
    fn schematic_edit_op_summary_covers_new_variants() {
        // Build one instance of every variant; verify `.summary()` returns
        // the embedded string for each.
        let cases: Vec<(SchematicEditOp, &str)> = vec![
            (
                SchematicEditOp::MoveInstance {
                    ref_des: "U1".into(),
                    dx: 40.0,
                    dy: 0.0,
                    summary: "move".into(),
                },
                "move",
            ),
            (
                SchematicEditOp::RotateInstance {
                    ref_des: "U1".into(),
                    degrees: 90,
                    summary: "rotate".into(),
                },
                "rotate",
            ),
            (
                SchematicEditOp::DisconnectPin {
                    ref_des: "U1".into(),
                    pin_name: "SDA".into(),
                    summary: "disconnect".into(),
                },
                "disconnect",
            ),
            (
                SchematicEditOp::RenameNet {
                    from: "VBUS".into(),
                    to: "VIN".into(),
                    summary: "rename net".into(),
                },
                "rename net",
            ),
            (
                SchematicEditOp::RenameInstance {
                    from_ref_des: "U3".into(),
                    to_ref_des: "U2".into(),
                    summary: "rename instance".into(),
                },
                "rename instance",
            ),
            (
                SchematicEditOp::SwapPart {
                    ref_des: "Q1".into(),
                    new_part_id: Uuid::nil(),
                    summary: "swap part".into(),
                },
                "swap part",
            ),
        ];
        for (op, expected) in cases {
            assert_eq!(op.summary(), expected);
        }
    }

    #[test]
    fn bom_edit_op_summary_covers_all_variants() {
        let cases: Vec<(BomEditOp, &str)> = vec![
            (
                BomEditOp::AddBomLine {
                    part_id: Uuid::nil(),
                    quantity: 1.0,
                    notes: None,
                    summary: "add line".into(),
                },
                "add line",
            ),
            (
                BomEditOp::RemoveBomLine {
                    bom_line_id: Uuid::nil(),
                    summary: "remove line".into(),
                },
                "remove line",
            ),
            (
                BomEditOp::SetBomQuantity {
                    bom_line_id: Uuid::nil(),
                    quantity: 3.0,
                    summary: "set qty".into(),
                },
                "set qty",
            ),
            (
                BomEditOp::SetBomNotes {
                    bom_line_id: Uuid::nil(),
                    notes: Some("DNI".into()),
                    summary: "set notes".into(),
                },
                "set notes",
            ),
            (
                BomEditOp::SwapBomPart {
                    bom_line_id: Uuid::nil(),
                    new_part_id: Uuid::nil(),
                    preserve_quantity: true,
                    summary: "swap part".into(),
                },
                "swap part",
            ),
            (
                BomEditOp::ReplaceBomLines {
                    lines: Vec::new(),
                    summary: "replace".into(),
                },
                "replace",
            ),
        ];
        for (op, expected) in cases {
            assert_eq!(op.summary(), expected);
        }
    }
}
