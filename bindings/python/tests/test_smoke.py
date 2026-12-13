"""Run after `maturin develop --release`: python -m unittest discover tests."""
import json
import math
from pathlib import Path
import tempfile
import unittest

from scientific_imc import ImcFile, imctermite


class NativeBindingsTest(unittest.TestCase):
    def test_channel_query_and_exports_share_rust_importers(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "pulse.json"
            source.write_text(json.dumps({
                "source": "pulse.raw", "format": "Test", "notes": [],
                "trigger_time": "2026-12-07T10:30:15Z",
                "channels": [{
                    "name": "Strom, Spitze", "unit": "A", "comment": "Shunt",
                    "values": [1.0, None, 28.0],
                    "x": {"Uniform": {"dx": 0.000001, "x0": 0.0}},
                    "x_is_time": True, "x_unit": "s", "source_x_unit": "µs",
                }],
            }), encoding="utf-8")
            measurement = ImcFile(str(source))
            original = source.read_bytes()
            with self.assertRaises(OSError):
                measurement.export(str(source))
            with self.assertRaises(OSError):
                measurement.print_channel("Strom, Spitze", str(source))
            with self.assertRaises(OSError):
                measurement.print_table(str(source))
            self.assertEqual(source.read_bytes(), original)
            self.assertIs(imctermite, ImcFile)
            metadata = measurement.get_channels()
            self.assertNotIn("ydata", metadata[0])
            data = measurement.get_channels(include_data=True)
            self.assertEqual(data[0]["yname"], "Strom, Spitze")
            self.assertTrue(math.isnan(data[0]["ydata"][1]))
            self.assertEqual(data[0]["xdata"], [0.0, 0.000001, 0.000002])
            measurement.print_channels(str(root / "channels"), delimiter=";")
            self.assertEqual(len(list((root / "channels").glob("*.csv"))), 1)
            measurement.print_table(str(root / "table.tsv"))
            self.assertIn("\t", (root / "table.tsv").read_text())
            measurement.export(str(root / "pulse.parquet"))
            measurement.submit_file(str(root / "pulse.parquet"))
            with self.assertRaises(OSError):
                measurement.submit_file(str(root / "missing.raw"))
            with self.assertRaises(OSError):
                measurement.export(str(root / "pulse.parquet"))
            self.assertEqual(measurement.get_channels(True)[0]["ydata"][2], 28.0)
            with self.assertRaises(ValueError):
                measurement.print_channel("missing", str(root / "none.csv"))
            duplicate = json.loads(original)
            duplicate["channels"] *= 2
            other = root / "duplicates.json"
            other.write_text(json.dumps(duplicate), encoding="utf-8")
            measurement.submit_file(str(other))
            with self.assertRaises(ValueError):
                measurement.print_channel("Strom, Spitze", str(root / "ambiguous.csv"))
            measurement.print_channels(str(root / "duplicates"))
            self.assertEqual(len(list((root / "duplicates").glob("*.csv"))), 2)


if __name__ == "__main__":
    unittest.main()
