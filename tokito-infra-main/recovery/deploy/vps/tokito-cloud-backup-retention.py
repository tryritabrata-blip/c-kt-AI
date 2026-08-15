#!/usr/bin/env python3
"""Retain newest daily backups plus one recovery point for recent ISO weeks."""

from __future__ import annotations

import argparse
import datetime as dt
import re
from pathlib import Path

ARCHIVE = re.compile(r"ai-data-(\d{8}T\d{6}Z)\.tar\.gz\.age")


def select(archives: list[Path], daily: int, weekly: int) -> set[Path]:
    parsed: list[tuple[dt.datetime, Path]] = []
    for archive in archives:
        match = ARCHIVE.fullmatch(archive.name)
        if match:
            parsed.append((dt.datetime.strptime(match.group(1), "%Y%m%dT%H%M%SZ"), archive))
    parsed.sort(reverse=True)
    keep = {path for _, path in parsed[:daily]}
    weeks: set[tuple[int, int]] = set()
    for timestamp, path in parsed:
        iso = timestamp.isocalendar()
        week = (iso.year, iso.week)
        if week in weeks:
            continue
        weeks.add(week)
        keep.add(path)
        if len(weeks) >= weekly:
            break
    return keep


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive-dir", required=True, type=Path)
    parser.add_argument("--daily", required=True, type=int)
    parser.add_argument("--weekly", required=True, type=int)
    args = parser.parse_args()
    if args.daily < 1 or args.weekly < 1:
        parser.error("retention counts must be positive")
    archives = list(args.archive_dir.glob("ai-data-*.tar.gz.age"))
    keep = select(archives, args.daily, args.weekly)
    for archive in archives:
        if archive not in keep:
            archive.unlink()
            archive.with_name(archive.name + ".sha256").unlink(missing_ok=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
