"""Build and archive the native WebView host with its Rust helper on the target OS."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from bundle_adb import stage_adb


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
    platform = {"win32": "win", "darwin": "darwin"}[sys.platform]
    args.extend(["--icon", str(here / ("Logbat.icns" if platform == "darwin" else "Logbat.ico"))])
    stage = root / "build" / "platform-tools" / platform
    for binary in stage_adb(platform, stage, os.environ.get("LOGBAT_PLATFORM_TOOLS_ZIP")):
        args.extend(["--add-binary", str(binary) + os.pathsep + "platform-tools"])
    for notice in ("NOTICE.txt", "source.properties"):
        args.extend(["--add-data", str(stage / notice) + os.pathsep + "licenses/android"])
    if sys.platform == "darwin":
        args.extend(["--osx-bundle-identifier", "com.logbat.desktop"])
    for name in ("index.html", "style.css", "icons.js", "boot.js", "app.js", "capture.js", "paint.js"):
        args.extend(["--add-data", str(here / name) + os.pathsep + "."])
    subprocess.run([*args, str(here / "native_smoke.py")], cwd=root, check=True)
    dist = root / "dist"
    if sys.platform == "darwin":
        # ditto keeps the app's executable modes, framework symlinks and bundle structure.
        subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", "--keepParent",
                        str(dist / "Logbat.app"), str(dist / "Logbat-macOS.zip")], check=True)
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            subprocess.run(["ditto", str(dist / "Logbat.app"), str(folder / "Logbat.app")], check=True)
            (folder / "Applications").symlink_to("/Applications")
            subprocess.run(["hdiutil", "create", "-ov", "-format", "UDZO", "-volname", "Logbat",
                            "-srcfolder", tmp, str(dist / "Logbat.dmg")], check=True)
    elif os.name == "nt":
        shutil.make_archive(str(dist / "Logbat-Windows"), "zip", root_dir=dist, base_dir="Logbat")


if __name__ == "__main__":
    main()
