# tokito-catalog

Hosted MCP symbol-catalog client, `CatalogGrounding` trait, KiCad-style symbol format parser, and `convert_symbol` for [Tokito](https://github.com/TokitoAI/tokito).

No egui, database, or desktop UI dependencies.

## Consumers

- `TokitoAI/tokito` — desktop schematic studio (Place panel, canvas rendering, AI harness)
- `TokitoAI/tokito-mcp` — hosted catalog server (separate repo)

## MCP client

The hand-rolled streamable-HTTP client lives in `src/mcp_client.rs`. Production default endpoint: `https://mcp.tokito.dev/mcp` (configured in the app).

See [docs/MCP_CLIENT.md](https://github.com/TokitoAI/tokito/blob/master/docs/MCP_CLIENT.md) in the main app repo for protocol notes and trait surfaces.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## License

MIT — see [LICENSE](LICENSE).
