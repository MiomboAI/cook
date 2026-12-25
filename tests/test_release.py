"""Offline regression checks for release metadata."""

import runpy
import tempfile
import unittest
from pathlib import Path

CHECK = Path(__file__).resolve().parents[1] / ".github/check_release.py"
check_release = runpy.run_path(str(CHECK))["check_release"]


class ReleaseIdentityTests(unittest.TestCase):
    def test_only_install_labels_track_the_tag(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text('[package]\nversion = "1.2.3"\n')
            (root / "Cargo.lock").write_text('[[package]]\nname = "cook"\nversion = "1.2.3"\n')
            (root / "README.md").write_text("Benchmarks v0.4.0\nInstall Cook")
            (root / "INSTALL.md").write_text("Install v1.2.3")
            check_release(root, "v1.2.3")
            with self.assertRaisesRegex(ValueError, "Cargo.toml"):
                check_release(root, "v1.2.4")
            (root / "README.md").write_text("<strong>Install v1.2.2</strong>")
            with self.assertRaisesRegex(ValueError, "README.md"):
                check_release(root, "v1.2.3")
            (root / "Cargo.lock").write_text('[[package]]\nname = "cook"\nversion = "1.0.0"\n')
            with self.assertRaisesRegex(ValueError, "Cargo.lock"):
                check_release(root, "v1.2.3")
