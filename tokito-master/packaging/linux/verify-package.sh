#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: verify-package.sh DEB APPIMAGE VERSION" >&2
  exit 2
fi

deb="$(readlink -f "$1")"
appimage="$(readlink -f "$2")"
version="$3"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "invalid release version" >&2; exit 2; }
[[ "$(basename "$deb")" == "tokito_${version}-1_amd64.deb" ]] || { echo "Debian filename/version mismatch" >&2; exit 1; }
[[ "$(basename "$appimage")" == "Tokito-v${version}-x86_64.AppImage" ]] || { echo "AppImage filename/version mismatch" >&2; exit 1; }

for command in dpkg-deb desktop-file-validate file ldd readelf; do
  command -v "$command" >/dev/null || { echo "required verifier is missing: $command" >&2; exit 1; }
done

verify_linkage() {
  local binary="$1"
  local label="$2"
  local log="$3"
  if ! ldd "$binary" >"$log" 2>&1; then
    cat "$log"
    echo "$label linkage inspection failed" >&2
    exit 1
  fi
  cat "$log"
  if grep -q 'not found' "$log"; then
    echo "$label has unresolved runtime libraries or symbol versions" >&2
    exit 1
  fi
}

tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
deb_root="$tmp/deb"
app_root="$tmp/appimage"
mkdir -p "$deb_root" "$app_root"

[[ "$(dpkg-deb --field "$deb" Package)" == "tokito" ]] || { echo "unexpected Debian package name" >&2; exit 1; }
[[ "$(dpkg-deb --field "$deb" Version)" == "${version}-1" ]] || { echo "unexpected Debian package version" >&2; exit 1; }
[[ "$(dpkg-deb --field "$deb" Architecture)" == "amd64" ]] || { echo "unexpected Debian architecture" >&2; exit 1; }
dpkg-deb --extract "$deb" "$deb_root"

deb_binary="$deb_root/usr/bin/tokito"
deb_desktop="$deb_root/usr/share/applications/tokito.desktop"
deb_icon="$deb_root/usr/share/icons/hicolor/256x256/apps/tokito.png"
[[ -x "$deb_binary" && -f "$deb_desktop" && -s "$deb_icon" ]] || { echo "Debian payload is incomplete" >&2; exit 1; }
desktop-file-validate "$deb_desktop"
file "$deb_binary" | grep -q 'ELF 64-bit.*x86-64' || { echo "Debian binary is not x86-64 ELF" >&2; exit 1; }
readelf -h "$deb_binary" | grep -q 'Machine:.*Advanced Micro Devices X86-64' || { echo "Debian ELF machine is incorrect" >&2; exit 1; }
verify_linkage "$deb_binary" "Debian binary" "$tmp/deb-ldd.txt"

chmod +x "$appimage"
(cd "$app_root" && "$appimage" --appimage-extract >/dev/null)
squash="$app_root/squashfs-root"
app_binary="$squash/usr/bin/tokito"
app_desktop="$squash/tokito.desktop"
app_icon="$squash/tokito.png"
[[ -x "$squash/AppRun" && -x "$app_binary" && -f "$app_desktop" && -s "$app_icon" ]] || { echo "AppImage payload is incomplete" >&2; exit 1; }
desktop-file-validate "$app_desktop"
file "$appimage" | grep -q 'ELF 64-bit.*x86-64' || { echo "AppImage runtime is not x86-64 ELF" >&2; exit 1; }
readelf -h "$app_binary" | grep -q 'Machine:.*Advanced Micro Devices X86-64' || { echo "AppImage payload machine is incorrect" >&2; exit 1; }
verify_linkage "$app_binary" "AppImage binary" "$tmp/appimage-ldd.txt"

deb_build_id="$(readelf -n "$deb_binary" | awk '/Build ID:/ { print $3; exit }')"
app_build_id="$(readelf -n "$app_binary" | awk '/Build ID:/ { print $3; exit }')"
[[ "$deb_build_id" =~ ^[0-9a-f]{40}$ ]] || { echo "Debian binary has no valid GNU build ID" >&2; exit 1; }
[[ "$deb_build_id" == "$app_build_id" ]] || { echo "Debian and AppImage binaries have different build IDs" >&2; exit 1; }
cmp --silent "$deb_desktop" "$app_desktop" || { echo "Debian and AppImage desktop entries differ" >&2; exit 1; }

echo "Linux package smoke passed for Tokito $version"
