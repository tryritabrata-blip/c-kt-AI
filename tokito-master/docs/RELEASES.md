# Releases

Tokito currently ships small prerelease desktop builds. Release tags are sequential semantic versions (`vX.Y.Z`); do not infer a version from dates or skip an existing tag. The package version in `native/Cargo.toml` must match the tag without the leading `v` because `cargo-deb` uses it in the Debian package name. Internal, unpublished workspace crates keep their own independent versions.

## Maintainer workflow

1. Inspect remote tags and GitHub Releases, then choose the next unused semantic patch.
2. Bump `native/Cargo.toml` and `Cargo.lock` in the feature/release PR.
3. Run the normal local gates, DB integration suite, `cargo deny check`, and a locked release build/package smoke test.
4. Merge only after required PR checks pass.
5. Create a prerelease from the merge commit with a new `vX.Y.Z` tag and meaningful compatibility/upgrade notes. A tag push alone does not build artifacts.
6. The `release` event starts `.github/workflows/release.yml`. It uploads:
   - Windows x86_64 NSIS installer
   - Linux amd64 `.deb`
   - Linux x86_64 AppImage
   - macOS universal tarball and its SHA-256 sidecar
7. Linux artifacts are built on GitHub-hosted Ubuntu 22.04, the oldest supported glibc baseline; never build distributable Linux binaries against the mutable VPS host ABI. Each platform job must pass its finished-package smoke before upload: Windows performs an isolated silent install/uninstall with payload and registry cleanup checks; Linux extracts and validates the Debian/AppImage metadata, architecture, desktop payload, matching ELF build identity, and runtime linkage; macOS validates the safe archive and both universal-binary architectures. Wait for all jobs, verify every expected asset, and record the SHA-256 digest GitHub reports for each asset. The macOS sidecar should agree with the release asset digest.
8. The macOS job opens a tracked, protected PR against `TokitoAI/homebrew-tokito`
   using the organization-scoped repository token. It verifies the archive and
   checksum before changing the formula; tap CI then verifies the public release
   again and performs a real Homebrew install/test before auto-merge. A missing
   token, changed same-version checksum, downgrade, unsafe archive, or failed tap
   check leaves the release workflow or PR visibly failed instead of bypassing
   the protected default branch.

`workflow_dispatch` can rebuild against an existing release tag when a transient runner/tool download fails. Uploads are create-only and digest-verified: a missing asset may be filled, an identical existing asset is left untouched, and a same-name asset with a different or unverifiable digest fails closed. A retry can never replace a published artifact, and it is not a reason to create or reuse an incorrect tag.

After publication, dispatch `release-smoke` with the exact tag. It independently downloads the public assets onto fresh GitHub-hosted Windows, Linux, and macOS runners; repeats the package checks; performs a real Debian install/purge; and records reviewable evidence without modifying the release.

## Compatibility and signing

- Automatic schematic schema upgrades preserve the previous document JSON transactionally before publishing the upgraded copy. Unsupported future schemas or malformed/oversized documents are rejected.
- Release artifacts are currently **unsigned and unnotarized**: the workflow has no Windows Authenticode certificate, Apple Developer ID/notarization credentials, Linux package signing key, or AppImage signing key. Users may see OS trust warnings. Do not claim signed artifacts unless the workflow and release evidence show otherwise.
- The release workflow builds from the tagged commit with `Cargo.lock` locked. Hosted AI and MCP catalog features still require network access and compatible configured services.

Packaging implementation details live in [`../packaging/README.md`](../packaging/README.md).
