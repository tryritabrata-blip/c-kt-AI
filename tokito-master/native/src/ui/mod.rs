//! Editor-local UI helpers that aren't in `tokito_ui`.
//!
//! The design system (tokens, typography, primitives, table, toast) now lives
//! in the shared `tokito_ui` crate. The only thing still local here is the
//! icon font binding (`icons`), which loads Phosphor at app startup and
//! exposes glyph constants the editor pages reference by name.
pub mod icons;
