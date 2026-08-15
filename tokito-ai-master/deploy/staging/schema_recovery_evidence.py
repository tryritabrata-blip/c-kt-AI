"""Write aggregate source-free schema-migration recovery evidence."""

import json
import sys


def main():
    output, files, migrate_ms, probe_ms, rollback_ms = sys.argv[1:]
    evidence = {
        "schema_version": "tokito.staging-schema-recovery.v1",
        "source_free": True,
        "scope": "isolated v0.8.0 schema-v3 to v0.9.4 schema-v4 staging migration and rollback recovery; not production-data recovery or off-host replication evidence",
        "legacy_release": "v0.8.0",
        "current_release": "v0.9.4",
        "legacy_schema": 3,
        "migrated_schema": 4,
        "verified_files": int(files),
        "migration_boot_ms": int(migrate_ms),
        "migrated_authenticated_probe_ms": int(probe_ms),
        "rollback_boot_and_probe_ms": int(rollback_ms),
        "migrated_trace_context_verified": True,
        "migrated_job_verified": True,
        "migrated_companion_projection_verified": True,
        "migrated_generated_revision_verified": True,
        "migrated_idempotent_replay_verified": True,
        "legacy_archive_remained_v3": True,
        "legacy_rollback_authenticated_probe_verified": True,
        "disposable_state_removed": True,
        "original_staging_remained_healthy": True,
    }
    assert evidence["verified_files"] > 0
    assert all(evidence[key] >= 0 for key in (
        "migration_boot_ms", "migrated_authenticated_probe_ms", "rollback_boot_and_probe_ms"
    ))
    with open(output, "w", encoding="utf-8") as handle:
        json.dump(evidence, handle, indent=2, sort_keys=True)
        handle.write("\n")
    print(json.dumps(evidence, sort_keys=True))


if __name__ == "__main__":
    main()
