import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


class Release(unittest.TestCase):
    def test_requires_every_signed_package_before_creating_manifest(self):
        script = Path(__file__).with_name("release_manifest.py")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            expected = {}
            for os, suffix in (("darwin", ".app.tar.gz"), ("windows", "-setup.exe"), ("linux", ".AppImage")):
                for arch in ("x86_64", "aarch64"):
                    name = f"PENAPP-{arch}{suffix}"
                    (root / name).write_bytes(b"paquete")
                    (root / (name + ".sig")).write_text("firma-" + name)
                    expected[f"{os}-{arch}"] = {
                        "signature": "firma-" + name,
                        "url": f"https://github.com/example/app/releases/download/v1.2.3/{name}",
                    }
            args = [sys.executable, str(script), str(root), "example/app", "1.2.3"]
            subprocess.run(args, check=True)
            manifest = root / "latest.json"
            self.assertEqual(json.loads(manifest.read_text()), {"version": "1.2.3", "platforms": expected})
            manifest.unlink()
            (root / "PENAPP-aarch64-setup.exe.sig").unlink()
            self.assertNotEqual(subprocess.run(args, capture_output=True).returncode, 0)
            self.assertFalse(manifest.exists())
