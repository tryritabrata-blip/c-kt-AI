import datetime as dt
import importlib.util
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent
spec = importlib.util.spec_from_file_location("query_availability", ROOT / "query_availability_evidence.py")
module = importlib.util.module_from_spec(spec)
assert spec.loader
spec.loader.exec_module(module)


class QueryAvailabilityEvidenceTests(unittest.TestCase):
    def test_complete_window_reports_query_availability(self):
        values = iter([1439, 1438, 0, 0.42])
        module.query = lambda *_: next(values)
        with tempfile.TemporaryDirectory() as directory:
            result = module.collect("http://prometheus", 24, 60, Path(directory) / "result.json", dt.datetime(2026, 8, 14, tzinfo=dt.timezone.utc))
        self.assertEqual(result["failed_probes"], 1)
        self.assertGreater(result["availability_ratio"], 0.999)
        self.assertTrue(result["objective_pass"])
        self.assertIn("not cycle-v4 retrieval quality", result["scope"])

    def test_incomplete_window_is_rejected(self):
        values = iter([100, 100, 0, 0.1])
        module.query = lambda *_: next(values)
        with tempfile.TemporaryDirectory() as directory, self.assertRaisesRegex(ValueError, "incomplete observation window"):
            module.collect("http://prometheus", 24, 60, Path(directory) / "result.json")


if __name__ == "__main__":
    unittest.main()
