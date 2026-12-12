"""Host-side Android discovery and recording lifecycle for the local client."""
import hashlib
import os
import re
import subprocess
import sys
import tempfile
from functools import lru_cache
from pathlib import Path


def bundled_adb():
    if not getattr(sys, "frozen", False):
        return None
    name = "adb.exe" if os.name == "nt" else "adb"
    return Path(__file__).resolve().parent / "platform-tools" / name


@lru_cache(maxsize=1)
def windows_adb(executable, cache):
    # The shared adb server can outlive Logbat. Keep its image out of the
    # portable folder so updates work without killing another tool's server.
    files = {}
    digest = hashlib.sha256()
    for name in ("adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll"):
        content = executable.with_name(name).read_bytes()
        files[name] = content
        digest.update(hashlib.sha256(content).digest())
    folder = cache / digest.hexdigest()[:24]
    folder.mkdir(parents=True, exist_ok=True)
    for name, content in files.items():
        target = folder / name
        if target.is_file() and target.read_bytes() == content:
            continue
        with tempfile.TemporaryDirectory(dir=folder) as tmp:
            staged = Path(tmp) / name
            staged.write_bytes(content)
            try:
                staged.replace(target)
            except PermissionError:
                if not target.is_file() or target.read_bytes() != content:
                    raise
    return folder / "adb.exe"


def resolve_adb(preference):
    if preference and preference != "adb":
        return preference
    # Never silently run a different adb from PATH in a packaged client.
    executable = bundled_adb()
    if executable is None:
        return "adb"
    if not executable.is_file():
        raise ValueError("内置 ADB 缺失，请重新安装或选择其他 ADB。")
    if os.name == "nt" and executable.name == "adb.exe":
        from user_profile import default_directory
        executable = windows_adb(executable, default_directory() / "platform-tools")
    return str(executable)


