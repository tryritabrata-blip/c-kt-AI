//! Bridge between native editor geometry and shared `SchematicDocument`.

use uuid::Uuid;

use crate::editor::{sheets, SchematicEditor};
use tokito::models::{SchematicDocument, DEFAULT_SHEET_ID};

/// Load a persisted document into editor state (active sheet).
///
/// Propagates the canonical-conversion error so the caller can tell the user
/// the design did not open; the editor is left empty in that case, never
/// showing the previously loaded design (tokito#327).
pub fn load_document(editor: &mut SchematicEditor, doc: SchematicDocument) -> Result<(), String> {
    let sheet = if doc.sheets.iter().any(|s| s.id == editor.active_sheet_id) {
        editor.active_sheet_id.clone()
    } else if doc.sheets.iter().any(|s| s.id == DEFAULT_SHEET_ID) {
        DEFAULT_SHEET_ID.to_string()
    } else {
        doc.sheets
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_else(|| editor.active_sheet_id.clone())
    };
    sheets::hydrate_active_sheet(editor, &doc, &sheet)
}

/// Export full document: caller must flush via `sheets::flush_active_sheet` into cached doc.
pub fn export_document(
    editor: &SchematicEditor,
    part_cache: &std::collections::HashMap<Uuid, String>,
    doc: &mut SchematicDocument,
) {
    sheets::flush_active_sheet(editor, doc, part_cache);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_document_falls_back_to_existing_root_sheet() {
        let mut editor = SchematicEditor::default();
        editor.active_sheet_id = "stale-sheet-from-other-design".into();

        load_document(&mut editor, SchematicDocument::empty()).expect("loads");

        assert_eq!(editor.active_sheet_id, DEFAULT_SHEET_ID);
    }
}
