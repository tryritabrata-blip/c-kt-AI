#!/usr/bin/env python3
"""Verify a Tokito macOS release and update a checked-out Homebrew tap formula."""

from __future__ import annotations

import argparse
import hashlib
import re
import tarfile
import tomllib
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

MAX_ARCHIVE_BYTES = 100 * 1024 * 1024
TAG_PATTERN = re.compile(r"v(?P<version>[0-9]+\.[0-9]+\.[0-9]+)")
URL_PATTERN = re.compile(
    r"https://github\.com/TokitoAI/tokito/releases/download/"
    r"v(?P<version>[0-9]+\.[0-9]+\.[0-9]+)/"
    r"tokito-v(?P=version)-macos-universal\.tar\.gz"
)
FORMULA_FIELD = {
    name: re.compile(rf'^(?P<indent>\s*){name}\s+"(?P<value>[^"]+)"\s*$', re.MULTILINE)
    for name in ("url", "sha256")
}


@dataclass(frozen=True)
class ReleaseArtifact:
    tag: str
    version: str
    archive_name: str
    sha256: str
    size: int


def _single_formula_field(source: str, name: str) -> str:
    matches = list(FORMULA_FIELD[name].finditer(source))
    if len(matches) != 1:
        raise ValueError(f"formula must contain exactly one {name} field")
    return matches[0].group("value")


def _safe_member_name(name: str) -> str:
    path = PurePosixPath(name)
    if path.is_absolute() or ".." in path.parts:
        raise ValueError(f"archive contains unsafe path: {name}")
    return name.removeprefix("./")


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_manifest_version(tag: str, manifest: Path) -> None:
    tag_match = TAG_PATTERN.fullmatch(tag)
    if tag_match is None:
        raise ValueError("release tag must be vMAJOR.MINOR.PATCH")
    with manifest.open("rb") as stream:
        package_version = tomllib.load(stream).get("package", {}).get("version")
    if package_version != tag_match.group("version"):
        raise ValueError(
            f"release tag {tag} does not match native package version {package_version!r}"
        )


def verify_artifact(tag: str, archive: Path, sidecar: Path) -> ReleaseArtifact:
    tag_match = TAG_PATTERN.fullmatch(tag)
    if tag_match is None:
        raise ValueError("release tag must be vMAJOR.MINOR.PATCH")

    version = tag_match.group("version")
    expected_name = f"tokito-{tag}-macos-universal.tar.gz"
    if archive.name != expected_name or sidecar.name != f"{expected_name}.sha256":
        raise ValueError("release artifact filenames do not match the tag")

    size = archive.stat().st_size
    if size <= 0 or size > MAX_ARCHIVE_BYTES:
        raise ValueError("release archive has an invalid size")

    digest = _sha256(archive)
    words = sidecar.read_text(encoding="ascii").strip().split()
    if len(words) != 2 or words[0] != digest or words[1] != expected_name:
        raise ValueError("checksum sidecar does not match the release archive")

    with tarfile.open(archive, mode="r:gz") as bundle:
        members = bundle.getmembers()
        normalized: dict[str, tarfile.TarInfo] = {}
        for member in members:
            name = _safe_member_name(member.name)
            if name in normalized:
                raise ValueError(f"archive contains a duplicate member: {member.name}")
            normalized[name] = member
            if member.issym() or member.islnk():
                raise ValueError(f"archive contains a link: {member.name}")
            if not (member.isfile() or member.isdir()):
                raise ValueError(f"archive contains a special member: {member.name}")

        required = ("tokito", "LICENSE", "README.md")
        if any(name not in normalized or not normalized[name].isfile() for name in required):
            raise ValueError("release archive is missing required regular files")
        if normalized["tokito"].mode & 0o111 == 0:
            raise ValueError("release binary is not executable")

    return ReleaseArtifact(tag, version, expected_name, digest, size)


def update_formula(formula: Path, artifact: ReleaseArtifact) -> bool:
    source = formula.read_text(encoding="utf-8")
    current_url = _single_formula_field(source, "url")
    current_sha = _single_formula_field(source, "sha256")
    current_match = URL_PATTERN.fullmatch(current_url)
    if current_match is None or re.fullmatch(r"[0-9a-f]{64}", current_sha) is None:
        raise ValueError("existing formula has an invalid Tokito release identity")

    current_version = tuple(map(int, current_match.group("version").split(".")))
    next_version = tuple(map(int, artifact.version.split(".")))
    if next_version < current_version:
        raise ValueError("refusing to downgrade the Homebrew formula")
    if next_version == current_version:
        if current_sha != artifact.sha256:
            raise ValueError("published release checksum changed for the same version")
        return False

    next_url = (
        f"https://github.com/TokitoAI/tokito/releases/download/{artifact.tag}/"
        f"{artifact.archive_name}"
    )
    replacements = {"url": next_url, "sha256": artifact.sha256}
    updated = source
    for name, value in replacements.items():
        updated, count = FORMULA_FIELD[name].subn(
            lambda match: f'{match.group("indent")}{name} "{value}"', updated
        )
        if count != 1:
            raise ValueError(f"formula update did not replace exactly one {name} field")

    formula.write_text(updated, encoding="utf-8", newline="\n")
    return True


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--tag", required=True)
    parser.add_argument("--archive", required=True, type=Path)
    parser.add_argument("--sidecar", required=True, type=Path)
    parser.add_argument("--formula", required=True, type=Path)
    parser.add_argument("--manifest", required=True, type=Path)
    args = parser.parse_args()

    verify_manifest_version(args.tag, args.manifest)
    artifact = verify_artifact(args.tag, args.archive, args.sidecar)
    changed = update_formula(args.formula, artifact)
    state = "updated" if changed else "already current"
    print(
        f"Homebrew formula {state}: Tokito {artifact.tag}, {artifact.size} bytes, "
        f"sha256:{artifact.sha256}"
    )


if __name__ == "__main__":
    main()
