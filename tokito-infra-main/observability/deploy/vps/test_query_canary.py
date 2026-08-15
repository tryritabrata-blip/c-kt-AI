import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent
spec = importlib.util.spec_from_file_location("query_canary", ROOT / "query-canary/query_canary.py")
module = importlib.util.module_from_spec(spec)
assert spec.loader
spec.loader.exec_module(module)
install_spec = importlib.util.spec_from_file_location("install_pack", ROOT / "query-canary/install_pack.py")
installer = importlib.util.module_from_spec(install_spec)
assert install_spec.loader
install_spec.loader.exec_module(installer)


class QueryCanaryTests(unittest.TestCase):
    def setUp(self):
        self.canary = module.Canary.__new__(module.Canary)
        self.canary.request = {"pack_sha256": installer.EXPECTED}

    def test_response_requires_exact_provenance_and_top_hit(self):
        valid = {
            "schema_version": "dsvire.hybrid-query-result.v1",
            "pack_sha256": installer.EXPECTED,
            "hits": [{"region_id": module.EXPECTED_REGION, "content_sha256": module.EXPECTED_CONTENT}],
        }
        self.assertEqual(self.canary._classify(200, valid), "success")
        for mutation in ("schema_version", "pack_sha256", "hits"):
            changed = json.loads(json.dumps(valid))
            changed[mutation] = None
            self.assertEqual(self.canary._classify(200, changed), "response")

    def test_statuses_are_low_cardinality(self):
        self.assertEqual(self.canary._classify(401, None), "auth")
        self.assertEqual(self.canary._classify(422, None), "rejected")
        self.assertEqual(self.canary._classify(503, None), "server")

    def test_pack_installer_is_content_addressed_and_atomic(self):
        with tempfile.TemporaryDirectory() as directory:
            destination = installer.install(ROOT / "query-canary/canary-pack.json", Path(directory))
            self.assertEqual(destination.name, f"{installer.EXPECTED}.json")
            self.assertEqual(installer.validate(destination), destination.read_bytes())
            self.assertEqual(destination.stat().st_mode & 0o777, 0o444)
            if installer.os.name != "nt":
                self.assertEqual(destination.stat().st_uid, Path(directory).stat().st_uid)
                self.assertEqual(destination.parent.stat().st_uid, Path(directory).stat().st_uid)


if __name__ == "__main__":
    unittest.main()
