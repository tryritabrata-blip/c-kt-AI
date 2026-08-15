# Production deployment

## Staging promotion gate

Every Cloud release is deployed to the isolated staging namespace before
production. Dispatch `.github/workflows/deploy-staging.yml` with an existing
immutable `vX.Y.Z` release tag. The self-hosted runner installs the manifest
under `/opt/tokito-staging`, keeps independent host-only JWT/service secrets,
uses separate Compose volumes/network, and binds only to `127.0.0.1:18081`.

The workflow pulls the already-published tag (it does not rebuild it), records
the source commit/image/digest, and smokes health, mandatory auth, durable rate
limiting, and the complete Cloud orchestration path: authenticated multipart
upload, leased worker execution, two-pass extractor client, deterministic
publication, Companion projection, Cloud restart/reconciliation, and exact
idempotent replay. It uses a deterministic private-network fixture for the
retrieval and model responses; the real pinned DS-ViRe container remains live
and health-checked alongside it. The fixture is orchestration evidence only—it
is not a retrieval-quality, calibration, or external-provider claim and never
runs in production.

A failed smoke automatically restores and health-checks the last
gate-compatible staging image. Roll back explicitly by dispatching a previous
release only when it satisfies the current smoke contract; older releases that
predate mandatory security gates are intentionally rejected. Persistent staging
volumes are retained so schema/restart behavior is exercised. Production uses
`/opt/tokito`, port 8080, and separate volumes and is not modified by the staging
workflow.

Production targets:

| Service | Public URL | Internal port |
|---------|------------|---------------|
| **tokito-mcp** | `https://mcp.tokito.dev/mcp` | `8090` |
| **tokito-ai** | `https://api.tokito.dev/v1` | `8080` |
| **tokito-dsvire** | private service network only | `8081` |

TLS terminates at the edge reverse proxy (Caddy on the playground VPS, or
Cloudflare Tunnel). Containers bind to loopback only; do not expose `8090` /
`8080` on the public AWS security group.

## Playground VPS layout

On a shared playground host, **tokito-mcp** may already run under `/opt/tokito-mcp`
(its own compose project on the external `tokito-edge` Docker network). Add the
AI gateway beside it:

```text
/opt/tokito-mcp/     # MCP + optional cloudflared (existing)
/opt/tokito/
  compose.ai-only.yml
  .env
```

For a greenfield host, use the full `compose.yml` (MCP + AI + optional tunnel
profile) under `/opt/tokito` instead.

Copy manifests (AI-only sidecar on a host that already runs MCP):

```bash
sudo mkdir -p /opt/tokito
sudo chown "$USER":"$USER" /opt/tokito
cp deploy/production/compose.ai-only.yml /opt/tokito/
cp deploy/production/.env.example /opt/tokito/.env
chmod 600 /opt/tokito/.env
docker network create tokito-edge 2>/dev/null || true
docker compose -f compose.ai-only.yml up -d
```

Set `.env`:

