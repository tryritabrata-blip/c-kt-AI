# Board workflow (GitHub Projects + `gh`)

The project board is the live tracker for everything in motion — roadmap items, features, bugs, tasks. **The board is the roadmap** — there is no separate roadmap file; the `roadmap`-labelled cards are the product horizon.

- **Board:** <https://github.com/orgs/TokitoAI/projects/1> (org `TokitoAI`, project number `1`)
- **Every card is a GitHub issue** in `TokitoAI/tokito`. Nothing is a draft issue — real issues carry labels, comments, and PR links.
- **Who-stamp:** every issue edit and comment is attributed to the GitHub account that made it — Joel is `kakarot-dev`, Afnan is his own account. No manual signing needed.

**Why a Projects board, not a file:** it is the only no-build option that gives a real kanban + a who-stamp + cross-linking to PRs and commits. The tradeoff — it lives outside `git pull` — is accepted; agents reach it through `gh`, not their file context.

**Windows/Codex rule:** use direct `gh` commands from Codex in this checkout. Do not call `scripts/board.sh`; it is a POSIX bash helper and can hang under the Windows PowerShell/Codex process backend.

## Fields

| Field | Values | Meaning |
|---|---|---|
| **Status** | Aim · Next up · In progress · In review · Done | Where the work stands. The board columns. |
| **Owner** | Afnan · Joel · Both · Unassigned | Who is driving the card (distinct from GitHub assignee). |
| **Area** | Schematic & Library · PCB Layout · AI & Automation · Production · Platform | The product's major work areas. |
| **Priority** | P0 · P1 · P2 | P0 = drop-everything. |

**Type is a label, not a field** — `bug`, `feature`, `epic`, `roadmap`, `task`, `chore`. One issue, classified by label, keeps the Issues tab and the board in agreement. `epic` is for a large item that spawns child issues.

## Direct `gh` workflow

Use these from the repo root. Fetch option IDs live before setting board fields because single-select option IDs can drift when the project is edited.

```
# list cards; pipe to jq or ConvertFrom-Json for grouping/filtering
gh project item-list 1 --owner TokitoAI --limit 500 --format json

# create a tracked card
gh issue create --repo TokitoAI/tokito --title "<title>" --body "<body>" --label bug
gh project item-add 1 --owner TokitoAI --url <issue-url> --format json --jq .id

# fetch project/field/option IDs
gh project view 1 --owner TokitoAI --format json --jq .id
gh project field-list 1 --owner TokitoAI --format json

# set one board field
gh project item-edit --id <item-id> --project-id <project-id> \
  --field-id <field-id> --single-select-option-id <option-id>

# note progress
gh issue comment <issue#> --repo TokitoAI/tokito \
  --body "<what changed>`n`n_(update by agent)_"
```

Agents must keep cards in step with reality — see the **The board** section of `AGENTS.md` for when to run the corresponding `gh` command.

## IDs

- IDs — Project: `PVT_kwDOEQxcRM4BYWnU`. Field IDs: Status `PVTSSF_lADOEQxcRM4BYWnUzhTdEZM`, Owner `PVTSSF_lADOEQxcRM4BYWnUzhTdEs4`, Area `PVTSSF_lADOEQxcRM4BYWnUzhTdEtw`, Priority `PVTSSF_lADOEQxcRM4BYWnUzhTdEus`.
- Option IDs drift if options are edited — fetch live: `gh project field-list 1 --owner TokitoAI --format json`.
- `gh project item-edit` sets **one field per call** and needs `--id <item-id> --project-id <id> --field-id <id> --single-select-option-id <id>`. This verbosity is exactly what `board.sh` hides.
- The token needs the `project` scope: `gh auth refresh -s project`. `repo` scope (already present) covers all `gh issue` use.

## One-time web setup

The CLI cannot create board views or workflows — do these once in the browser:

1. **Board view** — open the project → add a view → layout **Board**, group by **Status**. This is the kanban.
2. **Roadmap view** — add a view filtered to `label:roadmap,epic`, grouped by **Area**. This is the roadmap read, kept free of bugs and chores. Optionally add a **Table** view (no filter) for triage.
3. **Workflows** (project → ⋯ → Workflows) — enable so the board self-maintains:
   - *Item added to project* → set **Status** = `Aim`
   - *Item closed* → set **Status** = `Done`
   - *Auto-archive items* → when `Done` and closed
   With these on, agents rarely touch `Status` directly except `In progress` / `In review`.
