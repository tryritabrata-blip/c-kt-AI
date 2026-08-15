//! Tokito symbol library format (`.tokito_sym` S-expressions).

mod lib_file;
mod sexpr;
mod writer;

pub use lib_file::{FillMode, Symbol, SymbolGraphic, SymbolLibFile, SymbolPin, SymbolProperty};
// Consumed by the lib targets (symbol_gen); the app bin only uses the writer.
#[allow(unused_imports)]
pub use sexpr::quote_string;
pub use writer::{symbol_to_library_text, symbol_to_sexpr_block};
// Pin metadata enums (consumed by tests and future ERC plumbing).
#[allow(unused_imports)]
pub use lib_file::{PinElectrical, PinGraphicStyle};
