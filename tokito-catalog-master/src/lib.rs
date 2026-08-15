//! Tokito symbol catalog — MCP-only client surface for the hosted
//! `tokito-mcp` service plus the `CatalogGrounding` trait that lets the rest
//! of the workspace stay provider-agnostic.
//!
//! See `docs/MCP_CLIENT.md` for the architecture summary, including
//! §Why a separate crate and §Tools vs Resources.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Deterministic `SymbolSpec` → `Symbol` compiler. Public because `tokito-ai`'s
/// ingestion service compiles through it before publishing a revision.
pub mod compiler;
pub mod conversion;
pub mod error;
pub mod mcp_client;
pub mod model;
pub mod null;
/// Frozen wire types for the datasheet-to-symbol pipeline (DS-ViRe evidence →
/// `SymbolSpec` → compiled symbol → published revision). Lives here so
/// `tokito-ai`, `tokito-mcp` and Tokito desktop all share one definition —
/// see `docs/PIPELINE.md`.
pub mod pipeline;
pub mod remote_store;
/// The Tokito symbol file model (`.tokito_sym` parse + write). Pure data, no
/// rendering deps — lives here (the shared crate) so both `native`'s canvas
/// and `convert_symbol` can produce the one canonical `Symbol` type.
pub mod symbol_format;

// Re-export hosted-catalog wire types so consumers can decode MCP responses and
// tests can hand-roll `ResolvedSymbol` rows without depending on server internals.
pub use model::{
    Fill, Graphic, GraphicKind, Justify, LibInfo, Pin, PinElectrical, PinStyle, Point, PropKey,
    PropPlacement, ResolvedSymbol, Stroke, StrokeKind, SymbolBody, SymbolFlags, SymbolRef, Unit,
};

pub use compiler::{compile, CompileError, COMPILER_VERSION, LAYOUT_POLICY_VERSION};
pub use conversion::convert_symbol;
pub use error::CatalogError;
// Pipeline identity + lifecycle types are re-exported because every consumer
// touches them; the schema bodies stay behind `pipeline::` to keep the names
// unambiguous next to the hosted-catalog DTOs above.
pub use mcp_client::{McpAnnotations, McpClient, McpResourceSpec, McpToolSpec};
pub use null::NullCatalog;
pub use pipeline::{
    EvidenceBundle, LibraryId, PartId, PipelineError, Provenance, PublicationStatus,
    SymbolRevisionId, SymbolSpec,
};
pub use remote_store::{RemoteSymbolStore, DEFAULT_CAPACITY};
pub use symbol_format::Symbol;

/// Typed input for tokito-mcp's server-owned procurement-query builder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PartOfferQuery {
    pub symbol_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<String>,
}

/// Decoded procurement hint returned by tokito-mcp.
///
/// This is catalog metadata and search guidance, not live stock or pricing.
/// Unknown fields are rejected so server schema drift cannot silently enter
/// planner or BOM prompts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PartOfferQueryResponse {
    pub symbol_id: String,
    pub value: Option<String>,
    pub package: Option<String>,
    pub market: Option<String>,
    pub procurement_query: String,
    pub exact_mpn: Option<String>,
    pub datasheet: Option<String>,
    pub description: Option<String>,
    pub fp_filters: Option<String>,
    pub footprint: Option<String>,
    pub distributor_domains: Vec<String>,
    pub notes: Vec<String>,
}

/// Unified async catalog surface. The hosted MCP client (`McpClient`) is the
/// production implementation; `NullCatalog` is retained for tests and explicit
/// no-network harnesses. Runtime app state consumes `Arc<dyn CatalogGrounding>`
/// so callers do not depend on transport details.
///
/// `#[async_trait]` keeps the trait `dyn`-compatible. The small box-per-call
/// overhead is dwarfed by hosted catalog I/O.
#[async_trait]
pub trait CatalogGrounding: Send + Sync {
    async fn search_symbols(
        &self,
        query: &str,
        limit: u32,
        lib_filter: Option<&str>,
    ) -> Result<Vec<SymbolRef>, CatalogError>;

