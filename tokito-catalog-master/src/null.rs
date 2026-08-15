//! `NullCatalog` — an empty [`CatalogGrounding`] backend.
//!
//! This exists for tests and explicit no-network harnesses only. Product
//! runtime constructs an MCP catalog client and fails startup if that client
//! cannot be configured.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use crate::{Backend, CatalogError, CatalogGrounding, LibInfo, ResolvedSymbol, SymbolRef};

/// A catalog that knows nothing: search → `[]`, get_symbol → `None`,
/// list_libraries → `[]`, find_compatible → `[]`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullCatalog;

#[async_trait]
impl CatalogGrounding for NullCatalog {
    async fn search_symbols(
        &self,
        _query: &str,
        _limit: u32,
        _lib_filter: Option<&str>,
    ) -> Result<Vec<SymbolRef>, CatalogError> {
        Ok(vec![])
    }

    async fn get_symbol(
        &self,
        _lib: &str,
        _name: &str,
    ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
        Ok(None)
    }

    async fn list_libraries(&self) -> Result<Vec<LibInfo>, CatalogError> {
        Ok(vec![])
    }

    async fn find_compatible(
        &self,
        _mpn_or_id: &str,
        _criteria: &Value,
    ) -> Result<Vec<SymbolRef>, CatalogError> {
        Ok(vec![])
    }

    async fn resolve_by_mpn(
        &self,
        _manufacturer: &str,
        _mpn: &str,
        _package: &str,
    ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
        Ok(None)
    }

    async fn get_symbol_provenance(
        &self,
        _lib: &str,
        _name: &str,
    ) -> Result<Option<Value>, CatalogError> {
        Ok(None)
    }

    fn backend_kind(&self) -> Backend {
        Backend::Empty
    }
}
