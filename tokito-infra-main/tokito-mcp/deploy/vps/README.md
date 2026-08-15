# Hosting tokito-mcp on the VPS

Board: **#18 — Host tokito-mcp on VPS + TLS**.

**Status: no domain yet → we serve on the box's bare IP for now.** The
`mcp.tokito.dev` files are kept for the later DNS cutover (see §Later).

The desktop app requires **TLS** for any non-`localhost` MCP URL (tokito
`memory/ai-harness.md` §security baseline — plain `http://` is rejected). So even
on the IP we need a *valid* HTTPS endpoint, not just an open port.

## The box (as surveyed)

- AWS `ap-south-2`, 8 vCPU / 16 GiB, public IP **`<VPS_PUBLIC_IP>`**. Shared host:
  hana-chat (24 ctrs), Supabase, n8n, Hermes, Hytale, mailserver, Portainer.
- Independent compose projects today (`hana-chat-vps`, `supabase`,
  `hytale-server`). We add **`tokito-mcp`**.
- **hana-chat's Caddy owns host :80/:443** and is the sole public TLS edge. Its
  Caddyfile is *inside the release dir* and is overwritten on every deploy — so
  our config must live elsewhere (`/opt/tokito-mcp/...`, a persistent path).
- No host firewall (ufw inactive); ingress = **AWS security group**. Disk is the
  tight resource (~84%) — so we **pull** the image, never build on the box.

## IP cert — fixed 2026-06-23 (durability is on hana-chat's repo)

The box reuses a Let's Encrypt **IP certificate** for `<VPS_PUBLIC_IP>` at
`/opt/hana-chat/shared/letsencrypt/live/<VPS_PUBLIC_IP>/`. It had **lapsed**; our
`:9443` overlay mounts that same cert, so it had to be valid first. Two bugs were
found and fixed on the box:

1. **Renewal cron couldn't exec the script** — it lost its `+x` bit on every
   deploy. Fixed: the cron now calls `sh <script>` (deploy-proof) and `+x` was
   restored.
2. **ACME HTTP-01 challenge was redirected to HTTPS and 404'd** — hana-chat's
   Caddyfile ran its `http→https redir` before the `acme-challenge` handler
   (Caddy orders `redir` ahead of `handle`). Fixed by wrapping the redirect in
   its own `handle{}` so the challenge path is served first.

Result: `https://<VPS_PUBLIC_IP>/` now verifies cleanly and renews nightly.

> **⚠️ Durability is NOT complete.** Fix (2) was applied to *deployed release
> files*, not hana-chat's source repo — the **next hana-chat deploy reverts it**
> and renewal breaks again (LE IP certs are ~7-day). The permanent fix must land
> in the **hana-chat repo** (owner: Afnan):
> 1. `git update-index --chmod=+x infra/deploy/playground/issue-ip-cert.sh`
> 2. wrap the `redir https://{$VPS_PUBLIC_IP}{uri} 308` in a `handle { … }` in
>    `infra/deploy/playground/Caddyfile`.
>
> Backups left on the box: `~/crontab.bak.ip-cert`, `~/Caddyfile.bak*.ip-cert`.

## What we ship

`release.yml` builds + pushes the image to GHCR on a `v*.*.*` tag, with
`symbols.sqlite` baked in. On the box we **pull and run** — no build, no volumes.

```
deploy/vps/
  docker-compose.yml              # base: the tokito-mcp service (pull GHCR)
  docker-compose.generated.yml    # optional: live generated-symbol catalog
  docker-compose.ip-tls.yml       # NOW: tokito Caddy on :9443, reuses box IP cert
  caddy-ip/Caddyfile              #   └ its config (explicit cert, auto_https off)
  docker-compose.cloudflared.yml  # LATER/alt: Cloudflare Tunnel (needs a domain on CF)
  caddy-sites/mcp.tokito.dev.caddy# LATER: site block for hana-chat Caddy (needs DNS)
  .env.example                    # copy → .env on the box
```

Lives on the box at `/opt/tokito-mcp/`.

## Live generated catalog

Tokito Cloud writes published generated revisions to its `tokito_ai-data`
Docker volume. To expose those revisions through MCP without rebuilding the
image, set `TOKITO_GENERATED_DATA_DIR` in `/opt/tokito-mcp/.env` to the
mountpoint reported by:

```bash
docker volume inspect tokito_ai-data --format '{{ .Mountpoint }}'
```

Then include `docker-compose.generated.yml` with every MCP Compose command.
The database is private and MCP opens it read-only; do not publish this path or
the DS-ViRe service through the edge.

---

## Deploy now (bare IP + :9443)

```bash
# on the box
sudo mkdir -p /opt/tokito-mcp && sudo chown ubuntu:ubuntu /opt/tokito-mcp
# copy deploy/vps/* here (rsync from repo)
cd /opt/tokito-mcp
cp .env.example .env && $EDITOR .env          # pin TOKITO_MCP_VERSION to a real tag

docker network create tokito-edge             # idempotent

# The GHCR package is PUBLIC — anonymous pull works, no docker login needed.
# Image is linux/amd64 only; the box is x86_64, so that's fine.
docker compose pull
docker compose up -d                          # base service only
curl -fsS http://127.0.0.1:8090/v1/health     # -> ok   (on-box, no TLS)

# --- IP cert verified valid (2026-06-23); see §"cert" history if it lapses: ---
docker compose -f docker-compose.yml -f docker-compose.ip-tls.yml up -d
# open SG inbound TCP 9443, then from your machine:
curl -fsS https://<VPS_PUBLIC_IP>:9443/v1/health  # -> ok
TOKITO_MCP_URL=https://<VPS_PUBLIC_IP>:9443 ./scripts/smoke.sh
```

Then point the app's `mcp_url` at `https://<VPS_PUBLIC_IP>:9443` (override the
`mcp.tokito.dev` default until DNS exists).

### Why :9443 and a second Caddy?
hana-chat's Caddy holds :443 and its config is wiped each deploy. A small
tokito-owned Caddy on :9443 keeps us standalone, reuses the existing IP cert
read-only, and never competes for :443 or for ACME challenge ports.

---

## Later — cutover to `mcp.tokito.dev`

When a domain exists, drop :9443 and move to one of:

- **Cloudflare Tunnel** (`docker-compose.cloudflared.yml`) — fully standalone,
  no SG/port/`:443` involvement, TLS at CF edge. Needs tokito.dev on Cloudflare.
- **Shared Caddy** (`caddy-sites/mcp.tokito.dev.caddy`) — add the
  `tokito-edge` network + one `import /etc/caddy/sites-enabled/*.caddy` line to
  hana-chat's repo (durable, in-repo), point an A record at `<VPS_PUBLIC_IP>`. Caddy
  auto-issues a real domain cert. Files carry inline instructions.

The app already defaults `mcp_url` to `https://mcp.tokito.dev`, so cutover is a
DNS + config flip with no app change.

## After it's up
- **Auth is an open gap** — the server has none by design. Board **#14 (auth +
  rate limiting + CORS)** is the follow-up; the Caddy configs carry a commented
  bearer-gate as an interim deterrent.
- **Upgrades:** bump `TOKITO_MCP_VERSION`, `docker compose pull && up -d`.

## Open decisions
1. **IP cert:** repair hana-chat's renewal (with Afnan) vs. tokito runs its own.
2. **SG:** who opens inbound TCP 9443 on the security group.
