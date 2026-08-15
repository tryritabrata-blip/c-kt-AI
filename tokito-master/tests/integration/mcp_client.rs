//! Integration test scaffolding for the MCP streamable-HTTP client.
//!
//! The gated integration that hits a real MCP server is a separate slice
//! deliverable. The TODO below records what the eventual test should
//! exercise; the file is registered in the integration harness so
//! adding it later is a one-line `mod` edit.
//!
//! See `docs/MCP_CLIENT.md` §Implementation — slices under epic #68.

// TODO(post-slice-7 follow-up PR):
//   * Spin up a tokito-mcp server (or a minimal in-process mock that
//     speaks the streamable-HTTP wire) on a random localhost port,
//     gated by `TOKITO_RUN_MCP_INTEGRATION=1`.
//   * Build `McpClient` against it, call `initialize` →
//     `tools_list` → `tools_call("search_symbols", ...)`.
//   * Assert malformed MCP configuration fails fast instead of falling
//     back to an empty or local catalog.
//
// The always-on unit tests in [`tokito-catalog`](https://github.com/TokitoAI/tokito-catalog)
// (`src/mcp_client.rs`, `src/remote_store.rs`) cover URL-validation and cache
// behavior without needing network or process orchestration.