- `TOKITO_MCP_IMAGE` — exact tag, e.g. `ghcr.io/tokitoai/tokito-mcp:v0.1.3`
- `TOKITO_AI_IMAGE` — exact tag, currently `ghcr.io/tokitoai/tokito-ai:v0.9.4` (manifest `sha256:a8f2808c5f9993b2022ed5e57647c6f90beee86cf5d2b1d33d660f8678cb8ad9`)
- `TOKITO_DSVIRE_IMAGE` — exact private retrieval-service tag, currently `ghcr.io/tokitoai/tokito-dsvire:v0.5.0` (manifest `sha256:b462024accf897fb2ef35c1710b42c94896a8a248efb750785323dd78bef0ed1`)
- `TOKITO_DSVIRE_SERVICE_TOKEN` — random service-to-service bearer shared only by AI and DS-ViRe
- `TOKITO_AI_DSVIRE_MAX_UPLOAD_BYTES` — streamed user PDF limit (default 25 MiB; compiled ceiling 100 MiB)
- `TOKITO_AI_DSVIRE_MAX_ACTIVE_JOBS` — per-user queued/running admission cap (default 5)
- `TOKITO_AI_DSVIRE_MAX_RETAINED_BYTES` — per-user retained source quota (default 250 MiB)
- `TOKITO_AI_DSVIRE_ORPHAN_GRACE_SECONDS` — age before startup removes unreferenced/temp uploads (default one day)
- `TOKITO_MCP_ALLOWED_HOSTS` — public Host values accepted by MCP, e.g. `mcp.tokito.dev,api.tokito.dev`
- `TOKITO_AI_UPSTREAM_API_KEY` — xAI (or other provider) key kept on server
- `TOKITO_AI_UPSTREAM_BASE_URL` — default `https://api.x.ai/v1`
- `TOKITO_AI_UPSTREAM_PROVIDER` — optional `openai_compat`, `anthropic`, or `azure` override; otherwise inferred from the base URL
- `TOKITO_AI_DSVIRE_WORKER_ENABLED` — defaults `true` in production Compose. Set `false` only for a controlled credential/provider outage; new uploads then fail before staging with `503 dsvire_worker_unavailable`, while existing job status/list/cancel remain available.
- `TOKITO_AI_EXTRACTOR_API_KEY` — required Anthropic key used by the DS-ViRe worker's two-pass extractor when the worker is enabled (separate from the gateway provider key)
- `TOKITO_DSVIRE_CROP_ROOT` — read-only DS-ViRe pack root; use `/data/dsvire/packs` with the private DS-ViRe Compose stack
- `TOKITO_AI_DSVIRE_WORKERS` / `TOKITO_AI_DSVIRE_LEASE_SECONDS` / `TOKITO_AI_DSVIRE_HEARTBEAT_SECONDS` — bounded in-process worker pool and fencing lease timings (defaults 2 / 120 / 10)
- `TOKITO_AI_DSVIRE_REQUEST_TIMEOUT_SECONDS` / `TOKITO_AI_DSVIRE_RETRY_BASE_SECONDS` / `TOKITO_AI_DSVIRE_RETRY_MAX_SECONDS` — upstream timeout and bounded exponential retry window (defaults 300 / 5 / 300)
- `TOKITO_AI_DSVIRE_RETAIN_SOURCES` — defaults false; set true only for an explicit retention policy, because terminal evidence/audit data does not require retaining user PDFs

