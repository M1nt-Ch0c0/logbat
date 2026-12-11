"""Build and archive the native WebView host with its Rust helper on the target OS."""
import os
from pathlib import Path
import shutil
import subprocess
import sys


def main():
    here = Path(__file__).resolve().parent
    root = here.parent
    suffix = ".exe" if os.name == "nt" else ""
    bridge = root / "target" / "release" / ("logbat-bridge" + suffix)
    if not bridge.is_file():
        raise SystemExit("Build logbat-bridge --release first")
    args = [sys.executable, "-m", "PyInstaller", "--noconfirm", "--clean",
            "--windowed", "--onedir", "--name", "Logbat",
            "--collect-all", "webview", "--hidden-import", "webview",
            "--add-binary", str(bridge) + os.pathsep + "."]
    for name in ("index.html", "style.css", "icons.js", "boot.js", "app.js", "capture.js", "paint.js"):
        args.extend(["--add-data", str(here / name) + os.pathsep + "."])
    subprocess.run([*args, str(here / "native_smoke.py")], cwd=root, check=True)
    dist = root / "dist"
    if sys.platform == "darwin":
        # ditto keeps the app's executable modes, framework symlinks and bundle structure.
        subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", "--keepParent",
                        str(dist / "Logbat.app"), str(dist / "Logbat-macOS.zip")], check=True)
    elif os.name == "nt":
        shutil.make_archive(str(dist / "Logbat-Windows"), "zip", root_dir=dist, base_dir="Logbat")


if __name__ == "__main__":
    main()
