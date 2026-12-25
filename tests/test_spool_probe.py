"""Check that the offline spool probe cannot pass on a preview or nested link."""
import tempfile
import unittest
from pathlib import Path

from eval.bench_local import verify_spool


class SpoolProbeTest(unittest.TestCase):
    def test_one_direct_private_file_required(self):
        with tempfile.TemporaryDirectory(prefix="cook spool ") as tmp:
            folder = Path(tmp)
            raw = b"HEAD_MARKER\nHIDDEN_MIDDLE\nNEEDLE_AT_VERY_END_4242\n"
            path = folder / "capture.out"
            path.write_bytes(raw)
            path.chmod(0o600)
            preview = f"HEAD_MARKER\n…(full output saved at {path})…\nNEEDLE_AT_VERY_END_4242\n"
            verify_spool(preview, raw, folder)
            for invalid in (preview * 2, preview.replace("HEAD_MARKER", ""), preview + "HIDDEN_MIDDLE"):
                with self.assertRaises(AssertionError):
                    verify_spool(invalid, raw, folder)
            path.write_text(preview)
            with self.assertRaisesRegex(AssertionError, "original command bytes"):
                verify_spool(preview, raw, folder)
            path.write_bytes(raw)
            path.chmod(0o644)
            with self.assertRaisesRegex(AssertionError, "private"):
                verify_spool(preview, raw, folder)
