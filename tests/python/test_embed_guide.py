"""The minimal host in docs/guides/embed-app-server.md runs as written
(test plan DOC03): it starts `portos app-server`, lists the devices of an
empty home and stops it.

Needs a cargo build (`cargo build --workspace`); skipped without one.
"""

import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
GUIDE = REPO / "docs" / "guides" / "embed-app-server.md"
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target"))
BIN = TARGET / "debug"
EXE = ".exe" if os.name == "nt" else ""


def python_blocks(text):
    return re.findall(r"^```python\n(.*?)^```$", text, re.M | re.S)


@unittest.skipUnless((BIN / f"portos{EXE}").is_file(), "run `cargo build --workspace` first")
class EmbedGuideTests(unittest.TestCase):
    def test_the_minimal_host_runs(self):
        host = python_blocks(GUIDE.read_text(encoding="utf-8"))[0]
        tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tmp, True)
        (tmp / "host.py").write_text(host, encoding="utf-8")
        env = dict(os.environ, PATH=f"{BIN}{os.pathsep}{os.environ.get('PATH', '')}", PORTOS_HOME=str(tmp / "home"), PORTOS_LOG="warn")
        result = subprocess.run(
            [sys.executable, "-I", str(tmp / "host.py")], cwd=tmp, env=env, capture_output=True, text=True, timeout=120, check=False
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("connected to portos", result.stdout)
        self.assertIn("0 devices", result.stdout)


if __name__ == "__main__":
    unittest.main()