The complete source-object ownership, key, authorization, lifecycle,
reconciliation, backup, and single-host durability contract is
[`DSVIRE_SOURCE_STORAGE.md`](DSVIRE_SOURCE_STORAGE.md). Production does not
claim a multi-host or S3-compatible backend.
- `TOKITO_AI_GATEWAY_API_KEY` — optional client bearer; leave empty for open gateway
- `TOKITO_AI_JWT_SECRET` — required to enable auth/billing routes; generate with `openssl rand -hex 32` and keep it stable across deploys (rotating it invalidates every issued JWT)
- `TOKITO_AI_MAILGUN_API_KEY` + `TOKITO_AI_MAILGUN_DOMAIN` + `TOKITO_AI_EMAIL_FROM` — optional; without Mailgun credentials, OTP codes are only written to the container log (fine for smoke-testing, not for real users). Mail goes out over Mailgun's HTTP API — nothing is sent from the VPS itself, so no SMTP ports, static IPs, or IP-reputation setup are needed. One-time Mailgun setup: add a sending domain (e.g. `mg.tokito.dev`), create the SPF/DKIM/CNAME DNS records Mailgun lists in the Cloudflare zone, wait for verification, then set the env vars (EU-region domains also need `TOKITO_AI_MAILGUN_BASE_URL=https://api.eu.mailgun.net`).
- `TOKITO_AI_RAZORPAY_KEY_ID`, `TOKITO_AI_RAZORPAY_KEY_SECRET`, `TOKITO_AI_RAZORPAY_PLAN_ID`, `TOKITO_AI_RAZORPAY_WEBHOOK_SECRET` — required together to enable billing routes; `TOKITO_AI_RAZORPAY_PLAN_ID` is the Pro subscription Plan created in the Razorpay dashboard (not stored in this repo)
- `TOKITO_AI_PUBLIC_BASE_URL` — base used to build OAuth redirect URIs (default `https://api.tokito.dev`); must match what you register with the providers
- `TOKITO_AI_GOOGLE_CLIENT_ID` + `TOKITO_AI_GOOGLE_CLIENT_SECRET` / `TOKITO_AI_GITHUB_CLIENT_ID` + `TOKITO_AI_GITHUB_CLIENT_SECRET` — per-provider OAuth app credentials; each provider is enabled only when both halves (and `TOKITO_AI_JWT_SECRET`) are set (see [OAuth apps](#oauth-apps))
- `TOKITO_AI_REQUIRE_AUTH` — `true` in production; proxy traffic requires a valid Tokito Cloud JWT and startup fails closed if account/metering storage is unavailable

Both `compose.yml` and `compose.ai-only.yml` already pass all of the above
through to the `ai` service and mount the `ai-data` volume at `/data`
(`TOKITO_AI_DATA_DIR=/data`). DS-ViRe is reached by container DNS at
`http://dsvire:8081`; it is deliberately absent from the edge proxy, so desktop
and browser clients continue to use only `https://api.tokito.dev`.

## Razorpay webhook

Once `TOKITO_AI_RAZORPAY_*` is set, configure a webhook in the Razorpay
dashboard (Settings → Webhooks) pointing at:

```
https://api.tokito.dev/v1/billing/webhook
```

Use the same value for the webhook's secret and `TOKITO_AI_RAZORPAY_WEBHOOK_SECRET`
— deliveries are verified via HMAC-SHA256 over the raw body, keyed with that
secret. Subscribe at least to `subscription.activated`, `subscription.charged`,
`subscription.cancelled`, `subscription.completed`, `subscription.expired`,
`subscription.halted`, and `subscription.paused`; unhandled events are
accepted and ignored so subscribing to more than needed is harmless.

## OAuth apps

To enable Google / GitHub sign-in, create an OAuth app per provider and set the
credentials in `.env`. Each provider is independent — configure only the ones
you want. The **authorized redirect URI** must match `TOKITO_AI_PUBLIC_BASE_URL`
exactly (default `https://api.tokito.dev`):

- Google — `https://api.tokito.dev/v1/auth/oauth/google/callback`
- GitHub — `https://api.tokito.dev/v1/auth/oauth/github/callback`

**Google:** Google Cloud Console → APIs & Services → Credentials → *Create OAuth
client ID* → **Web application**. Add the Google redirect URI above under
*Authorized redirect URIs*, configure the OAuth consent screen (the `email`
scope is sufficient), then copy the client id/secret into
`TOKITO_AI_GOOGLE_CLIENT_ID` / `TOKITO_AI_GOOGLE_CLIENT_SECRET`.

**GitHub:** GitHub → Settings → Developer settings → OAuth Apps → *New OAuth
App*. Set the *Authorization callback URL* to the GitHub redirect URI above,
generate a client secret, and copy both into `TOKITO_AI_GITHUB_CLIENT_ID` /
`TOKITO_AI_GITHUB_CLIENT_SECRET`.

See [API.md → OAuth](API.md#oauth-google--github) for the full flow and status
tables.

## Reverse proxy (Caddy)

Add host blocks to the existing Caddy instance on the playground VPS. The
apex and `www` serve the launching-soon landing page + waitlist from the same
`ai` service (`GET /`, `POST /v1/waitlist`):

```caddyfile
tokito.dev {
    reverse_proxy host.docker.internal:8080
}

www.tokito.dev {
    redir https://tokito.dev{uri} permanent
}

mcp.tokito.dev {
    reverse_proxy host.docker.internal:8090
}

api.tokito.dev {
    reverse_proxy host.docker.internal:8080
}
```

This matches [`deploy/production/Caddyfile.snippet`](../deploy/production/Caddyfile.snippet)
— prefer copying from there over hand-editing, so the two don't drift.

Reload Caddy after editing its config. DNS for all four hostnames must
resolve to your VPS (A/AAAA) or through a Cloudflare Tunnel whose origin
targets the same loopback ports. **Do not commit hostnames, IPs, or SSH
details to the repo** — keep those in your password manager or XPipe/infra
vault only.

## Deploy a release

```bash
set -euo pipefail
cd /opt/tokito
docker compose config --quiet
docker compose pull
docker compose up -d --remove-orphans
docker compose ps
```

Wait until both `mcp` and `ai` are `healthy`.

## Post-deploy verification

```bash
curl -fsS https://mcp.tokito.dev/v1/health
TOKITO_MCP_EXPECTED_VERSION=0.1.2 bash scripts/protocol-smoke.sh https://mcp.tokito.dev/mcp

curl -fsS https://api.tokito.dev/v1/health
curl -fsS https://api.tokito.dev/v1/dsvire/health
# Mounted and fail-closed without a user JWT: expect 401 JSON.
test "$(curl -sS -o /tmp/dsvire-jobs.json -w '%{http_code}' https://api.tokito.dev/v1/dsvire/jobs)" = 401
grep -q '"status":"unauthorized"' /tmp/dsvire-jobs.json
```

The AI health endpoint returns JSON: `{"status":"ok","service":"tokito-ai-api","version":"<release>"}`.

Verify the private DS-ViRe boundary from the host without printing the service
token. The first request must be rejected before a body is accepted; the second
must authenticate and reject malformed input safely:

```bash
cd /opt/tokito
compose=(docker compose -f compose.ai-only.yml)
"${compose[@]}" exec -T dsvire python -c \
  'import http.client; c=http.client.HTTPConnection("127.0.0.1",8081); c.request("GET","/v1/ready"); print(c.getresponse().status)'
test "$("${compose[@]}" exec -T dsvire python -c \
  'import http.client; c=http.client.HTTPConnection("127.0.0.1",8081); c.request("POST","/v1/evidence/symbol?manufacturer=Tokito&mpn=SMOKE&package=TEST",body=b"not-a-pdf",headers={"Content-Type":"application/pdf"}); print(c.getresponse().status)' | tr -d '\r')" = 401
test "$("${compose[@]}" exec -T dsvire python -c \
  'import http.client,os; c=http.client.HTTPConnection("127.0.0.1",8081); c.request("POST","/v1/evidence/symbol?manufacturer=Tokito&mpn=SMOKE&package=TEST",body=b"not-a-pdf",headers={"Authorization":"Bearer "+os.environ["DSVIRE_SERVICE_TOKEN"],"Content-Type":"application/pdf"}); print(c.getresponse().status)' | tr -d '\r')" = 422
"${compose[@]}" ps
"${compose[@]}" images dsvire
```

For the full greenfield stack, set `compose=(docker compose -f compose.yml)`.
The deployed evidence-v2 pair is DS-ViRe v0.5.0 plus tokito-ai v0.9.4 at the
digests above. DS-ViRe v0.5.0 uses the pinned PDFium renderer, rejects
parser-repaired or structurally invalid PDFs, and invalidates older retrieval
caches, and adds an authenticated, bounded hybrid query endpoint over`r`ndigest-addressed, exact-model-bound packs. Evidence v2 requires pinout, table, package, and exact-identity
provenance. Heuristic evidence remains ineligible for extractor context or
automated publication; the consumer accepts only calibrated
`evidence_gated_visual` evidence. The retained, production-drilled DS-ViRe
rollback is v0.3.1; keep Cloud on v0.9.4 because the evidence-v2 consumer
contract is backward compatible with that producer.

### Companion sync (`/v1/companion/*`, snapshot v0.3.0+; realtime v0.4.0+)

Enabled when `TOKITO_AI_JWT_SECRET` is set and `TOKITO_AI_DATA_DIR` is writable
(creates `companion.sqlite` + `companion_artifacts/`). If the store cannot
open, routes answer `503 {"status":"companion_unavailable"}` — not bare 404.

```bash
# Unauthenticated → 401 JSON (proves routes are mounted)
curl -sS -o /tmp/c.json -w '%{http_code}\n' https://api.tokito.dev/v1/companion/projects
# expect: 401 and {"status":"unauthorized"}
cat /tmp/c.json
```

With a real account JWT (desktop or Companion OTP):

```bash
curl -fsS -H "Authorization: Bearer $TOKEN" https://api.tokito.dev/v1/companion/projects
# expect: {"projects":[...]}
```
## AWS security group

Open only what the edge needs:

| Port | Protocol | Source | Purpose |
|------|----------|--------|---------|
| 22 | TCP | your admin IP/CIDR | SSH |
| 80 | TCP | `0.0.0.0/0`, `::/0` | HTTP (ACME + redirect) |
| 443 | TCP | `0.0.0.0/0`, `::/0` | HTTPS (Caddy terminates TLS) |

Do **not** expose `8080`, `8090`, `5432`, `6379`, or other internal service
ports publicly. MCP and AI are reached only through the reverse proxy on 443.

## Environment reference

| Variable | Required | Default | Purpose |
|----------|----------|---------|---------|
| `TOKITO_AI_ADDR` | no | `0.0.0.0:8080` | Bind address |
| `TOKITO_AI_UPSTREAM_API_KEY` | **yes** | — | Provider key injected upstream |
| `TOKITO_AI_UPSTREAM_BASE_URL` | no | `https://api.x.ai/v1` | Upstream OpenAI-compatible base |
| `TOKITO_AI_UPSTREAM_PROVIDER` | no | inferred from base URL | `openai_compat`, `anthropic`, or `azure` override |
| `TOKITO_AI_XAI_API_KEY` | alias | — | Legacy alias for upstream key |
| `TOKITO_AI_XAI_BASE_URL` | alias | — | Legacy alias for upstream base |
| `TOKITO_AI_GATEWAY_API_KEY` | no | empty | Optional client bearer |
| `TOKITO_AI_CORS_ORIGINS` | no | empty | Comma-separated browser origins |
| `TOKITO_AI_CONNECT_TIMEOUT_SECS` | no | `15` | Upstream connect timeout |
| `TOKITO_AI_READ_TIMEOUT_SECS` | no | `300` | Upstream read / stream idle timeout |
| `TOKITO_AI_DSVIRE_WORKER_ENABLED` | no | `true` in production Compose | Set `false` only for an administrative outage; uploads return `503 dsvire_worker_unavailable`, while status/list/cancel remain available |
| `TOKITO_AI_EXTRACTOR_API_KEY` | DS-ViRe worker enabled | — | Anthropic key for the two-pass visual extractor; startup remains fail-closed when the worker is enabled |
| `TOKITO_DSVIRE_CROP_ROOT` | no | `/data/dsvire/packs` | Read-only DS-ViRe evidence-pack root in the AI-only stack |
| `TOKITO_AI_DSVIRE_WORKERS` | no | `2` | In-process leased worker count (1–32) |
| `TOKITO_AI_DSVIRE_LEASE_SECONDS` | no | `120` | Worker fencing lease duration |
| `TOKITO_AI_DSVIRE_HEARTBEAT_SECONDS` | no | `10` | Lease renewal and cooperative-cancellation interval; must be shorter than the lease |
| `TOKITO_AI_DSVIRE_REQUEST_TIMEOUT_SECONDS` | no | `300` | DS-ViRe and extractor request timeout |
| `TOKITO_AI_DSVIRE_RETRY_BASE_SECONDS` | no | `5` | Initial transient-failure backoff |
| `TOKITO_AI_DSVIRE_RETRY_MAX_SECONDS` | no | `300` | Maximum transient-failure backoff |
| `TOKITO_AI_DSVIRE_RETAIN_SOURCES` | no | `false` | Retain terminal source PDFs instead of data-minimizing cleanup |
| `TOKITO_AI_DSVIRE_METRICS_TOKEN` | no | empty | Dedicated bearer for the private Prometheus-text metrics endpoint; unset returns 404 |
| `TOKITO_MCP_ALLOWED_HOSTS` | **yes** for full compose | — | Comma-separated public Host values accepted by MCP |
| `TOKITO_AI_DATA_DIR` | no | `data` (`/data` in compose) | Directory for `waitlist.sqlite`, `tokito-ai.sqlite`, `companion.sqlite`, and `companion_artifacts/` |
| `TOKITO_AI_JWT_SECRET` | to enable auth/billing | empty | HS256 signing secret; unset disables auth+billing routes (503) |
| `TOKITO_AI_MAILGUN_API_KEY` | no | empty | Mailgun API key; unset logs OTP codes instead of emailing them |
| `TOKITO_AI_MAILGUN_DOMAIN` | no | empty | Mailgun sending domain (e.g. `mg.tokito.dev`) |
| `TOKITO_AI_MAILGUN_BASE_URL` | no | `https://api.mailgun.net` | `https://api.eu.mailgun.net` for EU-region domains |
| `TOKITO_AI_EMAIL_FROM` | no | `Tokito <login@tokito.dev>` | From address for OTP email |
| `TOKITO_AI_PUBLIC_BASE_URL` | no | `https://api.tokito.dev` | Base for OAuth redirect URIs |
| `TOKITO_AI_GOOGLE_CLIENT_ID` / `TOKITO_AI_GOOGLE_CLIENT_SECRET` | to enable Google | empty | Google OAuth app credentials (both required) |
| `TOKITO_AI_GITHUB_CLIENT_ID` / `TOKITO_AI_GITHUB_CLIENT_SECRET` | to enable GitHub | empty | GitHub OAuth app credentials (both required) |
| `TOKITO_AI_REQUIRE_AUTH` | no | `true` in production Compose | Require a valid Tokito Cloud JWT; use `false` only for an intentionally open local gateway |
| `TOKITO_AI_FREE_MODELS` / `TOKITO_AI_PRO_MODELS` | no | empty (all models) | Per-plan model allowlist |
| `TOKITO_AI_FREE_MONTHLY_TOKENS` | no | `500000` | `0` = unlimited |
| `TOKITO_AI_PRO_MONTHLY_TOKENS` | no | `0` (unlimited) | `0` = unlimited |
| `TOKITO_AI_FREE_REQUESTS_PER_WINDOW` | no | `30` | Durable Free request limit per rolling window; `0` disables |
| `TOKITO_AI_PRO_REQUESTS_PER_WINDOW` | no | `120` | Durable Pro request limit per rolling window; `0` disables |
| `TOKITO_AI_REQUEST_WINDOW_SECONDS` | no | `60` | Rolling rate-limit window in seconds |
| `TOKITO_AI_RAZORPAY_KEY_ID` / `TOKITO_AI_RAZORPAY_KEY_SECRET` | to enable billing | empty | Razorpay API credentials |
| `TOKITO_AI_RAZORPAY_PLAN_ID` | to enable billing | empty | Razorpay Plan id for the Pro subscription (dashboard-managed) |
| `TOKITO_AI_RAZORPAY_WEBHOOK_SECRET` | to enable billing | empty | Verifies `X-Razorpay-Signature` on webhook deliveries |
| `TOKITO_AI_RAZORPAY_BASE_URL` | no | `https://api.razorpay.com` | Overridable for tests/fakes |
| `TOKITO_AI_DSVIRE_URL` | deployment | `http://dsvire:8081` | Private Compose service address; never a desktop/browser URL |
| `TOKITO_AI_DSVIRE_SERVICE_TOKEN` | deployment | — | Private bearer used by Cloud when invoking DS-ViRe |
| `TOKITO_AI_DSVIRE_MAX_UPLOAD_BYTES` | no | `26214400` | Streaming per-PDF limit; hard ceiling 100 MiB |
| `TOKITO_AI_DSVIRE_MAX_ACTIVE_JOBS` | no | `5` | Queued/running jobs admitted per user |
| `TOKITO_AI_DSVIRE_MAX_RETAINED_BYTES` | no | `262144000` | Retained source bytes per user |
| `TOKITO_AI_DSVIRE_ORPHAN_GRACE_SECONDS` | no | `86400` | Minimum age for startup orphan/temp cleanup |
| `RUST_LOG` | no | `tokito_ai_api=info,...` | Tracing filter |

## DS-ViRe operational metrics

Set a dedicated random `TOKITO_AI_DSVIRE_METRICS_TOKEN` (32–512 bytes) only in
the deployment secret store, then scrape `GET /v1/dsvire/metrics` with that
bearer over the private network. Do not reuse a user JWT, gateway bearer, or
DS-ViRe service token. With no metrics token the route returns `404`; a wrong
token returns `401`. The payload contains only bounded global dimensions:
durable job status counts, retry-wait depth, oldest queued age, process-local
worker readiness/count/error gauges, attempt/retry/outcome counters, and
cumulative stage durations/completions.
It never emits tenant, email, project, design, job, MPN, URL, error-code, or
error-detail labels.

Durable queue gauges survive process restarts because they are derived from
SQLite on every scrape. Worker event and stage counters reset when the process
restarts; alerting must use `rate()`/`increase()` semantics that tolerate
counter reset. Initial production signals:

- page when `tokito_dsvire_oldest_queued_age_seconds` exceeds the documented
  job SLO for 10 minutes while `tokito_dsvire_jobs{status="queued"} > 0`;
- warn on sustained retry growth or any failed-outcome increase;
- page when queued work exists but worker readiness reports zero running
  workers;
- investigate stage mean latency as
  `rate(duration_total) / rate(completions_total)`, never by treating the
  cumulative total as a current latency.

This endpoint is the service instrumentation boundary. External Prometheus,
dashboards, alert routing, distributed traces, confidence distributions, and
provider cost accounting remain deployment work and must not be inferred from
the presence of these metrics.

The durable DS-ViRe queue uses SQLite WAL with `synchronous=NORMAL`, a five
second busy timeout, immediate write transactions, and token-fenced leases.
This supports multiple long-lived API/worker connections on one host; it is not
a claim of multi-host storage. Run the manual `DS-ViRe queue capacity
benchmark` workflow after queue/schema/storage changes. Its fixed workload
concurrently attempts 512 jobs against a 256-active-job tenant quota, replays 64
accepted idempotency keys, and drains work through eight independent store
connections. The release-mode JSON must show exactly 256 admissions and 256
quota rejections, 64 existing replays, 256 unique leases/completions, zero
duplicate leases/errors, and no remaining queued/running jobs. Latency and
throughput describe that exact runner and workload only; do not extrapolate a
production SLO without a production-like end-to-end load test.

## Provider-backed DS-ViRe production canary

`deploy/production/dsvire_canary.py` exercises the real authenticated Cloud,
private DS-ViRe service, Anthropic extractor, evidence-policy boundary, source
cleanup, and final worker health. Its manifest is deliberately limited to a
small set of hash-pinned, previously consumed development sources from multiple
vendors and categories. Never add calibration/evaluation sources or use its
result as a retrieval-quality, availability-SLO, or publication claim.

Run it only from the production host with a temporary mode-0700 download cache:

```sh
export TOKITO_AI_JWT_SECRET="$(docker exec tokito-ai-1 printenv TOKITO_AI_JWT_SECRET)"
install -d -m 0700 /opt/tokito-canary-cache
python3 deploy/production/dsvire_canary.py \
  --manifest deploy/production/dsvire_canary_manifest.json \
  --registry /tmp/tokito-dsvire-visual-registry.v1.json \
  --cache /opt/tokito-canary-cache \
  --output /tmp/dsvire-production-canary.json
rm -rf /opt/tokito-canary-cache
unset TOKITO_AI_JWT_SECRET
```

The source-free result may be retained after inspection. It must show only
bounded terminal `succeeded` or policy `abstained` outcomes, zero retained
sources, no missing referenced blobs, a ready worker, and no worker error.
Delete the cache even when the run fails; vendor PDF bytes are not evidence
artifacts.

## Data volume and backup

The `ai-data` Docker volume (mounted at `/data`, i.e. `TOKITO_AI_DATA_DIR`)
holds SQLite databases and companion artifact blobs:

- `waitlist.sqlite` — email capture
- `tokito-ai.sqlite` — accounts, plans, usage events, subscriptions
- `companion.sqlite` + `companion_artifacts/` — Companion mobile review
  snapshots (v0.3.0+)
- `dsvire-jobs.sqlite3` + `dsvire-uploads/` — user datasheet jobs, immutable
  transition audit, and retained source PDFs

SQLite files use WAL mode. Do **not** copy or tar the live volume directly: a
filesystem copy has no cross-file consistency boundary and is easy to restore
without its matching WAL. The production image contains `tokito-ai-backup`,
which uses SQLite's online backup API, rejects symlinks/special files, verifies
referenced Companion and retained DS-ViRe blobs against their database digest,
and emits a versioned gzip archive with a SHA-256 manifest.

### Backup

For a routine online backup, bind a host directory writable by UID 10001 and
run the tool with the same image. The data volume must be mounted read-write
because SQLite may create/update WAL shared-memory bookkeeping even though the
backup tool never mutates application rows or blobs; Docker `:ro` makes a live
WAL database unreadable through SQLite's consistency protocol.

```sh
install -d -m 0700 -o 10001 -g 10001 backups
docker run --rm --user 10001:10001 \
  -v tokito_ai-data:/data -v "$PWD/backups":/backup \
  --entrypoint tokito-ai-backup "$TOKITO_AI_IMAGE" \
  create /data /backup/ai-data-$(date -u +%Y%m%dT%H%M%SZ).tar.gz
```

For a release, migration, or disaster-recovery checkpoint, first stop the API
so databases and artifact trees share one write boundary, then run the same
command and restart the exact image. Online snapshots are valid per SQLite
database, but a database and its blob tree are not one filesystem transaction;
the tool detects referenced missing/mismatched blobs and aborts, while a short
write quiesce guarantees a point-in-time set.

Immediately verify the archived copy outside the application container:

```sh
docker run --rm --user 10001:10001 -v "$PWD/backups":/backup:ro \
  --entrypoint tokito-ai-backup "$TOKITO_AI_IMAGE" \
  verify /backup/<archive>.tar.gz
sha256sum /backup/<archive>.tar.gz > /backup/<archive>.tar.gz.sha256
```

Copy the archive and checksum to encrypted off-host storage with access and
retention controls appropriate for account data and user datasheets. The
archive is integrity-protected, **not encrypted**. Keep at least seven daily
and four weekly verified backups, monitor backup and replication failures, and
rehearse restoration quarterly. The initial single-host objective is RPO 24h
(or the last quiesced checkpoint) and RTO 2h; tighter objectives require
automated scheduling/replication and measured evidence.

### Restore and recovery drill

Restore is offline and never overwrites a directory. Stop the API, retain the
failed volume for rollback, create a fresh volume, then restore into it:

```sh
sha256sum -c /backup/<archive>.tar.gz.sha256
docker run --rm --user 0:0 \
  -v tokito_ai-data-restored:/restore -v "$PWD/backups":/backup:ro \
  --entrypoint tokito-ai-backup "$TOKITO_AI_IMAGE" \
  restore /backup/<archive>.tar.gz /restore/data
docker run --rm --user 0:0 -v tokito_ai-data-restored:/restore \
  --entrypoint chown "$TOKITO_AI_IMAGE" \
  -R 10001:10001 /restore/data
```

Mount `/restore/data` as `/data` in an isolated container using the **same
application image that created the backup**. Require `/v1/health` and
`/v1/dsvire/health` readiness, authenticated Companion bootstrap, a bounded
DS-ViRe job-list read, and one artifact download/digest check before switching
traffic. Record archive checksum, image digest, durations, file/byte counts,
and probe results without customer identifiers or contents. Keep the failed
volume untouched through the observation window; rollback switches the mount
and exact image digest back, never restores over either volume.

There is no separate database service to back up: no Postgres and no external
database.

## Rollback

1. For the production-drilled retrieval rollback, restore `TOKITO_DSVIRE_IMAGE=ghcr.io/tokitoai/tokito-dsvire:v0.3.1` and keep `TOKITO_AI_IMAGE=ghcr.io/tokitoai/tokito-ai:v0.9.4`. For a Cloud rollback, restore a verified backup into a fresh volume and boot the exact image that created it before switching traffic; the v0.8.0-to-v0.9.4 schema migration and v0.8.0 rollback path are separately proven in staging. Never downgrade Cloud in place over a migrated data volume. For a full pre-v2 rollback, restore the older compatible pair and its matching pre-migration data together: DS-ViRe v0.2.0 plus tokito-ai v0.6.1. For other services, restore their previously recorded exact `vX.Y.Z` tags.
2. `docker compose pull && docker compose up -d --remove-orphans`
3. Re-run external health, MCP protocol, and private DS-ViRe boundary smoke tests.

## Auth / plans / billing

Accounts (email + OTP or Google/GitHub OAuth, JWT), plan entitlements, usage
metering, and Razorpay subscription billing are implemented and deployed via the
same `ai` service — see the environment reference above, the Razorpay webhook
section, and the [OAuth apps](#oauth-apps) section.
Production enforces JWT authentication (`TOKITO_AI_REQUIRE_AUTH=true`) and
fails closed if its account/metering backend cannot initialize; see
[ACCOUNTS_AND_PLANS.md](ACCOUNTS_AND_PLANS.md).

## Companion sync

`/v1/companion/*` ships in **v0.3.0+** (same `ai` container). No extra env
vars beyond `TOKITO_AI_JWT_SECRET` + writable `TOKITO_AI_DATA_DIR`. Desktop
**Share to Companion** and the Companion Android APK both require this image
on `api.tokito.dev`.
