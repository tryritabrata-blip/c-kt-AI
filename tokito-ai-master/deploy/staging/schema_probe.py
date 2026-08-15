"""Inspect a restored DS-ViRe job database without using the Cloud process."""

import sqlite3
import sys


path, expected_version, expected_trace = sys.argv[1:]
connection = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
version = connection.execute("PRAGMA user_version").fetchone()[0]
columns = {row[1] for row in connection.execute("PRAGMA table_info(dsvire_jobs)")}
assert version == int(expected_version), (version, expected_version)
assert ("traceparent" in columns) == (expected_trace == "present")
if expected_trace == "present":
    count = connection.execute(
        "SELECT COUNT(*) FROM dsvire_jobs WHERE traceparent LIKE '00-%'"
    ).fetchone()[0]
    assert count == 1, count
assert connection.execute("PRAGMA quick_check").fetchone()[0] == "ok"
print(f"schema-v{version}: traceparent-{expected_trace}, quick-check-ok")
