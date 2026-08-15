from __future__ import annotations

import hashlib
import io
import tarfile
import tempfile
import unittest
from pathlib import Path

from scripts.promote_homebrew import (
    ReleaseArtifact,
    update_formula,
    verify_artifact,
    verify_manifest_version,
)


FORMULA = '''class Tokito < Formula
  url "https://github.com/TokitoAI/tokito/releases/download/v0.0.9/tokito-v0.0.9-macos-universal.tar.gz"
  sha256 "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
end
'''


class HomebrewPromotionTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)

    def tearDown(self) -> None:
        self.temp.cleanup()

    def artifact(self, tag: str = "v0.0.10", unsafe: bool = False) -> tuple[Path, Path]:
        archive = self.root / f"tokito-{tag}-macos-universal.tar.gz"
        with tarfile.open(archive, "w:gz") as bundle:
            files = {"tokito": b"binary", "LICENSE": b"MIT", "README.md": b"Tokito"}
            if unsafe:
                files["../escape"] = b"bad"
            for name, payload in files.items():
                info = tarfile.TarInfo(name)
                info.size = len(payload)
                info.mode = 0o755 if name == "tokito" else 0o644
                bundle.addfile(info, io.BytesIO(payload))
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        sidecar = archive.with_name(archive.name + ".sha256")
        sidecar.write_text(f"{digest}  {archive.name}\n", encoding="ascii")
        return archive, sidecar

    def test_verifies_and_updates_formula(self) -> None:
        archive, sidecar = self.artifact()
        artifact = verify_artifact("v0.0.10", archive, sidecar)
        formula = self.root / "tokito.rb"
        formula.write_text(FORMULA, encoding="utf-8")
        self.assertTrue(update_formula(formula, artifact))
        updated = formula.read_text(encoding="utf-8")
        self.assertIn("/v0.0.10/tokito-v0.0.10-macos", updated)
        self.assertIn(artifact.sha256, updated)
        self.assertFalse(update_formula(formula, artifact))

    def test_rejects_checksum_mismatch(self) -> None:
        archive, sidecar = self.artifact()
        sidecar.write_text(f"{'0' * 64}  {archive.name}\n", encoding="ascii")
        with self.assertRaisesRegex(ValueError, "checksum sidecar"):
            verify_artifact("v0.0.10", archive, sidecar)

    def test_rejects_unsafe_archive_path(self) -> None:
        archive, sidecar = self.artifact(unsafe=True)
        with self.assertRaisesRegex(ValueError, "unsafe path"):
            verify_artifact("v0.0.10", archive, sidecar)

    def test_rejects_downgrade(self) -> None:
        formula = self.root / "tokito.rb"
        formula.write_text(FORMULA, encoding="utf-8")
        artifact = ReleaseArtifact("v0.0.8", "0.0.8", "unused", "b" * 64, 1)
        with self.assertRaisesRegex(ValueError, "downgrade"):
            update_formula(formula, artifact)

    def test_rejects_mutated_same_version(self) -> None:
        formula = self.root / "tokito.rb"
        formula.write_text(FORMULA, encoding="utf-8")
        artifact = ReleaseArtifact("v0.0.9", "0.0.9", "unused", "b" * 64, 1)
        with self.assertRaisesRegex(ValueError, "checksum changed"):
            update_formula(formula, artifact)

    def test_manifest_version_must_match_tag(self) -> None:
        manifest = self.root / "Cargo.toml"
        manifest.write_text('[package]\nversion = "0.0.10"\n', encoding="utf-8")
        verify_manifest_version("v0.0.10", manifest)
        with self.assertRaisesRegex(ValueError, "does not match"):
            verify_manifest_version("v0.0.11", manifest)


if __name__ == "__main__":
    unittest.main()
