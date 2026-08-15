from __future__ import annotations

import hashlib
import subprocess
import tempfile
import unittest
from pathlib import Path

from scripts.upload_release_assets import ReleaseAssetError, ensure_release_asset


class ReleaseAssetUploadTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.path = Path(self.temp.name) / "tokito-v1.0.0.bin"
        self.path.write_bytes(b"immutable release artifact")
        self.digest = hashlib.sha256(self.path.read_bytes()).hexdigest()

    def tearDown(self) -> None:
        self.temp.cleanup()

    def test_uploads_a_missing_asset_and_verifies_remote_digest(self) -> None:
        snapshots = iter(({}, {self.path.name: f"sha256:{self.digest}"}))
        uploaded: list[Path] = []
        state = ensure_release_asset(
            self.path,
            fetch_assets=lambda: next(snapshots),
            upload=uploaded.append,
            retry_delays=(0.0,),
        )
        self.assertEqual(state, "uploaded")
        self.assertEqual(uploaded, [self.path])

    def test_skips_an_identical_published_asset(self) -> None:
        state = ensure_release_asset(
            self.path,
            fetch_assets=lambda: {self.path.name: f"sha256:{self.digest}"},
            upload=lambda _: self.fail("identical asset must not be uploaded"),
        )
        self.assertEqual(state, "unchanged")

    def test_rejects_a_conflicting_published_asset(self) -> None:
        with self.assertRaisesRegex(ReleaseAssetError, "refusing to replace"):
            ensure_release_asset(
                self.path,
                fetch_assets=lambda: {self.path.name: f"sha256:{'0' * 64}"},
                upload=lambda _: self.fail("conflicting asset must not be uploaded"),
            )

    def test_rejects_a_missing_or_malformed_remote_digest(self) -> None:
        for digest in (None, "md5:bad", "sha256:ABC"):
            with self.subTest(digest=digest), self.assertRaises(ReleaseAssetError):
                ensure_release_asset(
                    self.path,
                    fetch_assets=lambda digest=digest: {self.path.name: digest},
                    upload=lambda _: self.fail(
                        "unverifiable asset must not be uploaded"
                    ),
                )

    def test_accepts_an_identical_concurrent_upload(self) -> None:
        snapshots = iter(({}, {self.path.name: f"sha256:{self.digest}"}))

        def raced(_: Path) -> None:
            raise subprocess.CalledProcessError(1, ["gh", "release", "upload"])

        state = ensure_release_asset(
            self.path,
            fetch_assets=lambda: next(snapshots),
            upload=raced,
            retry_delays=(0.0,),
        )
        self.assertEqual(state, "unchanged")

    def test_rejects_empty_and_oversized_assets(self) -> None:
        empty = self.path.with_name("empty.bin")
        empty.write_bytes(b"")
        for path, max_bytes in ((empty, 10), (self.path, 4)):
            with (
                self.subTest(path=path.name),
                self.assertRaisesRegex(ReleaseAssetError, "invalid size"),
            ):
                ensure_release_asset(
                    path,
                    fetch_assets=dict,
                    upload=lambda _: self.fail("invalid asset must not be uploaded"),
                    max_bytes=max_bytes,
                )


if __name__ == "__main__":
    unittest.main()
