//! Re-export shim. The symbol file model now lives in the shared
//! `tokito-catalog` crate so `convert_symbol` can produce the one canonical
//! `Symbol` type directly (no render-path bridge). Native keeps referring to
//! it as `crate::symbol_format::*` via this glob.
pub use tokito_catalog::symbol_format::*;
