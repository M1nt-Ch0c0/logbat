"""Run the Logbat browser client against the local Rust backend."""
import argparse
import base64
import hmac
import hashlib
import json
import os
import re
import stat
import sys
from pathlib import Path
import secrets
import subprocess
import tempfile
import threading
import webbrowser
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import quote, unquote, urlsplit


import capture
from user_profile import UserProfile, default_directory


CLIENT = Path(__file__).resolve().parent
API_LIMIT = 1024 * 1024
# System MIME associations (notably the Windows registry) can label JS as
# plain text, which browsers correctly refuse to execute under nosniff.
ASSET_TYPES = {".html": "text/html", ".js": "text/javascript", ".css": "text/css"}


def export_filename(data):
    # This is just the suggested download name, never a local filesystem path.
    name = data.get("name")
    if not isinstance(name, str) or not name:
        return "logbat-export.log"
    name = name.replace("\\", "/").rsplit("/", 1)[-1]
    stem = re.sub(r'[<>:"|?*\x00-\x1f\x7f]', "_", Path(name).stem).strip(" .")
    stem = stem.encode("utf-8", "replace")[:220].decode("utf-8", "ignore") or "logbat"
    suffix = "source" if data.get("format") == "source" else data.get("scope")
    if suffix not in ("source", "full", "filtered", "bookmarks"):
        suffix = "export"
    return f"{stem}-{suffix}.log"


class RequestError(Exception):
    def __init__(self, status, message):
        super().__init__(message)
        self.status = status


