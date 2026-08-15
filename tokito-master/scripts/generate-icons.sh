#!/usr/bin/env bash
# Regenerate the platform icon assets from the upstream Tokito mark.
#
# Source: tokito_ui ships the canonical SVG at
#         <tokito_ui>/src/assets/tokito-mark.svg. Until that repo grows a
#         release artifact, we vendor a working copy at
#         assets/icons/source/tokito-mark.svg in this repo (committed).
#
# Outputs (all committed under assets/icons/):
#   - hicolor/<size>x<size>/apps/tokito.png — XDG icon-theme tree for Linux
#     (.deb installs these to /usr/share/icons/hicolor/...).
#   - tokito.ico — multi-resolution Windows ICO consumed by cargo-wix.
#   - tokito-1024.png — high-res master kept around for future .icns builds.
#
# Re-run whenever the upstream mark changes. The generated files are
# committed; CI does not regenerate them.
#
# Dependencies:
#   - macOS:  sips + iconutil (built-in)
#   - Linux:  imagemagick (`convert`) and `icotool` (icoutils)
#   - both:   bash

set -euo pipefail

ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$ROOT/assets/icons/source/tokito-mark.svg"
ICONS="$ROOT/assets/icons"

if [[ ! -f "$SRC" ]]; then
  echo "Source SVG not found at $SRC" >&2
  echo "Copy it from <tokito_ui>/src/assets/tokito-mark.svg" >&2
  exit 1
fi

mkdir -p "$ICONS/source"

# --- Linux: hicolor PNG tree -------------------------------------------------

XDG_SIZES=(16 24 32 48 64 128 256 512)

raster_png() {
  local size="$1"
  local out="$2"
  if command -v sips >/dev/null 2>&1; then
    sips -s format png --resampleWidth "$size" "$SRC" --out "$out" >/dev/null
  elif command -v convert >/dev/null 2>&1; then
    convert -background none -resize "${size}x${size}" "$SRC" "$out"
  else
    echo "Need 'sips' (macOS) or 'convert' (imagemagick) on PATH" >&2
    exit 1
  fi
}

for size in "${XDG_SIZES[@]}"; do
  out="$ICONS/hicolor/${size}x${size}/apps/tokito.png"
  mkdir -p "$(dirname "$out")"
  raster_png "$size" "$out"
done

# 1024 master for future .icns work
raster_png 1024 "$ICONS/tokito-1024.png"

# --- Windows: multi-res .ico -------------------------------------------------
#
# Windows ICO accepts 16/24/32/48/64/128/256 — usually 256 needs to be PNG
# compressed inside the ICO. `convert` from imagemagick handles this cleanly;
# on macOS we fall back to png2icns / `iconutil` is mac-only so we rely on
# imagemagick. Install with `brew install imagemagick` on macOS if missing.

ICO="$ICONS/tokito.ico"
ICO_SIZES=(16 24 32 48 64 128 256)
TMP_ICO_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_ICO_DIR"' EXIT
for size in "${ICO_SIZES[@]}"; do
  raster_png "$size" "$TMP_ICO_DIR/${size}.png"
done

if command -v convert >/dev/null 2>&1; then
  convert "$TMP_ICO_DIR"/{16,24,32,48,64,128,256}.png "$ICO"
elif command -v icotool >/dev/null 2>&1; then
  icotool -c -o "$ICO" "$TMP_ICO_DIR"/{16,24,32,48,64,128,256}.png
else
  echo "Need 'convert' (imagemagick) or 'icotool' (icoutils) to build .ico" >&2
  echo "Skipping tokito.ico" >&2
fi

echo "Icons written under $ICONS:"
find "$ICONS" -type f \( -name '*.png' -o -name '*.ico' \) | sort
