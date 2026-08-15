# tokito-infra (private)

Private home for tokito deployment/infrastructure config that should not live in
the public code repos. Kept out of `TokitoAI/tokito` and `TokitoAI/tokito-mcp`
(both public).

## Contents
- `tokito-mcp/deploy/vps/` — VPS deployment for the tokito-mcp catalog server
  (standalone compose, bare-IP TLS on :9443 via a tokito-owned Caddy, GHCR pull).
  See its `README.md` for the runbook.
- `observability/deploy/vps/` — loopback-only Prometheus + Grafana for bounded
  Tokito Cloud/DS-ViRe operational metrics. See its `README.md` for the runbook.
- `recovery/deploy/vps/` — verified, encrypted Tokito Cloud recovery points with
  a daily systemd timer, retention, status, and an isolated recovery drill.

## Conventions
- **No secrets, no IPs in git.** Real values live in `.env` on the box (git-ignored
  here) and in operator notes. Configs parameterize via env (e.g. `VPS_PUBLIC_IP`).
