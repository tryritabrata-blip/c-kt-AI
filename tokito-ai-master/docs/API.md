# API

Production surface:

| Method | Path | Status |
|--------|------|--------|
| GET | `/` | **Implemented** — launching-soon landing page (static HTML, compiled in) |
| GET | `/health` | **Implemented** — JSON health |
| GET | `/v1/health` | **Implemented** — JSON health |
| POST | `/v1/chat/completions` | **Implemented** — proxied to upstream, with plan entitlements + usage metering |
| POST | `/v1/responses` | **Implemented** — proxied to upstream (SSE when upstream streams), with plan entitlements + usage metering |
| POST | `/v1/waitlist` | **Implemented** — email capture for launch outreach |
| POST | `/v1/auth/otp/request` | **Implemented** — email + OTP: request a sign-in code |
| POST | `/v1/auth/otp/verify` | **Implemented** — verify code, issue JWT |
| GET | `/v1/auth/me` | **Implemented** — current account from bearer JWT |
| GET | `/v1/auth/oauth/{google,github}/start` | **Implemented** — begin OAuth sign-in (redirect to provider) |
| GET | `/v1/auth/oauth/{google,github}/callback` | **Implemented** — provider redirect back; mints a pairing code |
| POST | `/v1/auth/oauth/exchange` | **Implemented** — swap a pairing code for a JWT |
| POST | `/v1/billing/subscription` | **Implemented** — create a Razorpay subscription for the Pro plan |
| GET | `/v1/billing/status` | **Implemented** — current plan + latest subscription |
| POST | `/v1/billing/webhook` | **Implemented** — Razorpay subscription lifecycle events |
| PUT | `/v1/companion/projects/{id}` | **Implemented** — publish/replace companion project snapshot |
| GET | `/v1/companion/projects` | **Implemented** — list caller's synced projects |
| GET | `/v1/companion/projects/{id}` | **Implemented** — project detail + BOM snapshot |
| PUT | `/v1/companion/projects/{id}/artifacts/{name}` | **Implemented** — upload artifact bytes (max 16 MiB) |
| GET | `/v1/companion/projects/{id}/artifacts/{name}` | **Implemented** — download artifact bytes |
| POST | `/v1/companion/projects/{id}/proposals` | **Implemented** — create pending proposal card |
| GET | `/v1/companion/projects/{id}/proposals` | **Implemented** — list proposals (`?status=`) |
| POST | `/v1/companion/projects/{id}/proposals/{pid}/decision` | **Implemented** — approve/reject |
| GET | `/v1/dsvire/health` | **Implemented** — upload/job subsystem readiness and public limits |
| POST | `/v1/dsvire/jobs` | **Implemented** — authenticated bounded multipart PDF upload |
| GET | `/v1/dsvire/jobs` | **Implemented** — owner/project/design-scoped keyset list |
| GET | `/v1/dsvire/jobs/{id}` | **Implemented** — owner-scoped job status |
| POST | `/v1/dsvire/jobs/{id}/cancel` | **Implemented** — idempotent queued/running cancellation |
| DELETE | `/v1/dsvire/jobs/{id}/source` | **Implemented** — release a terminal job's retained source blob |
| POST | `/v1/generated/ingest` | **Implemented** — publish a generated symbol revision from a spec + evidence bundle (max 4 MiB) |
| GET | `/v1/generated/{revision_id}` | **Implemented** — revision manifest + compiled `.tokito_sym` |
| GET | `/v1/usage` | Deferred |

## Health

`GET /v1/health` returns:

```json
{"status":"ok","service":"tokito-ai-api","version":"0.1.0"}
```

## Waitlist

`POST /v1/waitlist` with `{"email":"you@lab.dev"}`. Emails are trimmed,
lowercased, shape-checked, and deduplicated (`INSERT OR IGNORE`), then stored
in `waitlist.sqlite` under `TOKITO_AI_DATA_DIR` (default `data/`; `/data`
volume in production compose).

| Status | Body | Meaning |
|--------|------|---------|
| 200 | `{"status":"ok"}` | Added, or already on the list (not distinguished) |
| 422 | `{"status":"invalid_email"}` | Failed shape validation |
| 503 | `{"status":"waitlist_unavailable"}` | Data dir missing/unwritable — gateway still up |

