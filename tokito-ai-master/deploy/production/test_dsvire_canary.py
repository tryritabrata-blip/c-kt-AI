import importlib.util
import json
import hashlib
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent
spec = importlib.util.spec_from_file_location("dsvire_canary", ROOT / "dsvire_canary.py")
module = importlib.util.module_from_spec(spec)
assert spec.loader
spec.loader.exec_module(module)


class CanaryContractTests(unittest.TestCase):
    def test_manifest_is_bounded_and_development_only(self):
        value = json.loads((ROOT / "dsvire_canary_manifest.json").read_text(encoding="utf-8"))
        cases = module.validate_manifest(value)
        self.assertEqual(len(cases), 3)
        self.assertEqual(len({case["manufacturer"] for case in cases}), 3)
        self.assertGreaterEqual(len({case["category"] for case in cases}), 2)
        registry = {"documents": [{"id": case["id"], "split": "development", "content_sha256": case["sha256"], "source": {"url": case["url"]}, "identity": {key: case[key] for key in ("manufacturer", "mpn", "package")}, "category": case["category"]} for case in cases]}
        payload = json.dumps(registry).encode()
        value["registry"]["sha256"] = hashlib.sha256(payload).hexdigest()
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "registry.json"
            path.write_bytes(payload)
            module.verify_registry(value, path)

    def test_manifest_rejects_cycle_or_unconsumed_input(self):
        value = json.loads((ROOT / "dsvire_canary_manifest.json").read_text(encoding="utf-8"))
        value["cases"][0]["split"] = "evaluation"
        with self.assertRaises(AssertionError):
            module.validate_manifest(value)


if __name__ == "__main__":
    unittest.main()
