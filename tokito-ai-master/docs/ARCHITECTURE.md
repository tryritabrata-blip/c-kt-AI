# Architecture

Tokito Cloud (`tokito-ai`) is the hosted control plane for the Tokito desktop studio:

- **Accounts** — passwordless email + OTP login, 30-day HS256 session JWT (crate: `tokito-ai-auth`)
- **Plans** — free/pro entitlements (model allowlist + monthly token budget) enforced on the proxy routes, plus Razorpay subscription billing that flips the plan via webhook (crates: `tokito-ai-metering`, `tokito-ai-billing`)
- **LLM gateway** — OpenAI-compatible `/v1/chat/completions` and `/v1/responses` with provider keys on server (`tokito-ai-llm-gateway`)
- **Metering** — durable per-user usage events, summed per calendar month, backing the plan budgets above (`tokito-ai-metering`)

The desktop agent runner stays local for v1.0; it calls the gateway with the user's bearer token. Production Compose enables `TOKITO_AI_REQUIRE_AUTH=true`; the gateway refuses startup when the required JWT/account/metering backend cannot initialize — see [ACCOUNTS_AND_PLANS.md](ACCOUNTS_AND_PLANS.md).

See the platform plan in [tokito/docs/PLATFORM_REORG_PLAN.md](https://github.com/TokitoAI/tokito/blob/master/docs/PLATFORM_REORG_PLAN.md) §4.5.

## Request flow

`tokito-ai-api::gateway` wraps the otherwise-dumb `tokito-ai-llm-gateway`
reverse proxy with account-aware enforcement, so `llm-gateway` itself stays a
reusable proxy with no knowledge of accounts or plans. Per request to
`/v1/chat/completions` or `/v1/responses`:

1. Authenticate the Bearer JWT. Production requires it. An explicitly open
   local-development gateway treats missing/invalid tokens as anonymous.
2. For an authenticated caller, look up their *current* plan from the
   account store (not the JWT's baked-in `plan` claim, so a webhook-driven
   upgrade applies without re-login), then enforce the plan's model
   allowlist and monthly token budget.
3. Forward to the existing proxy handler.
4. Tee the response body through a non-buffering SSE usage scanner — it
   reads usage off the stream as it passes through to the client, and once
   the stream completes, records the caller's real token usage
   fire-and-forget. Non-streaming responses are read directly from the
   JSON `usage` field. Usage capture never delays or fails the client
   response.

## Crate layout

- `tokito-ai-api` serves the landing page, waitlist, health, and mounts the
  auth/billing/gateway routers described above.
- `tokito-ai-auth` — accounts, OTP issuance/verification, JWT signing.
- `tokito-ai-billing` — Razorpay subscription creation, status, and webhook
  handling; shares the auth crate's account store (one SQLite file, one
  `AuthStore`, both `plan` and `subscriptions` columns/tables).
- `tokito-ai-llm-gateway` — the transparent upstream reverse proxy, with no
  account/plan awareness.
- `tokito-ai-metering` — entitlement policy (parsed from env) and the usage
  store/scanner used by `tokito-ai-api::gateway`.

## Target deployment

```
Desktop (tokito-native) ──HTTPS Bearer JWT──▶ tokito-ai-api ──▶ provider APIs
                                             └──▶ SQLite (accounts, subscriptions, usage events)
```

Staging and production deploy notes: [DEPLOYMENT.md](DEPLOYMENT.md).
