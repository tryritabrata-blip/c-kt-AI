Production manifests live in `deploy/production/`:

- `compose.yml` — `tokito-mcp` + `tokito-ai` on loopback ports (greenfield)
- `compose.ai-only.yml` — AI gateway sidecar when MCP already runs elsewhere
- `.env.example` — required image tags and upstream API key
- `Caddyfile.snippet` — reverse-proxy host blocks (merge into on-box Caddy)

Runbook: [`docs/DEPLOYMENT.md`](../docs/DEPLOYMENT.md). Hostnames, IPs, and SSH
credentials stay out of git — use XPipe / your infra vault.