    async fn get_symbol(
        &self,
        lib: &str,
        name: &str,
    ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError>;

    async fn list_libraries(&self) -> Result<Vec<LibInfo>, CatalogError>;

    /// Resolve a generated symbol by exact manufacturer + MPN + package identity.
    /// Returns `Ok(None)` when the part is unknown or has no published revision.
    ///
    /// The server-side tool (`tokito-mcp::resolve_by_mpn`) normalizes the
    /// manufacturer before lookup and emits a `{"status": "not_found"}`
    /// sentinel when nothing matches; both shapes map to `Ok(None)` here so
    /// callers can pattern-match once.
    ///
    /// Default: `Unsupported`. `McpClient` and `NullCatalog` override it.
    async fn resolve_by_mpn(
        &self,
        _manufacturer: &str,
        _mpn: &str,
        _package: &str,
    ) -> Result<Option<Arc<ResolvedSymbol>>, CatalogError> {
        Err(CatalogError::Unsupported("resolve_by_mpn".to_string()))
    }

    /// Fetch the DS-ViRe provenance record for a generated symbol
    /// (see docs/CONTRACTS.md §5). Returns `Ok(None)` when the symbol is not
    /// in the generated store or has no published revision.
    ///
    /// Wire shape is intentionally untyped `serde_json::Value` — provenance
    /// carries pipeline versions and evidence IDs that clients render but
    /// don't dispatch on. When Wave A.1 lands, callers may switch to the
    /// typed `tokito_catalog::pipeline` types.
    async fn get_symbol_provenance(
        &self,
        _lib: &str,
        _name: &str,
    ) -> Result<Option<serde_json::Value>, CatalogError> {
        Err(CatalogError::Unsupported(
            "get_symbol_provenance".to_string(),
        ))
    }

    /// Catalog suggestion for drop-in replacements. The hosted MCP backend
    /// owns compatibility logic; `NullCatalog` returns an empty list in tests.
    async fn find_compatible(
        &self,
        mpn_or_id: &str,
        criteria: &serde_json::Value,
    ) -> Result<Vec<SymbolRef>, CatalogError>;

    /// Build a procurement-search hint using server-owned catalog semantics.
    /// Backends without the typed MCP tool report `Unsupported`; callers may
    /// use a conservative transport-unavailable fallback, but must not mirror
    /// tokito-mcp's component classification rules locally.
    async fn part_offer_query(
        &self,
        _query: PartOfferQuery,
    ) -> Result<PartOfferQueryResponse, CatalogError> {
        Err(CatalogError::Unsupported("part_offer_query".to_string()))
    }

    /// Diagnostic — which backend served this call. The agent never sees
    /// this; the chat surface uses it for the collapsed tool-call note
    /// ("Searched parts catalog (remote) → 4 results").
    fn backend_kind(&self) -> Backend;

    /// Generic MCP `tools/call` pass-through. The Runner routes
    /// `ToolKind::Mcp { upstream_name, .. }` calls through this so
    /// future server-advertised tools (beyond the typed surface above)
    /// work without code changes here.
    ///
    /// Backends without an MCP transport (`NullCatalog`) return
    /// `CatalogError::Unsupported(name)`.
    async fn tools_call(
        &self,
        name: &str,
        _args: serde_json::Value,
    ) -> Result<serde_json::Value, CatalogError> {
        Err(CatalogError::Unsupported(name.to_string()))
    }

    /// MCP Resource discovery — the host filters the result by `audience`
    /// + `priority` annotations before attaching anything to the model
    /// context (`docs/AI_ROADMAP.md` §D). Test-only empty backends return an
    /// empty vec rather than an error, so the auto-attachment path degrades to
    /// a no-op silently.
    async fn resources_list(&self) -> Result<Vec<McpResourceSpec>, CatalogError> {
        Ok(Vec::new())
    }

    /// MCP Resource fetch by URI. Returns the raw JSON-RPC `result` envelope
    /// (`{ contents: [{ uri, mimeType, text|blob }] }`). Test-only empty
    /// backends return `CatalogError::Unsupported(uri)`.
    async fn resources_read(&self, uri: &str) -> Result<serde_json::Value, CatalogError> {
        Err(CatalogError::Unsupported(uri.to_string()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Remote,
    Empty,
}
