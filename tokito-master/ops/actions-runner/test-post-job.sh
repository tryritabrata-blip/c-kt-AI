#!/usr/bin/env bash
set -euo pipefail

root="$(mktemp -d)"
trap 'rm -rf -- "$root"' EXIT

work="$root/_work"
mkdir -p \
  "$work/_tool/node/22/x64/lib/node_modules/npm" \
  "$work/_actions/actions/setup-node/v4/node_modules/action-runtime" \
  "$work/example/example/node_modules/app-dependency" \
  "$work/example/example/target/debug" \
  "$work/example/example/.gradle/cache" \
  "$work/example/example/android/build/output" \
  "$work/_temp/job"

touch \
  "$work/_tool/node/22/x64/lib/node_modules/npm/sentinel" \
  "$work/_actions/actions/setup-node/v4/node_modules/action-runtime/sentinel"

RUNNER_ROOT="$root" \
RUNNER_WORK_ROOT="$work" \
RUNNER_SKIP_GIT_CREDENTIAL_CLEANUP=1 \
  bash "$(dirname "$0")/post-job.sh"

test -f "$work/_tool/node/22/x64/lib/node_modules/npm/sentinel"
test -f "$work/_actions/actions/setup-node/v4/node_modules/action-runtime/sentinel"
test ! -e "$work/example/example/node_modules"
test ! -e "$work/example/example/target"
test ! -e "$work/example/example/.gradle"
test ! -e "$work/example/example/android/build"
test ! -e "$work/_temp/job"

echo "post-job cleanup isolation: ok"
