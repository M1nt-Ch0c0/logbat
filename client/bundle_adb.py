"""Stage only the verified ADB client, its USB libraries and attribution at build time."""
import hashlib
from pathlib import Path
import shutil
from urllib.request import urlopen
from zipfile import ZipFile

VERSION = "37.0.3"
PLATFORMS = {
    "darwin": ("df21339b9371fef9b19264404338dc686f59a88a1dce634b963da344909001d6", ("adb",)),
    "win": ("89d108360a3bf2924d3bea837239edaccc22fd6ff5befd3787c4348a9fe4f09d",
            ("adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll")),
}


def stage_adb(platform, directory, archive=None):
    digest, binaries = PLATFORMS[platform]
    directory.mkdir(parents=True, exist_ok=True)
    if archive is None:
        name = f"platform-tools_r{VERSION}-{platform}.zip"
        archive = directory / name
        with urlopen("https://dl.google.com/android/repository/" + name, timeout=90) as source:
            with archive.open("wb") as target:
                shutil.copyfileobj(source, target)
    if hashlib.sha256(Path(archive).read_bytes()).hexdigest() != digest:
        raise ValueError("Android platform-tools checksum mismatch")
    with ZipFile(archive) as src:
        for name in (*binaries, "NOTICE.txt", "source.properties"):
            (directory / name).write_bytes(src.read("platform-tools/" + name))
    (directory / binaries[0]).chmod(0o755)
    return [directory / name for name in binaries]
