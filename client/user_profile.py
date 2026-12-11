"""Atomic per-user UI preferences and per-file reading state."""
import json
import os
import re
import sqlite3
import time
import sys
from contextlib import closing
from pathlib import Path


def default_directory():
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "Logbat"
    if os.name == "nt":
        return Path(os.environ.get("LOCALAPPDATA", Path.home())) / "Logbat"
    return Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "logbat"


class UserProfile:
    def __init__(self, directory):
        directory.mkdir(parents=True, exist_ok=True)
        self.path = directory / "preferences.sqlite3"
        self.diagnostic = None
        try:
            self.initialize()
        except sqlite3.DatabaseError as exc:
            if getattr(exc, "sqlite_errorcode", None) not in (sqlite3.SQLITE_CORRUPT, sqlite3.SQLITE_NOTADB):
                raise
            damaged = self.path
            self.path = directory / "preferences-recovered.sqlite3"
            self.initialize()
            self.diagnostic = f"配置文件损坏，原文件保存在 {damaged}，新设置将写入 {self.path.name}"

    def initialize(self):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("CREATE TABLE IF NOT EXISTS preferences (key TEXT PRIMARY KEY, value TEXT NOT NULL)")

    def get(self, key=None):
        with closing(sqlite3.connect(self.path)) as db:
            rows = (db.execute("SELECT key, value FROM preferences") if key is None else
                    db.execute("SELECT key, value FROM preferences WHERE key=?", (key,)))
            result = {}
            for name, value in rows:
                try:
                    result[name] = json.loads(value)
                except (TypeError, ValueError):
                    self.diagnostic = f"无法读取配置项 {name}，已跳过。原记录保存在 {self.path}"
            return result

    def set(self, key, value):
        if not isinstance(key, str) or not re.fullmatch(r"presets|colors|prefs|adbPath|commands|file\.[0-9a-f]{64}", key):
            raise ValueError("未知的偏好设置项")
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("INSERT INTO preferences VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                       (key, json.dumps(value, ensure_ascii=False, allow_nan=False)))

    def remember_file(self, path):
        with closing(sqlite3.connect(self.path)) as db, db:
            db.execute("CREATE TABLE IF NOT EXISTS recent_files (id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL, last_used INTEGER NOT NULL)")
            db.execute("INSERT INTO recent_files(path,last_used) VALUES (?,?) ON CONFLICT(path) DO UPDATE SET last_used=excluded.last_used",
                       (str(path), time.time_ns()))
            record = db.execute("SELECT id FROM recent_files WHERE path=?", (str(path),)).fetchone()
            db.execute("DELETE FROM recent_files WHERE id NOT IN (SELECT id FROM recent_files ORDER BY last_used DESC LIMIT 30)")
        return str(record[0])

    def recent_files(self):
        with closing(sqlite3.connect(self.path)) as db:
            table = db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='recent_files'").fetchone()
            if not table:
                return []
            return [{"nativeId": str(i), "name": Path(p).name, "path": p}
                    for i,p in db.execute("SELECT id,path FROM recent_files ORDER BY last_used DESC")]