class Workspace:
    def __init__(self, bridge, directory, capture_dir, profile_dir=None):
        self.profile = UserProfile(profile_dir or directory / "profile")
        self.capture_dir = capture_dir
        self.volume_secret = secrets.token_bytes(32)
        self.recordings = {}
        self.exiting = False
        self.directory = directory
        self.process = subprocess.Popen(
            [str(bridge)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            encoding="utf-8", errors="strict", cwd=directory,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        self.lock = threading.RLock()
        self.upload_names = {}
        self.uploads = {}
        self.native_picker = None
        self.native_versions = {}
        self.startup_files = []
        self.sessions = {}
        self.downloads = {}
        self.readers = {}
        self.deferred_deletes = set()

    def prepare_exit(self):
        with self.lock:
            self.exiting = True
            for session, recording in self.recordings.items():
                recording.revision += 1
                status = self.rpc({"op":"captureStop","session":session})
                if not status.get("ok") or not status.get("canClose"):
                    self.exiting = False
                    return False
        return True

    def close(self):
        with self.lock:
            if not self.exiting:
                if not self.prepare_exit():
                    print("采集有未确认写入，请检查录制目录。", file=sys.stderr)
            self.process.stdin.close()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
            self.process.stdout.close()

    def rpc(self, data):
        try:
            self.process.stdin.write(json.dumps(data, ensure_ascii=True) + "\n")
            self.process.stdin.flush()
            response = self.process.stdout.readline()
            if not response:
                raise BrokenPipeError()
            return json.loads(response)
        except (BrokenPipeError, ValueError, OSError) as exc:
            raise RequestError(503, "Rust 后端连接已中断") from exc

    def upload(self, stream, length, filename):
        token = secrets.token_hex(16)
        path = self.directory / token
        digest = hashlib.sha256()
        try:
            with path.open("xb") as target:
                remaining = length
                while remaining:
                    chunk = stream.read(min(remaining, 1024 * 1024))
                    if not chunk:
                        raise RequestError(400, "文件传输提前结束")
                    target.write(chunk)
                    digest.update(chunk)
                    remaining -= len(chunk)
            with self.lock:
                self.uploads[token] = path
                self.upload_names[token] = filename
        except BaseException:
            path.unlink(missing_ok=True)
            raise
        return {"ok": True, "file": token, "name": filename, "size": length,
                "sha256": digest.hexdigest()}

    @staticmethod
    def file_stamp(info):
        return (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns)

    def register_native(self, pathname):
        path = Path(pathname).expanduser().resolve(strict=True)
        if not path.is_file():
            raise RequestError(400, "选择的来源不是普通文件")
        digest = hashlib.sha256()
        with path.open("rb") as source:
            stamp = self.file_stamp(os.fstat(source.fileno()))
            while chunk := source.read(1024 * 1024):
                digest.update(chunk)
        if self.file_stamp(path.stat()) != stamp:
            raise RequestError(409, "文件在读取期间发生变化，请使用跟随文件")
        token = secrets.token_hex(16)
        native_id = self.profile.remember_file(path)
        with self.lock:
            self.uploads[token] = path
            self.native_versions[token] = stamp
            self.upload_names[token] = str(path)
        return {"id": token, "name": path.name, "size": stamp[2], "sha256": digest.hexdigest(),
                "nativeId": native_id, "path": str(path)}

    def dispatch(self, data):
        if not isinstance(data, dict):
            raise RequestError(400, "请求必须为 JSON 对象")
        # Whitelist every operation exposed to the browser. Only this service
        # selects filesystem paths for the bridge.
        op = data.get("op")
        if op == "startupFiles":
            with self.lock:
                files, self.startup_files = self.startup_files, []
            return {"ok": True, "files": files}
        if op == "nativePick":
            if self.native_picker is None:
                raise RequestError(400, "选择本机路径需要桌面窗口")
            return {"ok": True, "files": self.native_picker()}
        if op == "nativeRecent":
            return {"ok": True, "files": self.profile.recent_files()}
        if op == "nativeReopen":
            # An open tab can outlive the 30 most recent entries. Resolve its
            # workspace handle, never a path supplied by the client.
            if "fileId" in data:
                token = data["fileId"]
                with self.lock:
                    if not isinstance(token, str) or token not in self.native_versions:
                        raise RequestError(404, "没有此本机文件")
                    path = self.uploads[token]
                return {"ok": True, "file": self.register_native(path)}
            match = next((f for f in self.profile.recent_files() if f["nativeId"] == data.get("nativeId")), None)
            if match is None:
                raise RequestError(404, "没有此最近文件")
            return {"ok": True, "file": self.register_native(match["path"])}
        if op == "parseLognoteFilter":
            with self.lock:
                return self.rpc(data)
        if op == "recentEntries":
            if not isinstance(data.get("xml"), str):
                raise RequestError(400, "需要 XML 文本")
            with self.lock:
                return self.rpc({"op": op, "xml": data["xml"]})
        if op == "prefsGet":
            key = data.get("key")
            if key is not None and not isinstance(key, str):
                raise RequestError(400, "设置名称无效")
            return {"ok": True, "values": self.profile.get(key), "nativePicker": self.native_picker is not None,
                    "diagnostic": self.profile.diagnostic}
        if op == "prefsSet":
            try:
                self.profile.set(data.get("key"), data.get("value"))
            except ValueError as exc:
                raise RequestError(400, str(exc)) from exc
            return {"ok": True}
        if op == "captureConfig":
            return {"ok":True,"directory":str(self.capture_dir),
                    "bundledAdb":capture.bundled_adb() is not None,
                    "adbPath":self.profile.get("adbPath").get("adbPath") or "adb"}
        if op == "captureProcesses":
            session = data.get("session")
            with self.lock:
                recording = self.recordings.get(session)
                if recording is None or recording.config.get("kind") != "adb":
                    raise RequestError(400, "当前来源没有设备进程列表")
                status = self.rpc({"op":"captureStatus", "session":session})
                revision, key = recording.revision, status.get("sourceKey")
            try:
                rows = capture.processes(recording.config["serial"], recording.adb_program)
            except (ValueError,OSError) as exc:
                raise RequestError(400, str(exc)) from exc
            with self.lock:
                if self.recordings.get(session) is not recording or recording.revision != revision:
                    raise RequestError(409, "进程查询期间采集来源已改变")
                result = self.rpc({"op":"setProcesses", "session":session, "sourceKey":key,
                                   "processes":{str(row["pid"]):row["name"] for row in rows}})
                return dict(result, processes=rows, sourceKey=key)
        if op in ("captureRestart","captureSwitchFormat"):
            session = data.get("session")
            with self.lock:
                recording = self.recordings.get(session)
                if not recording:
                    raise RequestError(404, "采集来源已关闭")
                revision = recording.revision
                if revision != data.get("revision"):
                    raise RequestError(409, "采集状态已改变")
                previous = self.rpc({"op":"captureStatus", "session":session})
                config = recording.config.copy()
                if op == "captureSwitchFormat":
                    if config.get("kind") != "adb" or data.get("logcatFormat") not in ("threadtime","time"):
                        raise RequestError(400, "所选来源或格式不适用")
                    config["logcatFormat"] = data["logcatFormat"]
                elif previous.get("state") not in ("stopped","finished","failed") or previous.get("pendingBytes"):
                    raise RequestError(409, "来源仍在运行或有待写入数据")
                recording.refresh()
            try:
                request, _ = capture.start_request(config, recording.root, recording.adb_program)
            except (OSError, ValueError) as exc:
                raise RequestError(400, str(exc)) from exc
            with self.lock:
                if self.recordings.get(session) is not recording or recording.revision != revision:
                    raise RequestError(409, "已取消重启")
                if op == "captureSwitchFormat":
                    stopped = self.rpc({"op":"captureStop","session":session})
                    recording.revision += 1
                    if not stopped.get("ok") or stopped.get("pendingBytes") or stopped.get("state") == "blocked":
                        raise RequestError(409, "分卷有待确认写入，请先重试")
                    recording.refresh()
                    recording.config = config
                result = self.rpc(dict(request, op="captureStart", session=session))
                if result.get("ok"):
                    recording.revision += 1
                    recording.observe(result.get("directory"))
                    if config.get("kind") == "adb":
                        self.rpc({"op":"format","session":session,"format":config.get("logcatFormat","threadtime")})
                return dict(result, revision=recording.revision)
        if op in ("devices", "packages", "captureOpen"):
            adb_program = self.profile.get("adbPath").get("adbPath") or "adb"
            if not isinstance(adb_program, str):
                raise RequestError(400, "adb 路径无效")
            try:
                if "adbPath" in data and data["adbPath"] != adb_program:
                    raise ValueError("adb 路径已改变，请重新刷新设备")
                if op != "captureOpen" or data.get("kind") == "adb":
                    adb_program = capture.resolve_adb(adb_program)
                if op == "devices":
                    return {"ok": True, "devices": capture.devices(adb_program)}
                if op == "packages":
                    return dict(ok=True, **capture.package_details(data.get("serial"), adb_program))
                supplied = data.get("directory")
                if supplied is not None and not isinstance(supplied, str):
                    raise ValueError("保存目录需要有效路径")
                base = Path(supplied or self.capture_dir).expanduser().resolve()
                request, name = capture.start_request(data, base, adb_program)
            except (ValueError, OSError) as exc:
                raise RequestError(400, str(exc)) from exc
            triggers = data.get("triggers", [])
            if not isinstance(triggers, list) or not all(isinstance(r, dict) for r in triggers):
                raise RequestError(400, "触发器配置需要对象列表")
            with self.lock:
                if self.exiting:
                    raise RequestError(409, "工作区正在退出")
                opened = self.rpc({"op": "new"})
                if not opened.get("ok"):
                    return opened
                session = opened["session"]
                self.sessions[session] = []
                try:
                    result = {"ok": True}
                    for rule in triggers:
                        result = self.rpc(dict(rule, op="triggerAdd", session=session))
                        if not result.get("ok"):
                            break
                    if result.get("ok"):
                        result = self.rpc(dict(request, op="captureStart", session=session))
                except BaseException:
                    self.dispatch({"op": "close", "session": session})
                    raise
                if not result.get("ok"):
                    self.dispatch({"op": "close", "session": session})
                    return result
                if data.get("kind") == "adb" and data.get("logcatFormat") == "time":
                    self.rpc({"op":"format","session":session,"format":"time"})
                recording = capture.Recording(base, data, adb_program)
                recording.observe(result.get("directory"))
                self.recordings[session] = recording
                return dict(opened, name=name)
        if op not in ("open", "filter", "page", "export", "close", "find", "bookmark",
                      "format", "captureStatus", "captureStop", "captureResume", "triggerAdd", "triggerSet",
                      "triggerDelete", "triggers", "sources", "lineChunk", "importRecent", "previewFilter", "previewFormat", "capturePause"):
            raise RequestError(400, "未知的工作区操作")
        with self.lock:
            if op == "open":
                ids = data.get("paths")
                if not isinstance(ids, list) or not ids or not all(
                    isinstance(i, str) and i in self.uploads for i in ids
                ):
                    raise RequestError(400, "请选择已上传的文件")
                if len(set(ids)) != len(ids):
                    raise RequestError(400, "同一个上传标识出现多次")
                paths = [self.uploads[i] for i in ids]
                result = self.rpc({"op": op, "paths": [str(p) for p in paths],
                                   "names": [self.upload_names[i] for i in ids]})
                if result.get("ok"):
                    try:
                        unchanged = all(i not in self.native_versions or
                                        self.file_stamp(self.uploads[i].stat()) == self.native_versions[i]
                                        for i in ids)
                    except OSError:
                        unchanged = False
                    if not unchanged:
                        self.rpc({"op":"close","session":result["session"]})
                        raise RequestError(409, "文件已改变，请从最近来源重新打开")
                    # Uploaded source handles also back Recent and Append. They
                    # live for the workspace lifetime, independently of a tab.
                    self.sessions[result["session"]] = []
                return result
            session = data.get("session")
            if not isinstance(session, str) or session not in self.sessions:
                raise RequestError(404, "文件已关闭或不存在")
            if op == "export":
                token = secrets.token_hex(16)
                path = self.directory / token
                try:
                    result = self.rpc({
                        "op": op, "session": session, "scope": data.get("scope"),
                        "format": data.get("format"), "path": str(path),
                        "sourceKey": data.get("sourceKey"),
                    })
                    if result.get("ok"):
                        result["filename"] = export_filename(data)
                        self.register_download(token, session, path, result["filename"], temporary=True)
                        result["download"] = "/download/" + token
                        return result
                except BaseException:
                    path.unlink(missing_ok=True)
                    raise
                path.unlink(missing_ok=True)
                return result
            if op in ("captureStatus","captureStop"):
                start, limit = data.get("volumeStart"), data.get("volumeLimit",100)
                if ((start is not None and (type(start) is not int or start < 0)) or
                        type(limit) is not int or not 1 <= limit <= 200):
                    raise RequestError(400,"分卷页码或页长无效")
                if op == "captureStop" and session in self.recordings:
                    self.recordings[session].revision += 1
            result = self.rpc(data)
            if op in ("captureStatus", "captureStop") and result.get("ok"):
                recording = self.recordings[session]
                count, start, paths = recording.page(start, limit)
                result.update(volumes=[],volumeCount=count,volumeStart=start,revision=recording.revision)
                if recording.config.get("kind") == "adb":
                    result["logcatFormat"] = recording.config.get("logcatFormat","threadtime")
                for path in paths:
                    info = path.lstat()
                    if not stat.S_ISREG(info.st_mode):
                        continue
                    payload = json.dumps([session, path.parent.name, path.name, self.file_stamp(info)],
                                         separators=(",", ":")).encode()
                    signature = hmac.digest(self.volume_secret, payload, "sha256")
                    token = "v." + base64.urlsafe_b64encode(signature + payload).decode()
                    result["volumes"].append({"name": path.name, "directory": path.parent.name,
                        "bytes": info.st_size, "download": "/download/" + token})
            if op == "close" and result.get("ok"):
                self.recordings.pop(session, None)
                for token, item in list(self.downloads.items()):
                    if item[0] == session:
                        self.retire_download(token)
                for path in self.sessions.pop(session):
                    path.unlink(missing_ok=True)
            return result

    def register_download(self, token, session, path, filename, temporary):
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode):
            raise RequestError(409, "下载文件已改变")
        self.downloads[token] = (session, path, temporary, info, filename)

    def retire_download(self, token):
        item = self.downloads.pop(token, None)
        if item and item[2]:
            if self.readers.get(token):
                self.deferred_deletes.add(item[1])
            else:
                item[1].unlink(missing_ok=True)

    def open_volume(self, token):
        try:
            raw = base64.b64decode(token[2:], altchars=b"-_", validate=True)
            signature, payload = raw[:32], raw[32:]
            if not hmac.compare_digest(signature, hmac.digest(self.volume_secret, payload, "sha256")):
                raise ValueError
            session, folder, name, stamp = json.loads(payload)
            recording = self.recordings[session]
            directory = recording.root / folder
            if directory not in recording.parts or directory.resolve() != directory:
                raise ValueError
            path = directory / name
            if path.is_symlink():
                raise ValueError
            stream = path.open("rb")
        except (KeyError, OSError, TypeError, ValueError):
            raise RequestError(404, "该录制分卷已不可用") from None
        if self.file_stamp(os.fstat(stream.fileno())) != tuple(stamp):
            stream.close()
            raise RequestError(409, "该录制分卷已改变")
        return stream

    @contextmanager
    def download(self, token, *, with_name=False):
        if token.startswith("v."):
            with self.lock:
                stream = self.open_volume(token)
            with stream:
                yield (stream, Path(stream.name).name) if with_name else stream
            return
        with self.lock:
            if token not in self.downloads:
                raise RequestError(404, "下载文件不存在")
            _, path, temporary, expected, filename = self.downloads[token]
            stream = path.open("rb")
            current = os.fstat(stream.fileno())
            if not os.path.samestat(current, expected) or current.st_size != expected.st_size:
                stream.close()
                raise RequestError(409, "下载文件已改变")
            self.readers[token] = self.readers.get(token, 0) + 1
        try:
            yield (stream, filename) if with_name else stream
            with self.lock:
                if temporary:
                    self.retire_download(token)
        finally:
            with self.lock:
                stream.close()
                self.readers[token] -= 1
                if self.readers[token] == 0:
                    del self.readers[token]
                    if path in self.deferred_deletes:
                        path.unlink(missing_ok=True)
                        self.deferred_deletes.remove(path)


class NativePicker:
    def __init__(self, workspace, webview):
        self._workspace = workspace
        self._webview = webview

    def pick_logs(self):
        selected = self._webview.windows[0].create_file_dialog(
            self._webview.OPEN_DIALOG, allow_multiple=True)
        return [self._workspace.register_native(path) for path in (selected or [])]


class LocalHTTP(ThreadingHTTPServer):
    # Finish handlers before closing Rust and removing the temporary directory.
    daemon_threads = False

    def __init__(self, port, workspace):
        self.workspace = workspace
        super().__init__(("127.0.0.1", port), Handler)
        self.authority = "127.0.0.1:" + str(self.server_port)
        self.origin = "http://" + self.authority
        self.token = secrets.token_hex(32)
        self.launch_url = self.origin + "/#token=" + self.token


class Handler(BaseHTTPRequestHandler):
    def setup(self):
        super().setup()
        self.connection.settimeout(45)

    def log_message(self, message, *args):
        if getattr(self.server, "verbose", False):
            super().log_message(message, *args)

    def headers_for(self, status, mime, size, filename=None):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(size))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("X-Frame-Options", "DENY")
        self.send_header("Content-Security-Policy", "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'")
        self.send_header("Referrer-Policy", "no-referrer")
        if filename:
            fallback = re.sub(r"[^A-Za-z0-9._ -]", "_", filename)
            encoded = quote(filename, safe="")
            self.send_header("Content-Disposition",
                             f'''attachment; filename="{fallback}"; filename*=UTF-8''{encoded}''')
        self.end_headers()

    def respond(self, status, value):
        body = json.dumps(value, ensure_ascii=False).encode("utf-8")
        self.headers_for(status, "application/json; charset=utf-8", len(body))
        self.wfile.write(body)

    def handle_request(self, method):
        try:
            if self.headers.get("Host") != self.server.authority:
                raise RequestError(403, "无效的本地主机")
            if method == "POST":
                if self.headers.get("Origin") != self.server.origin:
                    raise RequestError(403, "请求来源与客户端不一致")
                if not secrets.compare_digest(self.headers.get("X-Logbat-Token", "").encode(), self.server.token.encode()):
                    raise RequestError(403, "请从启动器给出的完整链接打开工作区")
                if self.headers.get("Transfer-Encoding"):
                    raise RequestError(400, "请指定请求长度")
                try:
                    size = int(self.headers["Content-Length"])
                except (TypeError, ValueError):
                    raise RequestError(411, "缺少有效的请求长度") from None
                if size < 0:
                    raise RequestError(400, "无效的请求长度")
                if self.path == "/upload":
                    name = unquote(self.headers.get("X-File-Name", "input.log"))
                    value = self.server.workspace.upload(self.rfile, size, name)
                elif self.path == "/api":
                    if size > API_LIMIT:
                        raise RequestError(413, "请求超过大小限制")
                    try:
                        request = json.loads(self.rfile.read(size))
                    except (UnicodeError, ValueError, RecursionError):
                        raise RequestError(400, "无效的 JSON") from None
                    value = self.server.workspace.dispatch(request)
                else:
                    raise RequestError(404, "未知地址")
                self.respond(200 if value.get("ok") else 422, value)
                return
            path = urlsplit(self.path).path
            if path.startswith("/download/"):
                opened = self.server.workspace.download(path.removeprefix("/download/"), with_name=True)
                mime, attachment = "application/octet-stream", True
            else:
                name = "index.html" if path == "/" else path.removeprefix("/")
                if "/" in name or "\\" in name or Path(name).suffix not in ASSET_TYPES:
                    raise RequestError(404, "未知文件")
                try:
                    opened = (CLIENT / name).open("rb")
                except FileNotFoundError:
                    raise RequestError(404, "未知文件") from None
                mime = ASSET_TYPES[Path(name).suffix] + "; charset=utf-8"
                attachment = False
            with opened as resource:
                stream, filename = resource if attachment else (resource, None)
                remaining = os.fstat(stream.fileno()).st_size
                self.headers_for(200, mime, remaining, filename)
                while remaining:
                    block = stream.read(min(1024 * 1024, remaining))
                    if not block:
                        self.close_connection = True
                        return
                    self.wfile.write(block)
                    remaining -= len(block)
        except RequestError as exc:
            self.respond(exc.status, {"ok": False, "error": str(exc)})
        except (BrokenPipeError, ConnectionResetError):
            pass
        except OSError as exc:
            self.respond(500, {"ok": False, "error": str(exc)})

    def do_GET(self):
        self.handle_request("GET")

    def do_POST(self):
        self.handle_request("POST")


