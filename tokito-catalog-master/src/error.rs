#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    /// MCP wire / transport / setup failure.
    #[error("network: {0}")]
    Network(String),
    /// JSON-RPC `error` envelope from the MCP server.
    #[error("MCP server error {code}: {message}")]
    Server { code: i64, message: String },
    /// Malformed remote response.
    #[error("MCP protocol: {0}")]
    Protocol(String),
    /// Invalid client configuration (e.g. non-https URL).
    #[error("MCP config: {0}")]
    Config(String),
    /// Server did not advertise the requested tool in `tools/list`.
    #[error("MCP server does not expose tool {0:?}")]
    Unsupported(String),
}
