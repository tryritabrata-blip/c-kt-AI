#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: verify-package.sh TAG ARCHIVE SIDECAR MANIFEST" >&2
  exit 2
fi

tag="$1"
archive="$(python3 -c 'import pathlib,sys; print(pathlib.Path(sys.argv[1]).resolve())' "$2")"
sidecar="$(python3 -c 'import pathlib,sys; print(pathlib.Path(sys.argv[1]).resolve())' "$3")"
manifest="$(python3 -c 'import pathlib,sys; print(pathlib.Path(sys.argv[1]).resolve())' "$4")"
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "invalid release tag" >&2; exit 2; }

python3 -c '
import pathlib, sys
from scripts.promote_homebrew import verify_artifact, verify_manifest_version
tag, archive, sidecar, manifest = sys.argv[1:]
verify_manifest_version(tag, pathlib.Path(manifest))
artifact = verify_artifact(tag, pathlib.Path(archive), pathlib.Path(sidecar))
print(f"verified archive sha256:{artifact.sha256}")
' "$tag" "$archive" "$sidecar" "$manifest"

tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
tar -xzf "$archive" -C "$tmp"

binary="$tmp/tokito"
[[ -x "$binary" && -s "$tmp/LICENSE" && -s "$tmp/README.md" ]] || { echo "macOS archive payload is incomplete" >&2; exit 1; }
[[ -s "$tmp/assets/icons/hicolor/256x256/apps/tokito.png" ]] || { echo "macOS archive is missing the application icon" >&2; exit 1; }
lipo "$binary" -verify_arch x86_64 arm64
file "$binary" | grep -q 'universal binary with 2 architectures' || { echo "Tokito is not a two-architecture universal binary" >&2; exit 1; }
if otool -L "$binary" | grep -E "${GITHUB_WORKSPACE:-/__never__}|/Users/runner/work|/target/|/staging/"; then
  echo "macOS binary contains a build-workspace runtime dependency" >&2
  exit 1
fi

echo "macOS package smoke passed for Tokito $tag"
