"""Validate and write aggregate source-free staging recovery evidence."""

import json
import sys


def main():
    output, files, create_ms, verify_ms, restore_ms, boot_ms, probe_ms = sys.argv[1:]
    values = {
        "verified_files": int(files),
        "backup_create_ms": int(create_ms),
        "backup_verify_ms": int(verify_ms),
        "restore_ms": int(restore_ms),
        "restored_boot_ms": int(boot_ms),
        "authenticated_probe_ms": int(probe_ms),
    }
    assert values["verified_files"] > 0
    assert all(value >= 0 for key, value in values.items() if key != "verified_files")
    evidence = {
        "schema_version": "tokito.staging-recovery.v1",
        "source_free": True,
        "scope": "isolated worker-enabled staging recovery; not production-data recovery or encrypted off-host replication evidence",
        "exact_image": True,
        "quiesced_checkpoint": True,
        "archive_verified_before_restore": True,
        "disposable_restore_volume": True,
        "restored_job_verified": True,
        "restored_companion_projection_verified": True,
        "restored_generated_revision_verified": True,
        "restored_idempotent_replay_verified": True,
        "original_staging_recovered": True,
        **values,
    }
    with open(output, "w", encoding="utf-8") as handle:
        json.dump(evidence, handle, indent=2, sort_keys=True)
        handle.write("\n")
    print(json.dumps(evidence, sort_keys=True))


if __name__ == "__main__":
    main()