def main():
    suffix = ".exe" if os.name == "nt" else ""
    frozen = getattr(sys, "frozen", False)
    directory = CLIENT if frozen else CLIENT.parent / "target" / "release"
    default = directory / ("logbat-bridge" + suffix)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", type=Path, default=default)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--open-browser", action="store_true")
    parser.add_argument("--capture-dir", type=Path, default=Path.home() / "Logbat Captures")
    parser.add_argument("--desktop", action="store_true", help="使用本机系统 WebView 窗口")
    parser.add_argument("--profile-dir", type=Path, default=default_directory())
    parser.add_argument("files", nargs="*", type=Path, help="启动时打开日志文件")
    args = parser.parse_args()
    if frozen and not args.open_browser:
        args.desktop = True
    if args.desktop:
        try:
            import webview
        except ImportError:
            parser.exit(2, "桌面窗口需要 pywebview。请安装 client/desktop-requirements.txt 中的依赖。\n")
    if not args.bridge.is_file():
        parser.exit(2, "请先运行 cargo build --release -p logbat-session --bin logbat-bridge\n")
    with tempfile.TemporaryDirectory(prefix="logbat-client-") as temp:
        workspace = Workspace(args.bridge.resolve(), Path(temp), args.capture_dir.resolve(), args.profile_dir.resolve())
        try:
            for path in args.files:
                workspace.startup_files.append(workspace.register_native(path))
            with LocalHTTP(args.port, workspace) as server:
                if args.desktop:
                    thread = threading.Thread(target=server.serve_forever)
                    thread.start()
                    try:
                        webview.settings["ALLOW_DOWNLOADS"] = True
                        workspace.native_picker = NativePicker(workspace, webview).pick_logs
                        from desktop import attach
                        window = webview.create_window("Logbat", server.launch_url, width=1280, height=820,
                                                       min_size=(440, 360), text_select=True)
                        attach(window, workspace)
                        window.events.closing += workspace.prepare_exit
                        if sys.platform == "darwin":
                            from mac_window import LOCALIZATION
                            webview.start(localization=LOCALIZATION)
                        else:
                            webview.start()
                    finally:
                        server.shutdown()
                        thread.join()
                    return
                print(server.launch_url, flush=True)
                if args.open_browser:
                    webbrowser.open(server.launch_url)
                try:
                    server.serve_forever()
                except KeyboardInterrupt:
                    pass
        finally:
            workspace.close()


if __name__ == "__main__":
    main()
