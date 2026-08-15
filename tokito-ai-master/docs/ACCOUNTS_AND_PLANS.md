# Accounts and plans

Server-enforced plan entitlements now ship in `tokito-ai`: no customer
provider API keys live in the desktop installer, and usage against the
shared upstream key is metered and capped per account.

## Auth

Email + one-time-code (OTP) and Google/GitHub OAuth are both live — no
passwords. OTP: a user requests a 6-digit code by email, verifies it, and
gets back a 30-day HS256 JWT. OAuth: a server-mediated flow (the gateway
holds the provider client secret and drives the exchange; the desktop app is
native, not a browser) that hands the desktop a one-time pairing code to
swap for the same JWT. Both flows converge on the same account rows. Accounts
and JWT issuance live in `tokito-ai-auth`, backed by `tokito-ai.sqlite` under
`TOKITO_AI_DATA_DIR`. Full endpoint contracts: [API.md → Auth](API.md#auth),
[API.md → OAuth (Google / GitHub)](API.md#oauth-google--github).

The desktop login flow (the client half of both OTP and OAuth) shipped
2026-07-17 (`tokito` PR #270).

## Plans

Two plans, stored as a `plan` column (`free` | `pro`) on the account row:

| Plan | Model access | Monthly token budget |
|------|---------------|----------------------|
| `free` | `TOKITO_AI_FREE_MODELS` allowlist (empty = all) | `TOKITO_AI_FREE_MONTHLY_TOKENS`, default `500000` (`0` = unlimited) |
| `pro` | `TOKITO_AI_PRO_MODELS` allowlist (empty = all) | `TOKITO_AI_PRO_MONTHLY_TOKENS`, default `0` = unlimited |

Entitlements are enforced by `tokito-ai-metering` on the two proxy routes
(`POST /v1/chat/completions`, `POST /v1/responses`): a disallowed model gets
`403`, an exhausted budget gets `429`. Real token usage from the upstream
response (JSON `usage` for non-streaming, an SSE tee for streaming) is
recorded per user and summed per calendar month (UTC). Full detail:
[API.md → Plans and metering](API.md#plans-and-metering).

Each authenticated request is also admitted atomically into a durable rolling
window before upstream dispatch (Free: 30/minute; Pro: 120/minute by default).
The shared SQLite policy survives restarts and coordinates replicas using the
same data volume; rejected requests return `429` with `Retry-After`.

Production Compose sets `TOKITO_AI_REQUIRE_AUTH=true`, making a valid JWT
mandatory on both proxy routes. Enforced mode fails closed: the service refuses
to start if the JWT/account/metering backend cannot initialize. The binary's
default remains `false` solely for intentionally open local development.

## Billing

Pro is a paid subscription via [Razorpay](https://razorpay.com), in
subscription mode. The integration is built: `POST /v1/billing/subscription`
(create), `GET /v1/billing/status` (read), and `POST /v1/billing/webhook`
(the full lifecycle — activated/charged/cancelled/completed/expired/halted/
paused, mapped to the account's `plan` column) are all implemented and
tested. See [API.md → Billing](API.md#billing) for endpoint contracts.

It is **not live**, blocked on three things outside this codebase:

- Razorpay account recovery.
- Activating the Subscriptions product on that Razorpay account.
- A finalized Pro price point — the price is a Plan configured directly in
  the Razorpay dashboard (INR), not in this codebase; `tokito-ai-billing`
  only holds that Plan's id (`TOKITO_AI_RAZORPAY_PLAN_ID`).

## Open decisions

- Razorpay account recovery + Subscriptions product activation — blocking
  billing from going live at all.
- Pro price point (INR, set in the Razorpay dashboard) — not finalized.
