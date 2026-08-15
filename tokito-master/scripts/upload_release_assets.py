#!/usr/bin/env python3
"""Publish release assets without allowing an existing asset to be replaced."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import subprocess
import time
from collections.abc import Callable, Iterable, Mapping
from pathlib import Path

MAX_ASSET_BYTES = 2 * 1024 * 1024 * 1024
REPOSITORY_PATTERN = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")
TAG_PATTERN = re.compile(r"v[0-9]+\.[0-9]+\.[0-9]+")
DIGEST_PATTERN = re.compile(r"sha256:([0-9a-f]{64})")


class ReleaseAssetError(RuntimeError):
    """The requested release upload would not preserve artifact immutability."""


def sha256_file(path: Path, *, max_bytes: int = MAX_ASSET_BYTES) -> str:
    if not path.is_file() or path.is_symlink():
        raise ReleaseAssetError(f"release asset is not a regular file: {path}")
    size = path.stat().st_size
    if size <= 0 or size > max_bytes:
        raise ReleaseAssetError(f"release asset has an invalid size: {path.name}")

    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verified_remote_digest(raw_digest: object, asset_name: str) -> str:
    if not isinstance(raw_digest, str):
        raise ReleaseAssetError(
            f"published asset {asset_name!r} has no verified SHA-256 digest"
        )
    match = DIGEST_PATTERN.fullmatch(raw_digest)
    if match is None:
        raise ReleaseAssetError(
            f"published asset {asset_name!r} has a malformed SHA-256 digest"
        )
    return match.group(1)


def fetch_release_assets(repository: str, tag: str) -> dict[str, object]:
    result = subprocess.run(
        ["gh", "api", f"repos/{repository}/releases/tags/{tag}"],
        check=True,
        capture_output=True,
        text=True,
    )
    try:
        release = json.loads(result.stdout)
        raw_assets = release["assets"]
    except (json.JSONDecodeError, KeyError, TypeError) as error:
        raise ReleaseAssetError("GitHub returned malformed release metadata") from error
    if not isinstance(raw_assets, list):
        raise ReleaseAssetError("GitHub returned malformed release asset metadata")

    assets: dict[str, object] = {}
    for raw_asset in raw_assets:
        if not isinstance(raw_asset, dict) or not isinstance(
            raw_asset.get("name"), str
        ):
            raise ReleaseAssetError("GitHub returned an unnamed release asset")
        name = raw_asset["name"]
        if name in assets:
            raise ReleaseAssetError(f"GitHub returned duplicate release asset {name!r}")
        assets[name] = raw_asset.get("digest")
    return assets


def upload_with_gh(repository: str, tag: str, path: Path) -> None:
    subprocess.run(
        ["gh", "release", "upload", tag, str(path), "--repo", repository],
        check=True,
    )


def ensure_release_asset(
    path: Path,
    *,
    fetch_assets: Callable[[], Mapping[str, object]],
    upload: Callable[[Path], None],
    retry_delays: Iterable[float] = (0.0, 1.0, 2.0, 4.0),
    max_bytes: int = MAX_ASSET_BYTES,
) -> str:
    """Upload one missing asset, skip an identical one, and reject mutation."""

    local_digest = sha256_file(path, max_bytes=max_bytes)
    remote = fetch_assets()
    if path.name in remote:
        published_digest = verified_remote_digest(remote[path.name], path.name)
        if published_digest != local_digest:
            raise ReleaseAssetError(
                f"refusing to replace published asset {path.name!r}: SHA-256 differs"
            )
        return "unchanged"

    upload_error: subprocess.CalledProcessError | None = None
    try:
        upload(path)
    except subprocess.CalledProcessError as error:
        # A concurrent platform retry may have won the create-only upload race.
        upload_error = error

    for delay in retry_delays:
        if delay:
            time.sleep(delay)
        remote = fetch_assets()
        if path.name not in remote:
            continue
        published_digest = verified_remote_digest(remote[path.name], path.name)
        if published_digest != local_digest:
            raise ReleaseAssetError(
                f"published asset {path.name!r} does not match the uploaded file"
            )
        return "uploaded" if upload_error is None else "unchanged"

    if upload_error is not None:
        raise ReleaseAssetError(
            f"create-only upload failed for {path.name!r} and no matching asset appeared"
        ) from upload_error
    raise ReleaseAssetError(
        f"GitHub did not expose a verified digest for uploaded asset {path.name!r}"
    )


def publish_assets(repository: str, tag: str, paths: list[Path]) -> None:
    if REPOSITORY_PATTERN.fullmatch(repository) is None:
        raise ReleaseAssetError("repository must be in owner/name form")
    if TAG_PATTERN.fullmatch(tag) is None:
        raise ReleaseAssetError("release tag must be vMAJOR.MINOR.PATCH")
    if not paths:
        raise ReleaseAssetError("at least one release asset is required")
    names = [path.name for path in paths]
    if len(names) != len(set(names)):
        raise ReleaseAssetError("release asset basenames must be unique")

    for path in paths:
        state = ensure_release_asset(
            path,
            fetch_assets=lambda: fetch_release_assets(repository, tag),
            upload=lambda candidate: upload_with_gh(repository, tag, candidate),
        )
        print(f"{path.name}: {state}")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--repo",
        default=os.environ.get("GITHUB_REPOSITORY"),
        required=os.environ.get("GITHUB_REPOSITORY") is None,
    )
    parser.add_argument("--tag", required=True)
    parser.add_argument("assets", nargs="+", type=Path)
    args = parser.parse_args()
    publish_assets(args.repo, args.tag, args.assets)


if __name__ == "__main__":
    main()
