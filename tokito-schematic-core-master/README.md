# tokito-schematic-core

Pure canonical schematic geometry and topology for [Tokito](https://github.com/TokitoAI/tokito): integer electrical coordinates, stable UUID identity, logical nets, validation, command/undo stack, connectivity snapshots, and orthogonal wire routing.

No egui, database, MCP, or network dependencies.

## Consumers

- `TokitoAI/tokito` — desktop schematic studio (editor + AI apply path)
- Future server-side validators

## Development

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## License

MIT — see [LICENSE](LICENSE).
