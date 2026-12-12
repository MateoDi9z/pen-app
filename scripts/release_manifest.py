"""Genera latest.json solo cuando están presentes los seis paquetes y sus firmas."""
import json
import sys
from pathlib import Path

directory, repository, version = sys.argv[1:]
root = Path(directory)
platforms = {}
for system, suffix in (("darwin", ".app.tar.gz"), ("windows", "-setup.exe"), ("linux", ".AppImage")):
    for arch in ("x86_64", "aarch64"):
        name = f"PENAPP-{arch}{suffix}"
        signature = (root / (name + ".sig")).read_text().strip()
        if not signature or not (root / name).stat().st_size:
            sys.exit(f"Paquete o firma vacíos: {name}")
        platforms[f"{system}-{arch}"] = {
            "url": f"https://github.com/{repository}/releases/download/v{version}/{name}",
            "signature": signature,
        }
(root / "latest.json").write_text(json.dumps({"version": version, "platforms": platforms}, indent=2) + "\n")