The landing page at `/` posts here; the form is served same-origin so no CORS
entry is needed. If the page is ever hosted elsewhere, add that origin to
`TOKITO_AI_CORS_ORIGINS`.

## Auth

Passwordless email + one-time-code login. A user requests a 6-digit code,
verifies it, and receives a 30-day HS256 JWT. There are no passwords. Google
and GitHub OAuth are supported as an alternative (see
[OAuth (Google / GitHub)](#oauth-google--github)); both flows converge on the
same account rows and the same JWT. Accounts live in `tokito-ai.sqlite` under
`TOKITO_AI_DATA_DIR` alongside a `plan` column (`free` | `pro`); see
[Plans and metering](#plans-and-metering) for how that plan is enforced on the
proxy routes.

The whole feature is gated on `TOKITO_AI_JWT_SECRET`. If it is unset, every
auth route answers `503 {"status":"auth_unavailable"}` (same graceful
degradation as the waitlist).

Email delivery uses the [Mailgun](https://www.mailgun.com) HTTP API when
`TOKITO_AI_MAILGUN_API_KEY` and `TOKITO_AI_MAILGUN_DOMAIN` are set; otherwise a
dev "log mailer" writes the code
to the tracing log so local flows work without sending real email.

### `POST /v1/auth/otp/request`

Body `{"email":"you@lab.dev"}`. Generates a code, stores its SHA-256 hash with a
10-minute expiry (invalidating any prior unconsumed code), and mails it.

| Status | Body | Meaning |
|--------|------|---------|
| 200 | `{"status":"ok"}` | Code sent (also returned for unknown/invalid emails — no account enumeration) |
| 429 | `{"status":"cooldown"}` | Under the 60s per-email cooldown |
| 429 | `{"status":"rate_limited"}` | More than 5 requests for this email in the last hour |
| 502 | `{"status":"send_failed"}` | A configured mailer failed to deliver (log mailer never fails) |
| 503 | `{"status":"auth_unavailable"}` | `TOKITO_AI_JWT_SECRET` unset |

### `POST /v1/auth/otp/verify`

Body `{"email":"you@lab.dev","code":"123456"}`. On success the code is consumed
(single-use), the user row is upserted (plan `free` if new), and a JWT is
issued.

| Status | Body | Meaning |
|--------|------|---------|
| 200 | `{"token":"…","email":"you@lab.dev","plan":"free"}` | Verified; JWT valid 30 days |
| 401 | `{"status":"invalid_code"}` | Wrong, expired, or already-consumed code |
| 503 | `{"status":"auth_unavailable"}` | `TOKITO_AI_JWT_SECRET` unset |

### `GET /v1/auth/me`

Send `Authorization: Bearer <jwt>`. Validates the signature and expiry and
returns the account.

| Status | Body | Meaning |
|--------|------|---------|
| 200 | `{"email":"you@lab.dev","plan":"free"}` | Token valid |
| 401 | `{"status":"unauthorized"}` | Missing, malformed, or expired token |
| 503 | `{"status":"auth_unavailable"}` | `TOKITO_AI_JWT_SECRET` unset |

The JWT claims are `{sub: email, plan, iat, exp}`, signed HS256 with
`TOKITO_AI_JWT_SECRET`.

## OAuth (Google / GitHub)

An alternative to email + OTP for signing in with a Google or GitHub account.
The desktop app is native (egui), not a browser, so this is a **server-mediated
confidential client**: the gateway holds the client secret and drives the whole
authorization-code exchange, then hands the desktop app a short-lived one-time
**pairing code** (format `XXXX-XXXX`) that it swaps for the same 30-day JWT the
OTP flow issues. The gateway never exposes provider tokens to the client.

Each provider is enabled independently: it needs **both** its client id and
secret **and** `TOKITO_AI_JWT_SECRET`. A provider that is not fully configured
answers `503 {"status":"oauth_unavailable"}` on its routes; OTP is unaffected.

### Flow

1. The desktop app opens the system browser at
   `GET /v1/auth/oauth/{provider}/start`, optionally passing `?port=<loopback>`
   (the local port a tiny embedded listener is bound to). The gateway mints a
   CSRF `state` (32 random bytes, 10-minute single-use), persists it with the
   provider and port, and `302`s to the provider's consent screen.
2. The provider bounces the browser back to
   `GET /v1/auth/oauth/{provider}/callback?code&state`. The gateway consumes the
   `state`, exchanges the `code` server-side for the user's **verified** email,
   upserts the account (plan `free` if new), and mints a pairing code
   (5-minute single-use, SHA-256 hashed at rest).
   - If a `port` was supplied at `/start`, it `302`s to
     `http://127.0.0.1:{port}/oauth/callback?code={pairing}` — the desktop app's
     loopback listener catches it. **(recommended)**
   - Otherwise it renders a small dark-themed page showing the code for the user
     to copy into the app manually. **(fallback)**
3. The desktop app `POST`s the pairing code to `/v1/auth/oauth/exchange` and
   receives the same `{"token","email","plan"}` shape as `/v1/auth/otp/verify`.

### `GET /v1/auth/oauth/google/start`, `GET /v1/auth/oauth/github/start`

Optional query `?port=<u16>` (accepted range `1024..=65535`; anything else is
ignored and treated as absent). Redirects to the provider. Scopes: Google
`openid email` (with `prompt=select_account`); GitHub `user:email`.

| Status | Body | Meaning |
|--------|------|---------|
| 302 | — | `Location` is the provider authorization URL (carries `client_id`, `redirect_uri`, `state`) |
| 503 | `{"status":"oauth_unavailable"}` | This provider is not configured |

### `GET /v1/auth/oauth/google/callback`, `GET /v1/auth/oauth/github/callback`

The browser lands here, so responses are **HTML**, not JSON. Query
`?code&state` on success, or `?error=access_denied` when the user declines.

- Google: exchanges the code at the token endpoint, then reads
  `/v1/userinfo`; requires `email_verified == true`.
- GitHub: exchanges the code, then reads `/user/emails` (User-Agent required),
  and picks the primary+verified address, else the first verified one.

| Status | Response | Meaning |
|--------|----------|---------|
| 302 | redirect to `http://127.0.0.1:{port}/oauth/callback?code=…` | Success, when `port` was supplied at `/start` |
| 200 | HTML page showing the pairing code | Success, no `port` (copy-paste fallback) |
| 400 | HTML error page | Unknown/expired `state`, missing `code`, unverified/absent email, or `?error=` (e.g. `access_denied`) |
| 502 | HTML error page | Provider token/userinfo call failed |
| 503 | `{"status":"oauth_unavailable"}` | This provider is not configured |

### `POST /v1/auth/oauth/exchange`

Body `{"code":"XXXX-XXXX"}`. The code is canonicalized (uppercased, spaces and
hyphens stripped) before lookup, verified unconsumed + unexpired, consumed
single-use, and a JWT is issued. Exchange failures do not reveal whether a code
never existed vs. expired.

| Status | Body | Meaning |
|--------|------|---------|
| 200 | `{"token":"…","email":"you@lab.dev","plan":"free"}` | Verified; JWT valid 30 days (identical to OTP verify) |
| 401 | `{"status":"invalid_code"}` | Unknown, expired, or already-consumed code |
| 503 | `{"status":"oauth_unavailable"}` | OAuth disabled (no provider configured / `TOKITO_AI_JWT_SECRET` unset) |

### Environment

| Variable | Default | Purpose |
|----------|---------|---------|
| `TOKITO_AI_PUBLIC_BASE_URL` | `https://api.tokito.dev` | Base used to build each provider `redirect_uri` |
| `TOKITO_AI_GOOGLE_CLIENT_ID` / `TOKITO_AI_GOOGLE_CLIENT_SECRET` | empty | Google OAuth app credentials (both required to enable Google) |
| `TOKITO_AI_GITHUB_CLIENT_ID` / `TOKITO_AI_GITHUB_CLIENT_SECRET` | empty | GitHub OAuth app credentials (both required to enable GitHub) |
| `TOKITO_AI_GOOGLE_TOKEN_URL` / `TOKITO_AI_GOOGLE_USERINFO_URL` | Google's real endpoints | Overridable for tests/fakes |
| `TOKITO_AI_GITHUB_TOKEN_URL` / `TOKITO_AI_GITHUB_API_URL` | GitHub's real endpoints | Overridable for tests/fakes |

### Provider app setup

Register these **authorized redirect URIs** (they must match
`TOKITO_AI_PUBLIC_BASE_URL` exactly):

- Google — `{PUBLIC_BASE}/v1/auth/oauth/google/callback`
- GitHub — `{PUBLIC_BASE}/v1/auth/oauth/github/callback`

**Google:** Google Cloud Console → APIs & Services → Credentials → *Create
OAuth client ID* → Web application. Add the redirect URI above; configure the
OAuth consent screen with the `email` scope. Copy the client id/secret into the
env vars.

**GitHub:** GitHub → Settings → Developer settings → OAuth Apps → *New OAuth
App*. Set the *Authorization callback URL* to the GitHub redirect URI above.
Copy the client id and a generated client secret into the env vars.

## Plans and metering

The two proxy routes (`POST /v1/chat/completions`, `POST /v1/responses`) enforce
per-plan **model allowlists**, **monthly token budgets**, and durable rolling
request-rate limits, and record actual token usage per authenticated user. Both
usage and request admissions live in the same `tokito-ai.sqlite` used by auth,
so limits survive restarts and coordinate processes sharing the data volume.

The binary supports explicit open development mode, while production Compose
enforces authentication:

| Mode | `TOKITO_AI_REQUIRE_AUTH` | Behaviour |
|------|--------------------------|-----------|
| Open development | unset / `false` | Anonymous requests pass through unmetered (`TOKITO_AI_GATEWAY_API_KEY` still applies). A valid Bearer JWT is metered and enforced; an invalid token is treated as anonymous. |
| Enforced production | `1` / `true` | Every proxy request must carry a valid Bearer JWT (else `401`). Startup fails if the JWT/account/metering backend is unavailable. The account store's current plan selects the allowlist and budget. |

Plan policy comes from the environment (parsed once at startup):

| Plan | Models | Monthly cap |
|------|--------|-------------|
| `free` | `TOKITO_AI_FREE_MODELS` (empty = all) | `TOKITO_AI_FREE_MONTHLY_TOKENS` (default `500000`; `0` = unlimited) |
| `pro` | `TOKITO_AI_PRO_MODELS` (empty = all) | `TOKITO_AI_PRO_MONTHLY_TOKENS` (default `0` = unlimited) |

Request-rate policy defaults to 30 requests per 60 seconds for Free and 120 per
60 seconds for Pro. Configure it with `TOKITO_AI_FREE_REQUESTS_PER_WINDOW`,
`TOKITO_AI_PRO_REQUESTS_PER_WINDOW`, and `TOKITO_AI_REQUEST_WINDOW_SECONDS`.
A plan limit of `0` disables only that plan's request limiter.

An unknown `plan` claim degrades to `free` (fail closed to the stricter tier).

Enforcement errors use OpenAI-style bodies:

| Status | Body `error.code` | Meaning |
|--------|-------------------|---------|
| 401 | `unauthorized` | `require_auth` on and no/invalid Bearer JWT |
| 403 | `model_not_allowed` | The requested `model` is not on the plan's allowlist |
| 429 | `budget_exhausted` | The plan's monthly token budget is already spent |
| 429 | `rate_limited` | The plan's durable rolling request window is full; response includes `Retry-After` |

```json
{"error":{"message":"monthly token budget exhausted","type":"insufficient_quota","code":"budget_exhausted"}}
```

**Usage capture** is best-effort and never delays or fails the client response.
Non-streaming responses are read from `usage` in the JSON body (Chat Completions:
`prompt_tokens`/`completion_tokens`; Responses API: `input_tokens`/`output_tokens`).
Streaming responses are scanned as SSE flows through: the Chat Completions final
usage chunk (present only when the client sends `stream_options.include_usage`)
and the Responses API `response.completed` event. If usage is absent, nothing is
recorded. When production authentication is enabled, failure to open the
account/metering store prevents startup. A runtime rate-admission storage error
fails closed with `429 rate_limited` and `Retry-After: 1` before upstream dispatch.

## Billing

Subscription billing for the Pro plan via [Razorpay](https://razorpay.com), in
subscription mode. The Pro price itself is **not** in this codebase — it lives
in a Razorpay Plan created in the Razorpay dashboard; the service only carries
that Plan's id (`TOKITO_AI_RAZORPAY_PLAN_ID`). International cards require
Razorpay account approval — that's an account-configuration concern, not
something this service can toggle.

All three routes are gated on the Razorpay + JWT env vars being set (see
below). If any is missing, every billing route answers
`503 {"status":"billing_unavailable"}` (same graceful degradation as
auth/waitlist).

Subscriptions are stored in the `subscriptions` table in `tokito-ai.sqlite`
(the same file and struct — `AuthStore` — that owns `users.plan`; see
[`crates/billing/src/lib.rs`](../crates/billing/src/lib.rs) for why one store
rather than a second one over the same file).

### `POST /v1/billing/subscription`

Requires `Authorization: Bearer <jwt>`. Calls Razorpay
`POST /v1/subscriptions` (HTTP basic auth `key_id:key_secret`) with
`{plan_id, total_count: 120, customer_notify: 1, notes: {email}}`, stores the
result as `{email, subscription_id, status: "created"}`, and returns the
checkout URL for the desktop to open in a browser.

| Status | Body | Meaning |
|--------|------|---------|
| 200 | `{"subscription_id":"sub_...","short_url":"https://rzp.io/..."}` | Subscription created; open `short_url` to complete checkout |
| 401 | `{"status":"unauthorized"}` | Missing, malformed, or expired token |
| 502 | `{"status":"provider_error"}` | Razorpay request failed (logged server-side) |
| 503 | `{"status":"billing_unavailable"}` | Razorpay/JWT env vars unset |

### `GET /v1/billing/status`

Requires `Authorization: Bearer <jwt>`.

| Status | Body | Meaning |
|--------|------|---------|
| 200 | `{"email":"...","plan":"free\|pro","subscription_id":"sub_..."\|null,"subscription_status":"activated"\|null}` | Current plan + latest subscription for the caller |
| 401 | `{"status":"unauthorized"}` | Missing, malformed, or expired token |
| 503 | `{"status":"billing_unavailable"}` | Razorpay/JWT env vars unset |

### `POST /v1/billing/webhook`

No `Authorization` header. Configure this URL as a webhook endpoint in the
Razorpay dashboard with the same secret as `TOKITO_AI_RAZORPAY_WEBHOOK_SECRET`.
Every delivery is verified via the `X-Razorpay-Signature` header: hex
HMAC-SHA256 of the **raw** request body, keyed with the webhook secret,
compared in constant time.

| Status | Body | Meaning |
|--------|------|---------|
| 200 | `{"status":"ok"}` | Verified — event handled, unhandled, or for an unresolvable subscription (Razorpay retries on non-2xx, so unknown events must not error) |
| 400 | `{"status":"missing_signature"}` \| `{"status":"invalid_signature"}` \| `{"status":"malformed_body"}` | Signature header absent, verification failed, or body isn't valid JSON |
| 503 | `{"status":"billing_unavailable"}` | Razorpay/JWT env vars unset |

Event → plan mapping:

| Event | Plan set to |
|-------|-------------|
| `subscription.activated` | `pro` |
| `subscription.charged` | `pro` |
| `subscription.cancelled` | `free` |
| `subscription.completed` | `free` |
| `subscription.expired` | `free` |
| `subscription.halted` | `free` |
| `subscription.paused` | `free` |
| anything else | no-op (200, logged) |

The email to update is resolved by looking up `payload.subscription.entity.id`
in the `subscriptions` table; if that subscription is unknown (e.g. the
create call's store write raced the webhook), it falls back to
`payload.subscription.entity.notes.email`. If neither resolves, the event is
logged and answered `200` rather than retried forever. Applying an event is
idempotent — repeated deliveries of the same event just re-write the same
plan and subscription status.

### Fresh plan reads

The proxy routes (`/v1/chat/completions`, `/v1/responses`) look up the
caller's plan from the account store on every request rather than trusting
the JWT's `plan` claim, which is baked in at issue time (30-day TTL). This
means a webhook-driven upgrade or downgrade takes effect on the caller's very
next request — no re-login required.

## Realtime Companion workspace sync

All routes require the same account Bearer JWT used by desktop and Companion.
The initial review-snapshot routes remain available for compatibility; realtime
clients use the following protocol after signing in.

### `POST /v1/companion/devices`

Registers or refreshes a stable client-generated device id:

```json
{"device_id":"uuid","label":"Afnan's phone","platform":"android"}
```

### `GET /v1/companion/bootstrap?project_id=<optional>`

Returns `{cursor,resources}`. Each resource is a complete materialized value
identified by `(project_id, design_id, resource)` and carries its optimistic
`version`. Bootstrap is taken while holding the store lock, so the cursor and
resource set describe one consistent point in the journal.

Resource names are `project`, `design`, `schematic`, `bom`, `chat`, and
`suggestions`. Project resources have no `design_id`; every other resource is
design-scoped. Deletion is represented by a versioned tombstone payload.

### `POST /v1/companion/commands`

```json
{
  "device_id":"uuid",
  "command_id":"uuid",
  "project_id":"uuid",
  "design_id":"uuid",
  "resource":"bom",
  "base_version":4,
  "payload":{"lines":[]}
}
```

The registered device, materialized resource update, and journal append are one
SQLite transaction. Retrying the same `(device_id,command_id)` returns the
original event without writing again. A stale `base_version` returns `409` with
`current_version` and `current_payload`; clients must merge or surface the
conflict rather than silently overwriting. Payloads are capped at 2 MiB.

### `GET /v1/companion/events?cursor=<seq>&project_id=<optional>`

An authenticated `text/event-stream`. The server replays persisted events
strictly after `cursor` (or `Last-Event-ID`, whichever is greater), then switches
to live delivery. Events use their journal sequence as SSE `id`, event name
`sync`, and the complete materialized resource as JSON data. A 15-second
heartbeat keeps proxies from considering an idle subscription dead. Lagged
in-memory subscribers recover from SQLite using their last delivered sequence.

## DS-ViRe uploads and jobs

These routes are the public Tokito Cloud boundary for datasheet ingestion.
Clients never call the private DS-ViRe container or receive a server filesystem
path. All job routes require `Authorization: Bearer <jwt>` and derive ownership
from the signed `sub` claim.

### `POST /v1/dsvire/jobs`

Send `multipart/form-data` with a unique `Idempotency-Key` header and these
parts: `project_id`, `design_id`, `manufacturer`, `mpn`, `package`, optional
`datasheet_url`, and one `datasheet` file. The service streams the file to a
server-generated temporary path, enforces the configured byte limit, checks the
PDF header/footer, hashes SHA-256, syncs and atomically renames it, then enqueues
the durable job. It never trusts the uploaded filename or a client path.

The same key and semantic payload returns the existing job (`200`); reusing a
key with different identity or PDF bytes returns `409`. Duplicate, rejected,
and quota-exceeding attempts clean their newly written object. Startup
reconciliation age-gates removal of crash-window temporary/orphan objects.

| Status | Body `status` | Meaning |
|---|---|---|
| 201 | job object | Newly queued |
| 200 | job object | Exact idempotent replay |
| 400 | `invalid_multipart`, `missing_field`, `duplicate_field`, `unknown_field`, `invalid_idempotency_key`, or `invalid_request` | Malformed request |
| 401 | `unauthorized` | Missing, malformed, or expired JWT |
| 409 | `idempotency_conflict` | Key was used for a different request |
| 413 | `upload_too_large` | Configured or absolute upload limit exceeded |
| 415 | `not_pdf` | Media type or PDF structure check failed |
| 429 | `active_job_quota_exceeded` or `retained_byte_quota_exceeded` | Per-user admission quota exceeded |
| 503 | `dsvire_upload_unavailable` | JWT/store/blob initialization unavailable |
| 503 | `dsvire_worker_unavailable` | Worker is disabled, starting, or unhealthy; no upload bytes are staged and the caller may retry later |

Job JSON intentionally omits owner email, blob path, and idempotency key. It
includes identity, source digest/size, state/stage, attempts, cancellation,
evidence/revision/error fields, timestamps, and `source_retained`.

### Status, list, cancellation, and source release

- `GET /v1/dsvire/jobs/{id}` returns the caller's job or `404`; another user's
  valid id is also `404` to prevent tenant enumeration.
- `GET /v1/dsvire/jobs?project_id=&design_id=&limit=&cursor=` returns at most
  100 jobs. `cursor` is an opaque stable keyset cursor; malformed values return
  `400 {"status":"invalid_cursor"}`.
- `POST /v1/dsvire/jobs/{id}/cancel` immediately cancels queued work and
  requests cooperative cancellation for a running lease. Cancelling queued
  work also releases its source bytes.
- `DELETE /v1/dsvire/jobs/{id}/source` releases a terminal job's source object
  while retaining job/evidence/audit history. Releasing active work returns
  `409 {"status":"job_conflict"}` and repeated release is idempotent.

`GET /v1/dsvire/health` needs no token and exposes readiness, worker counts, and
numeric public limits, never secrets, paths, or upstream error text. It returns
`503`/`degraded` if referenced blobs are missing or the configured worker pool
is not running. The gateway's global health remains independent.

`GET /v1/dsvire/metrics` is an opt-in Prometheus-text operations surface. It
returns `404` unless `TOKITO_AI_DSVIRE_METRICS_TOKEN` is configured and requires
that dedicated bearer when enabled. It exports only bounded global queue,
worker readiness/count/error gauges, and process counters; it never exposes
owner, project, design, job, part, URL, source, or error dimensions. See
[DEPLOYMENT.md](DEPLOYMENT.md) for scrape, restart, and alert semantics.

Processing is at least once, not falsely advertised as distributed exactly
once. SQLite `BEGIN IMMEDIATE` claims and lease tokens fence concurrent workers
on the supported single-host persistent WAL volume. The in-process pool renews
leases during retrieval, extraction, and publication; observes cancellation;
retries bounded transient failures with exponential backoff; and publishes by
the immutable source/pipeline identity. Terminal jobs retain evidence and audit
history while releasing their source PDF by default.

## Generated symbols

Publication surface for the datasheet-to-symbol pipeline. Both routes require a
Tokito Cloud JWT and answer `503 {"status":"ingestion_unavailable"}` when
`TOKITO_AI_JWT_SECRET` is unset or `generated.sqlite` cannot be opened under
`TOKITO_AI_DATA_DIR`. Full stage documentation: [SYMBOL_PIPELINE.md](SYMBOL_PIPELINE.md).

### `POST /v1/generated/ingest`

Body is `{"spec": <tokito.symbol-spec.v1>, "evidence": <dsvire.symbol-evidence.v2>}`
(max 4 MiB, unknown fields rejected). The service validates the evidence, then
the spec against that evidence, compiles the symbol deterministically, and stores
the revision immutably under its content hash.

| Status | Body | Meaning |
|---|---|---|
| 201 | `{"revision_id","status","content_hash","created":true,"lib","name","pin_count","provenance"}` | Published |
| 200 | same shape with `"created": false` | Idempotency hit on the `(source_hash, extractor_version, compiler_version)` triple |
| 401 | `{"status":"unauthorized"}` | Missing or invalid bearer JWT |
| 409 | `{"status":"determinism_conflict","revision_id","existing_revision_id"}` | That triple already published different bytes |
| 422 | `{"status":"evidence_rejected"\|"spec_invalid"\|"extraction_abstained"\|"reconciliation_failed"\|"compiler_failed"\|"multi_unit_unsupported", …}` | Domain rejection; the attempt is audited |
| 429 | `{"status":"rate_limited","retry_after_seconds"}` | Per-subject publish limit |

### `GET /v1/generated/{revision_id}`

| Status | Body | Meaning |
|---|---|---|
| 200 | manifest — identity, library id, pin count, provenance, and `symbol_tokito_sym` | Found |
| 404 | `{"status":"not_found"}` | No such revision |

## Errors

Upstream and gateway failures return OpenAI-style bodies:

```json
{"error":{"message":"...","type":"api_error","code":null}}
```

Unauthorized clients (when `TOKITO_AI_GATEWAY_API_KEY` is set) return `401` with `type: invalid_request_error`.

## Client configuration

Point the Tokito desktop `llm_base_url` at `https://api.tokito.dev/v1`. When the gateway key is unset, the desktop may send any bearer (or none); the server replaces upstream auth with `TOKITO_AI_UPSTREAM_API_KEY`.
