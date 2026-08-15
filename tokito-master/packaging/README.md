# `packaging/`

Per-platform installer assets and config. `.github/workflows/release.yml`
runs on every manually-created GitHub Release and produces the supported
platform artifacts from the files here.

```text
packaging/
|-- windows/tokito.nsi                # NSIS installer script
`-- linux/
    |-- tokito.desktop                # XDG entry, installed by .deb + bundled in AppImage
    `-- appimage/AppRun               # AppImage entrypoint
```

The corresponding Debian package metadata lives in `native/Cargo.toml`:

- `[package.metadata.deb]` - Debian / Ubuntu `.deb` (cargo-deb).

App icons live in `assets/icons/` and are regenerated via
`scripts/generate-icons.sh` whenever the upstream `tokito_ui` brand mark
changes. They're committed; CI consumes them as-is.

## Releasing

1. Inspect existing tags/releases, choose the next unused semantic patch, and
   make sure `native/Cargo.toml` already contains the same version without `v`.
   Merge that version bump through a green PR.
2. Manually create a prerelease from the merge commit with the `vX.Y.Z` tag
   and meaningful upgrade/compatibility notes. A tag push by itself does not
   run this workflow.
3. `release.yml` fires on the `release: created` event and uploads to
   that release:
   - `tokito-vX.Y.Z-x86_64-setup.exe`         (Windows / NSIS)
   - `tokito_X.Y.Z-1_amd64.deb`               (Debian / Ubuntu)
   - `Tokito-vX.Y.Z-x86_64.AppImage`          (other Linux)
   - `tokito-vX.Y.Z-macos-universal.tar.gz` + `.sha256` (macOS / Homebrew)
4. Wait for every release job and verify all assets/digests. GitHub records a
   SHA-256 digest for every asset; the macOS tarball also has a sidecar file.
5. Before upload, the platform jobs smoke the finished packages rather than
   trusting the build command alone. Windows performs an isolated silent
   install/uninstall and verifies payload, registration, shortcuts, and cleanup.
   Linux extracts both formats and verifies package identity, architecture,
   desktop assets, matching ELF build identity, and resolved runtime linkage. macOS
   verifies the safe archive and both universal-binary architectures.
   Linux release builds run on pinned GitHub-hosted Ubuntu 22.04 so the shipped
   glibc requirement cannot drift with the self-hosted VPS.
6. The macOS job verifies the archive, sidecar, required files, executable bit,
   and archive path safety. It then proposes the formula change as a tracked PR
   in `TokitoAI/homebrew-tokito`. The tap's required Linux verification and
   real macOS install/test gates must pass before GitHub auto-merges the PR.
7. Dispatch the read-only `release-smoke` workflow for the published tag. Fresh
   GitHub-hosted runners independently download the public assets and repeat the
   Windows install/uninstall, Debian install/purge plus AppImage checks, and
   macOS archive/universal-binary verification.
   Rerunning the release is idempotent when the formula already matches.

The workflow does not currently sign or notarize artifacts. There is no
Windows Authenticode certificate, Apple Developer ID/notarization setup,
Debian repository signing key, or AppImage signing key. Release notes must
state that artifacts are unsigned until those credentials and steps exist.

See [`../docs/RELEASES.md`](../docs/RELEASES.md) for the complete release
policy and local verification gates.

To exercise the workflow without creating another release, trigger it via
`workflow_dispatch` with `tag` set to an existing release. The upload helper
fills a missing asset or accepts an identical SHA-256 digest, but refuses to
replace a same-name published asset. If a rebuild differs, publish a new
version instead of mutating the existing release.
