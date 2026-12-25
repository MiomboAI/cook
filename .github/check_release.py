"""Check the tag against the release source before starting platform builds."""

import re
import sys
import tomllib
from pathlib import Path


def check_release(root: Path, tag: str) -> None:
    version = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
    if tag != f"v{version}":
        raise ValueError(f"tag {tag!r} differs from Cargo.toml v{version}")
    packages = tomllib.loads((root / "Cargo.lock").read_text())["package"]
    versions = [p["version"] for p in packages if p["name"] == "cook" and "source" not in p]
    if versions != [version]:
        raise ValueError(f"local Cook versions in Cargo.lock {versions} differ from {version}")
    for doc in ("README.md", "INSTALL.md"):
        labels = re.findall(r"\bInstall(?: Cook)? (v\d+\.\d+\.\d+[\w.+-]*)", (root / doc).read_text())
        for label in labels:
            if label != tag:
                raise ValueError(f"{doc} advertises {label} for installation at {tag}")


if __name__ == "__main__":
    check_release(Path(__file__).resolve().parents[1], sys.argv[1])
