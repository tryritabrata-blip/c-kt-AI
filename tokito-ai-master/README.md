# tokito-ai

Tokito Cloud — hosted LLM gateway for the [Tokito](https://github.com/TokitoAI/tokito) desktop studio.

Provider API keys stay on the server. The desktop points `llm_base_url` at `https://api.tokito.dev/v1` and calls OpenAI-compatible `/v1/chat/completions` and `/v1/responses` without holding upstream credentials.

## Workspace

```
crates/
  api/                 # axum HTTP surface — health + LLM proxy + entitlement/metering wiring
  auth/                # accounts, sessions, JWT
  billing/             # Razorpay subscription billing for the Pro plan
  catalog-ingestion/   # publish generated symbol revisions (/v1/generated/*)
  companion/           # Companion project sync, artifacts, proposal decisions
  dsvire-api/          # authenticated PDF upload and job-control routes
  dsvire-jobs/         # durable DS-ViRe upload/indexing jobs and worker leases
  llm-gateway/         # upstream reverse proxy
  metering/            # usage events, plan entitlements, SSE usage scanner
  symbol-extractor/    # datasheet evidence -> tokito.symbol-spec.v1 (vision)
deploy/          # production compose + Caddy snippet
docs/            # ARCHITECTURE, API, DEPLOYMENT, SYMBOL_PIPELINE
migrations/      # SQL schema for the generated-symbol store
```

The datasheet-to-symbol stages (`symbol-extractor`, `catalog-ingestion`) are
documented in [docs/SYMBOL_PIPELINE.md](docs/SYMBOL_PIPELINE.md).

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
TOKITO_AI_UPSTREAM_API_KEY=<key> cargo run -p tokito-ai-api
curl http://127.0.0.1:8080/v1/health
```

## Environment

| Variable | Default | Purpose |
|----------|---------|---------|
| `TOKITO_AI_ADDR` | `0.0.0.0:8080` | Bind address |
| `TOKITO_AI_UPSTREAM_API_KEY` | _(required)_ | Provider key injected upstream |
| `TOKITO_AI_UPSTREAM_BASE_URL` | `https://api.x.ai/v1` | Upstream OpenAI-compatible base |
| `TOKITO_AI_GATEWAY_API_KEY` | empty | Optional client bearer (unset = open gateway) |
| `TOKITO_AI_CORS_ORIGINS` | empty | Comma-separated browser origins |
| `TOKITO_AI_DATA_DIR` | `data` | Persistent SQLite/blob root, including DS-ViRe jobs/uploads (503s if unwritable) |
| `TOKITO_AI_JWT_SECRET` | empty | HS256 signing secret; unset disables auth (routes 503) |
| `TOKITO_AI_MAILGUN_API_KEY` | empty | Mailgun API key; unset uses the dev log mailer |
| `TOKITO_AI_MAILGUN_DOMAIN` | empty | Mailgun sending domain (e.g. `mg.tokito.dev`) |
| `TOKITO_AI_MAILGUN_BASE_URL` | `https://api.mailgun.net` | Use `https://api.eu.mailgun.net` for EU-region domains |
| `TOKITO_AI_EMAIL_FROM` | `Tokito <login@tokito.dev>` | From address for OTP email |
| `TOKITO_AI_PUBLIC_BASE_URL` | `https://api.tokito.dev` | Base for OAuth `redirect_uri`s |
| `TOKITO_AI_GOOGLE_CLIENT_ID` / `TOKITO_AI_GOOGLE_CLIENT_SECRET` | empty | Google OAuth app credentials (both required to enable Google sign-in) |
| `TOKITO_AI_GITHUB_CLIENT_ID` / `TOKITO_AI_GITHUB_CLIENT_SECRET` | empty | GitHub OAuth app credentials (both required to enable GitHub sign-in) |
| `TOKITO_AI_REQUIRE_AUTH` | `false` in the binary; `true` in production Compose | Requires a valid JWT on proxy routes and refuses production startup when the account backend is unavailable |
| `TOKITO_AI_FREE_MODELS` | empty | Comma-separated model allowlist for the `free` plan (empty = all) |
| `TOKITO_AI_PRO_MODELS` | empty | Comma-separated model allowlist for the `pro` plan (empty = all) |
| `TOKITO_AI_FREE_MONTHLY_TOKENS` | `500000` | Monthly token cap for `free` (`0` = unlimited) |
| `TOKITO_AI_PRO_MONTHLY_TOKENS` | `0` | Monthly token cap for `pro` (`0` = unlimited) |
| `TOKITO_AI_FREE_REQUESTS_PER_WINDOW` | `30` | Durable Free-plan request admissions per rolling window (`0` disables) |
| `TOKITO_AI_PRO_REQUESTS_PER_WINDOW` | `120` | Durable Pro-plan request admissions per rolling window (`0` disables) |
| `TOKITO_AI_REQUEST_WINDOW_SECONDS` | `60` | Rolling request-rate window in seconds |
| `TOKITO_AI_RAZORPAY_KEY_ID` | empty | Razorpay API key id; unset disables billing (routes 503) |
| `TOKITO_AI_RAZORPAY_KEY_SECRET` | empty | Razorpay API key secret |
| `TOKITO_AI_RAZORPAY_PLAN_ID` | empty | Razorpay Plan id for the Pro subscription (created in the Razorpay dashboard) |
| `TOKITO_AI_RAZORPAY_WEBHOOK_SECRET` | empty | Shared secret for verifying `X-Razorpay-Signature` on webhook deliveries |
| `TOKITO_AI_RAZORPAY_BASE_URL` | `https://api.razorpay.com` | Razorpay API base (overridable for tests/fakes) |
| `TOKITO_AI_DSVIRE_URL` | `http://dsvire:8081` in production Compose | Private DS-ViRe service address; clients still use `https://api.tokito.dev` |
| `TOKITO_AI_DSVIRE_SERVICE_TOKEN` | empty | Required service-to-service bearer in production |
| `TOKITO_AI_DSVIRE_MAX_UPLOAD_BYTES` | `26214400` | Per-PDF streaming limit (absolute ceiling 100 MiB) |
| `TOKITO_AI_DSVIRE_MAX_ACTIVE_JOBS` | `5` | Concurrent queued/running jobs allowed per user |
| `TOKITO_AI_DSVIRE_MAX_RETAINED_BYTES` | `262144000` | Retained source-byte quota per user |
| `TOKITO_AI_DSVIRE_ORPHAN_GRACE_SECONDS` | `86400` | Minimum age before startup orphan cleanup |

Aliases: `TOKITO_AI_XAI_API_KEY`, `TOKITO_AI_XAI_BASE_URL`.

Plan entitlements + usage metering on the proxy routes are documented in
[`docs/API.md`](docs/API.md#plans-and-metering). Razorpay subscription billing
is documented in [`docs/API.md`](docs/API.md#billing).

## Docker

```bash
docker build -t tokito-ai .
docker run -p 8080:8080 -e TOKITO_AI_UPSTREAM_API_KEY=<key> tokito-ai
```

Production deploy: [`docs/DEPLOYMENT.md`](docs/DEPLOYMENT.md).

## Status

Health endpoints, the upstream LLM proxy, email+OTP auth, plan entitlements
(model allowlist + monthly token budget), usage metering, and Razorpay
subscription billing are implemented. Production Compose enforces Tokito Cloud
JWT authentication; the binary retains an explicit open mode for local
development. See [`docs/ACCOUNTS_AND_PLANS.md`](docs/ACCOUNTS_AND_PLANS.md).

## License

MIT — see [LICENSE](LICENSE).
