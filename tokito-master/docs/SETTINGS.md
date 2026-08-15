# Settings reference

Primary configuration lives at **`%LOCALAPPDATA%\tokito\settings.toml`** on
Windows. The Studio > Settings modal only exposes product-level preferences.

On first launch, Tokito may import a legacy **`.env`** file beside the
executable or in the working directory into `settings.toml` once.

## Visible Settings

These are the sections users can edit from Studio > Settings:

- **General**: theme and export behavior.
- **Account**: Tokito Cloud sign-in.
- **Editor**: ERC strictness, BOM automation, and editor tools.
- **Database**: local database status and maintenance.

Remote engineering orchestration, catalog grounding, and service endpoints are
internal Tokito plumbing. Compatibility keys may still exist in
`settings.toml`, but they are not product-facing settings and should not be
surfaced in the app. The Account section is the one exception to "no
provider knobs in the UI" — Tokito Cloud sign-in is a product auth feature,
not a raw provider setting.

## General

| Key | Description |
|-----|-------------|
| `theme` | `light`, `dark`, or `system` (default `system`) |
| `default_export_format` | `pdf`, `svg`, or `bundle` |
| `export_open_after_save` | Open export after save |
| `export_reveal_in_folder` | Reveal export in folder |

## Account

Sign in to Tokito Cloud from Studio > Settings > Account:

- **Sign in**: email one-time code (`otp/request` + `otp/verify`), or
  Google/GitHub OAuth (server-mediated pairing code caught on a local
  loopback listener, then exchanged for a session).
- Signed-in state shows the account email and a plan chip (`free`/`pro`),
  refreshed opportunistically from the server at app start.
- **Sign out** clears the session immediately.

**What a cloud session changes:** the app **always** routes the LLM through
the tokito-ai gateway at `api.tokito.dev/v1` (or `TOKITO_CLOUD_BASE_URL` in
dev), which is OpenAI chat-completions shaped and does all upstream provider
translation server-side. When signed in, the session JWT authenticates the
gateway; when signed out, the app still calls the gateway unauthenticated (the
gateway does not require auth yet). There is **no** bring-your-own-provider
selection or per-provider key anymore. A developer may point the app at a
local gateway by setting `llm_base_url`/`llm_api_key` (or
`TOKITO_LLM_BASE_URL`/`TOKITO_LLM_API_KEY`), which override the hosted gateway
base URL and bearer respectively.

**Where the session is stored:** the 30-day JWT is stored in the operating
system keychain under Tokito's `cloud_session_token` entry. Email, plan, and
the optional `base_url` override remain in `settings.toml` under `[cloud]`.
Older settings containing a plaintext `cloud_token` are migrated with
write-before-delete ordering: Tokito removes the file copy only after the
keychain accepts it. If the keychain is unavailable, the old file is left
untouched and Tokito reports the error instead of discarding the session.

## Editor

| Key | Description |
|-----|-------------|
| `erc_strict_mode` | Treat ERC warnings as blocking |
| `enable_bus_tool` | Show the bus tool in the schematic toolbar |
| `auto_add_placed_parts_to_bom` | Update the BOM when adding components |

## Database

| Key | Description |
|-----|-------------|
| `embedded_port` | Embedded Postgres port (default `15432`) |
| `pg_embed_version` | `16`, `17`, or `18` |
| `max_connections` | Connection pool size |
| `data_dir` | Custom cluster path (empty = default) |

## Process Environment

Legacy `TOKITO_*` variables may still fill empty internal fields for migration,
CI, and developer builds. They do not add new visible settings or disable
Tokito's built-in services.
