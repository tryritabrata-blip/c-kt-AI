#!/usr/bin/env python3
"""Validate and atomically install the synthetic query canary pack."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import tempfile
from pathlib import Path

EXPECTED = "c7f4a3125340a82c1519b71f92def1019cc80c8f0d5ebad44f7d80686c9fbd3d"


def canonical(value: object) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=True).encode()


def validate(source: Path) -> bytes:
    raw = source.read_bytes()
    value = json.loads(raw)
    if set(value) != {"schema_version", "payload_sha256", "payload"}:
        raise ValueError("canary pack envelope is invalid")
    if value["schema_version"] != "dsvire.retrieval-pack.v1":
        raise ValueError("canary pack schema is invalid")
    digest = hashlib.sha256(canonical(value["payload"])).hexdigest()
    if digest != EXPECTED or value["payload_sha256"] != EXPECTED:
        raise ValueError("canary pack digest is invalid")
    regions = value["payload"].get("regions")
    if not isinstance(regions, list) or [item.get("id") for item in regions] != [
        "canary/expected-pinout",
        "canary/negative-package",
    ]:
        raise ValueError("canary region universe is invalid")
    return canonical(value) + b"\n"


def install(source: Path, data_dir: Path) -> Path:
    payload = validate(source)
    destination = data_dir / "retrieval-packs" / f"{EXPECTED}.json"
    owner = data_dir.stat()
    destination.parent.mkdir(mode=0o750, parents=True, exist_ok=True)
    if os.name != "nt":
        os.chown(destination.parent, owner.st_uid, owner.st_gid)
        os.chmod(destination.parent, 0o750)
    descriptor, temporary = tempfile.mkstemp(prefix=".query-canary-", dir=destination.parent)
    try:
        with os.fdopen(descriptor, "wb") as handle:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        os.chmod(temporary, 0o444)
        if os.name != "nt":
            os.chown(temporary, owner.st_uid, owner.st_gid)
        os.replace(temporary, destination)
        if os.name != "nt":
            directory = os.open(destination.parent, os.O_RDONLY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)
    return destination


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--data-dir", type=Path, required=True)
    parser.add_argument("--source", type=Path, default=Path(__file__).with_name("canary-pack.json"))
    args = parser.parse_args()
    print(install(args.source, args.data_dir))


if __name__ == "__main__":
    main()
