"""Protocol/resource regressions for the real local HTTP host and Rust binary."""
import json
import os
from pathlib import Path
import tempfile
import time
import sys
import threading
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from serve import LocalHTTP, Workspace


class HostTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        suffix = ".exe" if os.name == "nt" else ""
        default = Path(__file__).resolve().parents[1] / "target" / "debug" / ("logbat-bridge" + suffix)
        cls.bridge = Path(os.environ.get("LOGBAT_BRIDGE", default)).resolve()
        if not cls.bridge.exists():
            raise RuntimeError("Build logbat-bridge or set LOGBAT_BRIDGE before running host tests")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.workspace = Workspace(self.bridge, Path(tmp.name), Path(tmp.name)/"captures")
        self.addCleanup(self.workspace.close)
        self.server = LocalHTTP(0, self.workspace)
        self.addCleanup(self.server.server_close)
        thread = threading.Thread(target=self.server.serve_forever, kwargs={"poll_interval": .02})
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.shutdown)
        self.headers = {"Origin": self.server.origin, "X-Logbat-Token": self.server.token}

    def request(self, path, body=None, headers=None):
        req = Request(self.server.origin + path, data=body,
                      headers=self.headers if headers is None else headers)
        with urlopen(req, timeout=20) as response:
            return response.read()

    def api(self, op, **fields):
        return json.loads(self.request("/api", json.dumps(dict(fields, op=op)).encode()))

    def test_origin_and_launcher_capability(self):
        for headers in [{"Origin": self.server.origin},
                        {**self.headers, "Origin": "http://localhost"},
                        {**self.headers, "Host": "other.invalid"}]:
            with self.subTest(headers=list(headers)), self.assertRaises(HTTPError) as cm:
                self.request("/upload", b"bytes", headers)
            self.assertEqual(cm.exception.code, 403)
        self.assertEqual(self.workspace.uploads, {})

    def test_upload_is_reusable_and_private_export_is_consumed(self):
        data = b"one\r\ntwo\n"
        token = json.loads(self.request("/upload", data))["file"]
        for _ in range(2):
            session = self.api("open", paths=[token])["session"]
            result = self.api("export", session=session, scope="full", format="raw")
            self.assertEqual(self.request(result["download"]), b"one\ntwo\n")
            with self.assertRaises(HTTPError) as cm:
                self.request(result["download"])
            self.assertEqual(cm.exception.code, 404)
            self.api("close", session=session)

    def test_close_during_download(self):
        token = json.loads(self.request("/upload", b"unchanged\n"))["file"]
        session = self.api("open", paths=[token])["session"]
        url = self.api("export", session=session, scope="full", format="msg")["download"]
        key = url.rsplit("/",1)[1]
        path = self.workspace.downloads[key][1]
        with self.workspace.download(key) as stream:
            self.api("close", session=session)
            self.assertEqual(stream.read(), b"unchanged\n")
        self.assertFalse(path.exists())

    def test_native_recent_reopens_current_bytes_and_preserves_preferences(self):
        path = self.workspace.directory / "路径含空格.log"
        path.write_bytes(b"one\n")
        file = self.workspace.register_native(path)
        self.api("prefsSet", key="adbPath", value="custom path/adb")
        path.write_bytes(b"updated\r\n")
        with self.assertRaises(HTTPError) as exc:
            self.api("open", paths=[file["id"]])
        self.assertEqual(exc.exception.code, 409)
        with tempfile.TemporaryDirectory() as restarted:
            root = Path(restarted)
            second = Workspace(self.bridge, root, root/"captures", self.workspace.profile.path.parent)
            try:
                self.assertEqual(second.dispatch({"op":"prefsGet","key":"adbPath"})["values"]["adbPath"],
                                 "custom path/adb")
                recent, = second.dispatch({"op":"nativeRecent"})["files"]
                reopened = second.dispatch({"op":"nativeReopen","nativeId":recent["nativeId"]})["file"]
                self.assertNotEqual(file["sha256"], reopened["sha256"])
                session = second.dispatch({"op":"open","paths":[reopened["id"]]})["session"]
                result = second.dispatch({"op":"export","session":session,"scope":"full","format":"source"})
                with second.download(result["download"].split("/")[-1]) as original:
                    self.assertEqual(original.read(), b"updated\r\n")
            finally:
                second.close()
        self.assertEqual(path.read_bytes(), b"updated\r\n")

    def test_restart_keeps_parts_and_rejects_stale_request_after_stop(self):
        session = self.api("captureOpen",kind="command",program=sys.executable,
                           args=["-c","print('a\\nb\\nc')"],linesPerPart=1)["session"]
        def finished():
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                status = self.api("captureStatus",session=session,volumeLimit=2)
                if status["state"] == "finished":
                    return status
                time.sleep(.02)
            self.fail("命令未结束")
        first = finished()
        self.assertEqual((first["volumeCount"],first["volumeStart"]), (3,1))
        self.api("captureStop",session=session)
        with self.assertRaises(HTTPError) as exc:
            self.api("captureRestart",session=session,revision=first["revision"])
        self.assertEqual(exc.exception.code, 409)
        revision = self.api("captureStatus",session=session)["revision"]
        self.api("captureRestart",session=session,revision=revision)
        self.assertEqual(finished()["volumeCount"], 6)
        volumes = self.api("captureStatus",session=session,volumeStart=0)["volumes"]
        self.assertNotEqual(volumes[0]["directory"], volumes[3]["directory"])
        self.assertEqual([self.request(v["download"]) for v in volumes], [b"a\n",b"b\n",b"c\n"]*2)

    def test_damaged_profile_preserved_and_clean_profile_isolated(self):
        from user_profile import UserProfile
        root = self.workspace.directory / "damaged"
        root.mkdir()
        corrupt = root / "preferences.sqlite3"
        contents = b"not a SQLite database"
        corrupt.write_bytes(contents)
        profile = UserProfile(root)
        self.assertIn(str(corrupt), profile.diagnostic)
        profile.set("commands", ["one"])
        self.assertEqual(UserProfile(root).get("commands"), {"commands":["one"]})
        self.assertEqual(self.workspace.profile.get("commands"), {})
        self.assertEqual(contents, corrupt.read_bytes())

    def test_invalid_capture_leaves_no_session(self):
        with self.assertRaises(HTTPError) as cm:
            self.api("captureOpen", kind="command", program="unused",
                     args=[], linesPerPart=2, triggers=None)
        self.assertEqual(cm.exception.code, 400)
        self.assertEqual(self.workspace.sessions, {})
        with self.assertRaises(HTTPError):
            self.api("captureOpen", kind="command", program="logbat-missing-command",
                     args=[], linesPerPart=2)
        self.assertEqual(self.workspace.sessions, {})


if __name__ == "__main__":
    unittest.main()
