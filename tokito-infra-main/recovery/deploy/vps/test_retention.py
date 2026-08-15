#!/usr/bin/env python3
from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).with_name("tokito-cloud-backup-retention.py")
SPEC = importlib.util.spec_from_file_location("retention", MODULE_PATH)
assert SPEC and SPEC.loader
retention = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(retention)


class RetentionTests(unittest.TestCase):
    def test_keeps_daily_and_distinct_weekly_recovery_points(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = [root / name for name in [
                "ai-data-20260812T020000Z.tar.gz.age",
                "ai-data-20260811T020000Z.tar.gz.age",
                "ai-data-20260810T020000Z.tar.gz.age",
                "ai-data-20260803T020000Z.tar.gz.age",
                "ai-data-20260727T020000Z.tar.gz.age",
                "unrelated.age",
            ]]
            selected = retention.select(paths, daily=2, weekly=3)
            self.assertEqual(
                {path.name for path in selected},
                {
                    "ai-data-20260812T020000Z.tar.gz.age",
                    "ai-data-20260811T020000Z.tar.gz.age",
                    "ai-data-20260803T020000Z.tar.gz.age",
                    "ai-data-20260727T020000Z.tar.gz.age",
                },
            )

    def test_ignores_noncanonical_names(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.assertEqual(retention.select([root / "latest.tar.gz.age"], 1, 1), set())


if __name__ == "__main__":
    unittest.main()
