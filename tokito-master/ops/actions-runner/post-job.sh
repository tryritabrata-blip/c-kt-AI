#!/usr/bin/env bash
set -euo pipefail

runner_root="${RUNNER_ROOT:-/opt/actions-runner}"
work_root="${RUNNER_WORK_ROOT:-$runner_root/_work}"

# Remove large, reproducible build products only from checked-out repository
# workspaces. Runner-owned directories such as _tool and _actions contain
# action runtimes (including npm itself) and must survive between jobs.
if [[ -d "$work_root" ]]; then
  for repo_slot in "$work_root"/*; do
    [[ -d "$repo_slot" ]] || continue
    [[ "$(basename "$repo_slot")" != _* ]] || continue
    for workspace in "$repo_slot"/*; do
      [[ -d "$workspace" ]] || continue
      find "$workspace" -type d \
        \( -name target -o -name node_modules -o -name .gradle -o -name build \) \
        -prune -exec rm -rf -- {} +
    done
  done
  if [[ -d "$work_root/_temp" ]]; then
    find "$work_root/_temp" -mindepth 1 -maxdepth 1 -exec rm -rf -- {} + 2>/dev/null || true
  fi
fi

find "$runner_root/_diag" -type f -mtime +14 -delete 2>/dev/null || true

# Private dependency authorization uses a per-job x-access-token URL rewrite.
# Never retain that secret-bearing global Git configuration between jobs.
if [[ "${RUNNER_SKIP_GIT_CREDENTIAL_CLEANUP:-0}" != "1" ]]; then
  while IFS= read -r key; do
    section="${key%.insteadof}"
    git config --global --remove-section "$section" 2>/dev/null || true
  done < <(git config --global --name-only --get-regexp '^url\..*\.insteadof$' 2>/dev/null || true)
fi
