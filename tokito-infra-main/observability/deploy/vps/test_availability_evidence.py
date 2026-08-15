import datetime as dt
import importlib.util
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent
spec = importlib.util.spec_from_file_location("availability", ROOT / "availability_evidence.py")
module = importlib.util.module_from_spec(spec)
assert spec.loader
spec.loader.exec_module(module)


class AvailabilityEvidenceTests(unittest.TestCase):
    def test_complete_window_is_source_free_and_scoped(self):
        values = iter([0.9998, 5760, 0.75, 0, 0, 1786575600])
        module.query = lambda *_: next(values)
        with tempfile.TemporaryDirectory() as directory:
            result = module.collect("http://prometheus", 24, 15, Path(directory) / "result.json", dt.datetime(2026, 8, 13, tzinfo=dt.timezone.utc))
        self.assertEqual(result["observed_scrapes"], 5760)
        self.assertEqual(result["sample_coverage_ratio"], 1.0)
        self.assertEqual(result["unavailable_scrapes"], 1)
        self.assertEqual(result["estimated_unavailable_seconds"], 15)
        self.assertEqual(result["last_offsite_backup_age_seconds"], 3600)
        self.assertIn("not the Technical Bible MaxSim query API SLO", result["scope"])

    def test_incomplete_window_is_rejected(self):
        values = iter([1.0, 100, 1.0, 0, 0, 1786575600])
        module.query = lambda *_: next(values)
        with tempfile.TemporaryDirectory() as directory, self.assertRaisesRegex(ValueError, "incomplete observation window"):
            module.collect("http://prometheus", 24, 15, Path(directory) / "result.json")


if __name__ == "__main__":
    unittest.main()