def adb(*args, program="adb"):
    try:
        result = subprocess.run([program, *args], capture_output=True, timeout=12,
                                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    except FileNotFoundError:
        raise ValueError("找不到 ADB，请检查高级设置中的路径。") from None
    except subprocess.TimeoutExpired:
        raise ValueError("设备响应超时") from None
    if result.returncode:
        raise ValueError(result.stderr.decode(errors="replace").strip() or "adb 请求失败")
    return result.stdout.decode(errors="replace")


def devices(program="adb"):
    found = []
    for line in adb("devices", "-l", program=program).splitlines()[1:]:
        words = line.split()
        if len(words) >= 2:
            model = next((w[6:] for w in words[2:] if w.startswith("model:")), "")
            found.append({"serial": words[0], "state": words[1], "model": model})
    return found


def packages(serial, program="adb"):
    if not isinstance(serial, str) or not serial:
        raise ValueError("请选择设备")
    output = adb("-s", serial, "shell", "pm", "list", "packages", "-U", program=program)
    entries = re.findall(r"^package:([^\s]+)\s+uid:(\d+)\s*$", output, re.MULTILINE)
    return [{"name": name, "uid": int(uid)} for name, uid in sorted(entries)]


def processes(serial, program):
    rows = adb("-s", serial, "shell", "ps", program=program).splitlines()
    if not rows:
        raise ValueError("进程列表为空")
    header = rows[0].split()
    if "PID" not in header:
        raise ValueError("设备缺少 PID 列")
    pid_index = header.index("PID")
    name_index = next((header.index(k) for k in ("NAME","CMD","COMMAND","CMDLINE") if k in header), None)
    if name_index is None:
        raise ValueError("设备缺少进程名称列")
    user_index = header.index("USER") if "USER" in header else None
    entries = []
    for row in rows[1:]:
        fields = row.split()
        if len(fields) <= max(pid_index,name_index,user_index or 0) or not fields[pid_index].isdecimal():
            continue
        entries.append({"name":fields[name_index], "pid":int(fields[pid_index]),
                        "user":fields[user_index] if user_index is not None else ""})
    return entries


def package_details(serial, program):
    entries = packages(serial, program)
    by_name = {p["name"]: p for p in entries}
    for package in entries:
        package["processes"] = []
    try:
        for process in processes(serial, program):
            package = by_name.get(process["name"].split(":",1)[0])
            if package is not None:
                package["processes"].append(process)
        return {"packages": entries}
    except ValueError as exc:
        return {"packages": entries, "processError": str(exc)}


def start_request(data, directory, adb_program="adb"):
    kind = data.get("kind")
    if kind == "file":
        path = Path(str(data.get("path", ""))).expanduser()
        if not path.is_file():
            raise ValueError("跟随路径必须是现有的普通文件")
        return {"kind": kind, "path": str(path.resolve())}, path.name
    count = data.get("linesPerPart")
    if type(count) is not int or count < 0 or count > 2**53 - 1:
        raise ValueError("每卷行数必须为非负整数，0 表示单卷")
    prefix = data.get("prefix", "logbat")
    if not isinstance(prefix, str) or not prefix.strip():
        raise ValueError("请填写录制目录前缀")
    request = {"kind": kind, "linesPerPart": count, "directory": str(directory), "prefix": prefix}
    if kind == "command":
        program, args = data.get("program"), data.get("args")
        if not isinstance(program, str) or not program.strip():
            raise ValueError("请指定可执行程序")
        if not isinstance(args, list) or not all(isinstance(a, str) for a in args):
            raise ValueError("命令参数需要字符串数组")
        request.update(program=program, args=args)
        name = Path(program).name
    elif kind == "adb":
        serial, package = data.get("serial"), data.get("package")
        if not any(d["serial"] == serial and d["state"] == "device" for d in devices(adb_program)):
            raise ValueError("所选设备当前不可用")
        fmt = data.get("logcatFormat", "threadtime")
        if fmt not in ("threadtime", "time"):
            raise ValueError("未知的 logcat 格式")
        args = ["logcat", "-v", fmt]
        selected = data.get("packages", [package] if package else [])
        if not isinstance(selected, list) or not all(isinstance(p, str) and p for p in selected):
            raise ValueError("请选择有效包名")
        if selected:
            known = {p["name"]: p["uid"] for p in packages(serial, adb_program)}
            if any(p not in known for p in selected):
                raise ValueError("无法确定所选应用的 UID")
            args.append("--uid=" + ",".join(str(n) for n in sorted({known[p] for p in selected})))
        if adb_program == "adb":
            request.update(serial=serial, args=args)
        else:
            request.update(kind="command", program=adb_program, args=["-s", serial, *args])
        name = ", ".join(selected) or serial
    else:
        raise ValueError("未知的采集来源")
    directory.mkdir(parents=True, exist_ok=True)
    return request, name


class Recording:
    """A live source may start several recordings while retaining one result tab."""

    def __init__(self, root, config, adb_program):
        self.root = root
        self.config = config
        self.adb_program = adb_program
        self.revision = 0
        self.parts = {}

    def observe(self, folder):
        if folder:
            path = Path(folder).resolve()
            if not path.is_relative_to(self.root):
                raise ValueError("采集目录不在所选根目录中")
            self.parts.setdefault(path, 0)

    @staticmethod
    def part(folder, number):
        return folder / f"part-{number:020}.log"

    def refresh(self):
        # Only the newest directory is still being written. Rust publishes
        # consecutive part numbers atomically after all data is durable.
        if not self.parts:
            return
        folder = next(reversed(self.parts))
        low = self.parts[folder]
        step = 1
        while self.part(folder, low + step).is_file():
            low += step
            step *= 2
        high = low + step
        while low + 1 < high:
            middle = (low + high) // 2
            if self.part(folder, middle).is_file():
                low = middle
            else:
                high = middle
        self.parts[folder] = low

    def page(self, start, limit):
        self.refresh()
        count = sum(self.parts.values())
        start = max(0, count - limit) if start is None else min(count, start)
        paths = []
        offset = 0
        for folder, size in self.parts.items():
            for index in range(max(0, start-offset), min(start+limit-offset, size)):
                path = self.part(folder, index + 1)
                if path.is_file() and not path.is_symlink() and path.parent.resolve() == folder:
                    paths.append(path)
            offset += size
            if offset >= start + limit:
                break
        return count, start, paths
