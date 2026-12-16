//! 一份正在看的日志。不含窗口。

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use logbat_ingest::CommandOutput;
use logbat_scan::scan_scalar;
use logbat_types::ScanState;
use same_file::Handle;

use crate::format::LogFormat;
use crate::query::Query;

#[derive(Clone, Debug)]
struct Line {
    start: usize,
    end: usize,
    columns: Vec<String>,
    level: Option<u8>,
    pid: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub raw_line: u64,
    pub columns: Vec<String>,
    pub process: Option<String>,
    pub highlights: Vec<(usize, usize)>,
}

#[derive(Clone, Debug, Default)]
pub struct ViewFilter {
    pub show: String,
    pub hide: String,
    pub case_insensitive: bool,
    /// `None` 表示不过滤级别。有值时是最低严重度，1=V … 6=F。未解析行仍然留下。
    pub min_level: Option<u8>,
    /// 列号和这一列必须命中的文本。多列之间是并且。
    pub columns: Vec<(usize, String)>,
    pub packages: Vec<String>,
}

pub struct Trigger {
    pub name: String,
    pub pattern: String,
    pub command: String,
    pub running: bool,
}

pub struct Session {
    bytes: Vec<u8>,
    lines: Vec<Line>,
    format: LogFormat,
    view: ViewFilter,
    filtered: Vec<u32>,
    bookmarks: BTreeSet<u64>,
    bookmarks_only: bool,
    find: Query,
    find_at: Option<u64>,
    processes: HashMap<u32, String>,
    presets: HashMap<String, ViewFilter>,
    scrollback: Option<usize>,
    split_dir: Option<PathBuf>,
    split_seq: u32,
    follow: Option<Follow>,
    child: Option<CommandOutput>,
    partial: Option<Source>,
    triggers: Vec<Trigger>,
    seen_for_trigger: usize,
}

#[derive(PartialEq)]
enum Source {
    File,
    Command,
}

struct Follow {
    path: PathBuf,
    // 同时持有新旧句柄再比较，避免旧文件删除后 inode / 文件 ID 被立即复用。
    handle: Handle,
    len: u64,
    // 轮转前的行不属于当前文件，截断时仍需保留。
    prefix_lines: usize,
}

impl Follow {
    fn open(path: &Path) -> Result<(Self, Vec<u8>), String> {
        let mut handle = Handle::from_path(path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        handle
            .as_file_mut()
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        Ok((
            Self {
                path: path.to_owned(),
                handle,
                len: bytes.len() as u64,
                prefix_lines: 0,
            },
            bytes,
        ))
    }
}

impl Session {
    pub fn new(format: LogFormat) -> Self {
        Self {
            bytes: Vec::new(),
            lines: Vec::new(),
            format,
            view: ViewFilter::default(),
            filtered: Vec::new(),
            bookmarks: BTreeSet::new(),
            bookmarks_only: false,
            find: Query::default(),
            find_at: None,
            processes: HashMap::new(),
            presets: HashMap::new(),
            scrollback: None,
            split_dir: None,
            split_seq: 0,
            follow: None,
            child: None,
            partial: None,
            triggers: Vec::new(),
            seen_for_trigger: 0,
        }
    }

    pub fn set_format(&mut self, format: LogFormat) {
        self.format = format;
        let bytes = self.bytes.clone();
        let ranges: Vec<(usize, usize)> = self.lines.iter().map(|l| (l.start, l.end)).collect();
        for (line, (start, end)) in self.lines.iter_mut().zip(ranges) {
            let (cols, level, pid) = self.format.columns_of(&bytes[start..end]);
            line.columns = cols;
            line.level = level;
            line.pid = pid;
        }
        self.rebuild();
    }

    pub fn columns(&self) -> &[String] {
        &self.format.columns
    }

    pub fn open_file(&mut self, path: &Path) -> Result<(), String> {
        self.open_files(&[path.to_owned()])
    }

    pub fn open_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        // 打开失败时保留当前会话。只跟随最后一个文件。
        let mut inputs = Vec::new();
        let mut next = None;
        if let Some((last, others)) = paths.split_last() {
            for path in others {
                inputs.push(fs::read(path).map_err(|e| e.to_string())?);
            }
            next = Some(Follow::open(last)?);
        }
        self.follow = None;
        self.partial = None;
        self.truncate_lines(0);
        self.find_at = None;
        for bytes in inputs {
            self.ingest(&bytes)?;
        }
        if let Some((mut follow, bytes)) = next {
            follow.prefix_lines = self.lines.len();
            self.follow = Some(follow);
            self.ingest_stream(&bytes, Source::File, false)?;
        }
        Ok(())
    }

    fn truncate_lines(&mut self, count: usize) {
        if let Some(line) = self.lines.get(count) {
            self.bytes.truncate(line.start);
        }
        self.lines.truncate(count);
        self.bookmarks.retain(|&idx| idx < count as u64);
        self.seen_for_trigger = self.seen_for_trigger.min(count);
        self.filtered.retain(|&idx| (idx as usize) < count);
    }

    pub fn append_file(&mut self, path: &Path) -> Result<(), String> {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        self.partial = None;
        self.ingest(&bytes)
    }

    pub fn poll(&mut self) -> Result<u64, String> {
        self.poll_follow()?;
        self.poll_command()?;
        Ok(self.lines.len() as u64)
    }

    /// 等到跟随的文件变长、被换掉，或超时。
    pub fn wait_growth(&mut self, timeout: Duration) -> Result<bool, String> {
        let start = Instant::now();
        let before = self.lines.len();
        loop {
            let changed = self.poll_follow()?;
            let output = self.poll_command()?;
            if changed || output || self.lines.len() != before {
                return Ok(true);
            }
            if start.elapsed() >= timeout {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    pub fn set_scrollback(&mut self, lines: Option<usize>, split_dir: Option<PathBuf>) {
        self.scrollback = lines;
        self.split_dir = split_dir;
        let _ = self.trim();
        self.rebuild();
    }

    pub fn set_filter(&mut self, view: ViewFilter) {
        self.view = view;
        self.find_at = None;
        self.rebuild();
    }

    pub fn save_preset(&mut self, name: impl Into<String>) {
        self.presets.insert(name.into(), self.view.clone());
    }

    pub fn load_preset(&mut self, name: &str) -> Result<(), String> {
        let view = self
            .presets
            .get(name)
            .cloned()
            .ok_or_else(|| format!("no preset {name}"))?;
        self.set_filter(view);
        Ok(())
    }

    pub fn save_view_file(&self, path: &Path) -> Result<(), String> {
        let mut body = String::new();
        body.push_str(&self.view.show);
        body.push('\n');
        body.push_str(&self.view.hide);
        body.push('\n');
        body.push_str(if self.view.case_insensitive { "1" } else { "0" });
        body.push('\n');
        if let Some(level) = self.view.min_level {
            body.push_str(&level.to_string());
        }
        body.push('\n');
        for mark in &self.bookmarks {
            body.push_str(&mark.to_string());
            body.push(',');
        }
        body.push('\n');
        fs::write(path, body).map_err(|e| e.to_string())
    }

    pub fn load_view_file(&mut self, path: &Path) -> Result<(), String> {
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let mut lines = text.lines();
        let mut view = ViewFilter {
            show: lines.next().unwrap_or("").to_string(),
            hide: lines.next().unwrap_or("").to_string(),
            case_insensitive: lines.next().unwrap_or("0") == "1",
            min_level: lines.next().and_then(|s| s.parse().ok()),
            columns: Vec::new(),
            packages: Vec::new(),
        };
        let marks = lines.next().unwrap_or("");
        self.bookmarks.clear();
        for part in marks.split(',') {
            if let Ok(n) = part.parse() {
                self.bookmarks.insert(n);
            }
        }
        let _ = &mut view;
        self.set_filter(view);
        Ok(())
    }

    pub fn set_processes(&mut self, rows: impl IntoIterator<Item = (u32, String)>) {
        self.processes = rows.into_iter().collect();
        self.rebuild();
    }

    pub fn raw_len(&self) -> u64 {
        self.lines.len() as u64
    }

    pub fn kept_len(&self) -> u64 {
        self.filtered.len() as u64
    }

    pub fn go_to(&self, raw: u64) -> Result<Row, String> {
        self.row(raw)
    }

    pub fn first(&self) -> Result<Row, String> {
        let raw = *self.filtered.first().ok_or("empty")?;
        self.row(u64::from(raw))
    }

    pub fn last(&self) -> Result<Row, String> {
        let raw = *self.filtered.last().ok_or("empty")?;
        self.row(u64::from(raw))
    }

    pub fn line_text(&self, raw: u64) -> Result<String, String> {
        let line = self.lines.get(raw as usize).ok_or("out of range")?;
        Ok(String::from_utf8_lossy(&self.bytes[line.start..line.end]).into_owned())
    }

    pub fn toggle_bookmarks(&mut self, raw_lines: &[u64]) {
        for raw in raw_lines {
            if !self.bookmarks.insert(*raw) {
                self.bookmarks.remove(raw);
            }
        }
        if self.bookmarks_only {
            self.rebuild();
        }
    }

    pub fn set_bookmarks_only(&mut self, on: bool) {
        self.bookmarks_only = on;
        self.rebuild();
    }

    pub fn bookmarks(&self) -> impl Iterator<Item = u64> + '_ {
        self.bookmarks.iter().copied()
    }

    pub fn set_find(&mut self, text: impl Into<String>, case_insensitive: bool) {
        self.find = Query {
            text: text.into(),
            case_insensitive,
        };
        self.find_at = None;
    }

    pub fn find_next(&mut self) -> Option<Row> {
        let start = self.find_at.map(|i| i + 1).unwrap_or(0);
        self.find_from(start, true)
    }

    pub fn find_prev(&mut self) -> Option<Row> {
        let end = self.find_at.unwrap_or(self.filtered.len() as u64);
        if end == 0 {
            return None;
        }
        self.find_from(end - 1, false)
    }

    pub fn save_full(&self, path: &Path) -> Result<(), String> {
        self.write_lines(path, 0..self.lines.len())
    }

    pub fn save_filtered(&self, path: &Path) -> Result<(), String> {
        let mut file = File::create(path).map_err(|e| e.to_string())?;
        for idx in &self.filtered {
            let line = &self.lines[*idx as usize];
            file.write_all(&self.bytes[line.start..line.end])
                .map_err(|e| e.to_string())?;
            file.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn list_adb_devices() -> Result<Vec<String>, String> {
        let out = Command::new("adb")
            .arg("devices")
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut devices = Vec::new();
        for line in text.lines().skip(1) {
            let mut cols = line.split_whitespace();
            if let (Some(serial), Some(state)) = (cols.next(), cols.next()) {
                if state == "device" {
                    devices.push(serial.to_string());
                }
            }
        }
        Ok(devices)
    }

    pub fn start_command(&mut self, program: &str, args: &[String]) -> Result<(), String> {
        self.stop_command()?;
        self.child = Some(CommandOutput::start(program, args).map_err(|e| e.to_string())?);
        if self.partial == Some(Source::Command) {
            self.partial = None;
        }
        Ok(())
    }

    pub fn stop_command(&mut self) -> Result<(), String> {
        if let Some(mut child) = self.child.take() {
            let bytes = child.stop().map_err(|e| e.to_string())?;
            self.ingest_stream(&bytes, Source::Command, true)?;
        }
        if self.partial == Some(Source::Command) {
            self.partial = None;
        }
        Ok(())
    }

    /// 命令必须来自可信配置。Unix 使用 sh，Windows 使用 cmd.exe。
    /// 日志内容通过环境变量 LOG_LINE 传递，不要把它拼进命令。
    pub fn add_trigger(
        &mut self,
        name: impl Into<String>,
        pattern: impl Into<String>,
        command: impl Into<String>,
    ) {
        self.triggers.push(Trigger {
            name: name.into(),
            pattern: pattern.into(),
            command: command.into(),
            running: false,
        });
    }

    pub fn start_trigger(&mut self, name: &str) -> Result<(), String> {
        self.trigger_mut(name)?.running = true;
        Ok(())
    }

    pub fn stop_trigger(&mut self, name: &str) -> Result<(), String> {
        self.trigger_mut(name)?.running = false;
        Ok(())
    }

    pub fn delete_trigger(&mut self, name: &str) -> Result<(), String> {
        let before = self.triggers.len();
        self.triggers.retain(|t| t.name != name);
        if self.triggers.len() == before {
            return Err(format!("no trigger {name}"));
        }
        Ok(())
    }

    pub fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }

    /// 对上次检查之后的新行，跑正在启用的触发器。命令通过环境变量 `LOG_LINE` 看到那一行。
    pub fn poll_triggers(&mut self) -> Result<usize, String> {
        let mut fired = 0;
        let from = self.seen_for_trigger.min(self.lines.len());
        let mut jobs = Vec::new();
        for idx in from..self.lines.len() {
            let text =
                String::from_utf8_lossy(&self.bytes[self.lines[idx].start..self.lines[idx].end])
                    .into_owned();
            for trigger in &self.triggers {
                if trigger.running && text.contains(&trigger.pattern) {
                    jobs.push((trigger.command.clone(), text.clone()));
                }
            }
        }
        self.seen_for_trigger = self.lines.len();
        for (command, text) in jobs {
            #[cfg(windows)]
            let mut shell = {
                use std::os::windows::process::CommandExt;
                let mut cmd = Command::new("cmd.exe");
                cmd.args(["/D", "/S", "/C"])
                    .raw_arg(format!("\"{command}\""));
                cmd
            };
            #[cfg(not(windows))]
            let mut shell = {
                let mut sh = Command::new("sh");
                sh.args(["-c", &command]);
                sh
            };
            let status = shell
                .env("LOG_LINE", &text)
                .status()
                .map_err(|e| e.to_string())?;
            if !status.success() {
                return Err(format!("trigger failed: {command}"));
            }
            fired += 1;
        }
        Ok(fired)
    }

    fn trigger_mut(&mut self, name: &str) -> Result<&mut Trigger, String> {
        self.triggers
            .iter_mut()
            .find(|t| t.name == name)
            .ok_or_else(|| format!("no trigger {name}"))
    }

    fn poll_follow(&mut self) -> Result<bool, String> {
        let Some(follow) = &mut self.follow else {
            return Ok(false);
        };
        let mut current = Handle::from_path(&follow.path).map_err(|e| e.to_string())?;
        let replaced = current != follow.handle;
        let file = current.as_file_mut();
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        if !replaced && len == follow.len {
            return Ok(false);
        }
        let truncated = !replaced && len < follow.len;
        let append = !replaced && !truncated;
        let start = if append { follow.len } else { 0 };
        file.seek(SeekFrom::Start(start))
            .map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if replaced {
            follow.prefix_lines = self.lines.len();
        }
        follow.len = start + bytes.len() as u64;
        follow.handle = current;
        let prefix = follow.prefix_lines;
        if truncated {
            self.truncate_lines(prefix);
        }
        self.ingest_stream(&bytes, Source::File, append)?;
        Ok(true)
    }

    fn poll_command(&mut self) -> Result<bool, String> {
        let Some(child) = self.child.as_mut() else {
            return Ok(false);
        };
        let bytes = child.poll().map_err(|e| e.to_string())?;
        self.ingest_stream(&bytes, Source::Command, true)?;
        Ok(!bytes.is_empty())
    }

    fn ingest_stream(&mut self, bytes: &[u8], source: Source, append: bool) -> Result<(), String> {
        if !append {
            self.partial = None;
        }
        if bytes.is_empty() {
            return Ok(());
        }
        // 仅同一来源连续追加时拼接半行，轮转或切换来源时另起一行。
        let merge = self.partial.as_ref() == Some(&source);
        self.partial = (!bytes.ends_with(b"\n")).then_some(source);
        if merge {
            if let Some(line) = self.lines.pop() {
                let mut partial = self.bytes.split_off(line.start);
                partial.extend_from_slice(bytes);
                return self.ingest(&partial);
            }
        }
        self.ingest(bytes)
    }

    fn ingest(&mut self, chunk: &[u8]) -> Result<(), String> {
        if chunk.is_empty() {
            return Ok(());
        }
        let base = self.bytes.len();
        self.bytes.extend_from_slice(chunk);
        let mut spans = Vec::new();
        scan_scalar(base as u64, chunk, ScanState::default(), true, &mut spans);
        for span in spans {
            let start = span.content.start as usize;
            let end = span.content.end as usize;
            let (columns, level, pid) = self.format.columns_of(&self.bytes[start..end]);
            self.lines.push(Line {
                start,
                end,
                columns,
                level,
                pid,
            });
        }
        let result = self.trim();
        self.rebuild();
        result
    }

    fn trim(&mut self) -> Result<(), String> {
        let Some(limit) = self.scrollback else {
            return Ok(());
        };
        while self.lines.len() > limit {
            if let Some(dir) = &self.split_dir {
                let line = &self.lines[0];
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let mut file = loop {
                    let path = dir.join(format!("part-{:04}.log", self.split_seq));
                    self.split_seq = self
                        .split_seq
                        .checked_add(1)
                        .ok_or("split sequence exhausted")?;
                    match File::create_new(path) {
                        Ok(file) => break file,
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                        Err(e) => return Err(e.to_string()),
                    }
                };
                file.write_all(&self.bytes[line.start..line.end])
                    .map_err(|e| e.to_string())?;
                file.write_all(b"\n").map_err(|e| e.to_string())?;
            }
            self.lines.remove(0);
            if let Some(follow) = &mut self.follow {
                follow.prefix_lines = follow.prefix_lines.saturating_sub(1);
            }
            let shift = self
                .lines
                .first()
                .map(|l| l.start)
                .unwrap_or(self.bytes.len());
            self.bytes.drain(..shift);
            for later in &mut self.lines {
                later.start -= shift;
                later.end -= shift;
            }
            let mut next = BTreeSet::new();
            for mark in self.bookmarks.iter().copied() {
                if mark > 0 {
                    next.insert(mark - 1);
                }
            }
            self.bookmarks = next;
            if self.seen_for_trigger > 0 {
                self.seen_for_trigger -= 1;
            }
        }
        Ok(())
    }

    fn rebuild(&mut self) {
        let show = Query {
            text: self.view.show.clone(),
            case_insensitive: self.view.case_insensitive,
        };
        let hide = Query {
            text: self.view.hide.clone(),
            case_insensitive: self.view.case_insensitive,
        };
        let mut filtered = Vec::new();
        for (idx, line) in self.lines.iter().enumerate() {
            if self.bookmarks_only && !self.bookmarks.contains(&(idx as u64)) {
                continue;
            }
            let text = &self.bytes[line.start..line.end];
            if !keep_line(
                line,
                text,
                &self.view,
                &show,
                &hide,
                &self.processes,
                self.format.package_column,
            ) {
                continue;
            }
            filtered.push(idx as u32);
        }
        self.filtered = filtered;
    }

    fn row(&self, raw: u64) -> Result<Row, String> {
        let line = self.lines.get(raw as usize).ok_or("out of range")?;
        let text = &self.bytes[line.start..line.end];
        let process = line.pid.and_then(|pid| self.processes.get(&pid).cloned());
        Ok(Row {
            raw_line: raw,
            columns: line.columns.clone(),
            process,
            highlights: self.find.spans(text),
        })
    }

    fn find_from(&mut self, start: u64, forward: bool) -> Option<Row> {
        if self.filtered.is_empty() || self.find.text.is_empty() {
            return None;
        }
        let mut i = start;
        loop {
            let raw = self.filtered.get(i as usize).copied()?;
            let line = &self.lines[raw as usize];
            let text = &self.bytes[line.start..line.end];
            if self.find.matches(text) {
                self.find_at = Some(i);
                return self.row(u64::from(raw)).ok();
            }
            if forward {
                i += 1;
                if i >= self.filtered.len() as u64 {
                    return None;
                }
            } else if i == 0 {
                return None;
            } else {
                i -= 1;
            }
        }
    }

    fn write_lines(&self, path: &Path, range: std::ops::Range<usize>) -> Result<(), String> {
        let mut file = File::create(path).map_err(|e| e.to_string())?;
        for line in &self.lines[range] {
            file.write_all(&self.bytes[line.start..line.end])
                .map_err(|e| e.to_string())?;
            file.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.stop_command();
    }
}

fn keep_line(
    line: &Line,
    text: &[u8],
    view: &ViewFilter,
    show: &Query,
    hide: &Query,
    processes: &HashMap<u32, String>,
    package_column: Option<usize>,
) -> bool {
    if let Some(min) = view.min_level {
        if let Some(level) = line.level {
            if level < min {
                return false;
            }
        }
    }
    if !view.show.is_empty() && !show.matches(text) {
        return false;
    }
    if !view.hide.is_empty() && hide.matches(text) {
        return false;
    }
    for (idx, text) in &view.columns {
        let col = line.columns.get(*idx).map(String::as_str).unwrap_or("");
        let q = Query {
            text: text.clone(),
            case_insensitive: view.case_insensitive,
        };
        if !q.matches(col.as_bytes()) {
            return false;
        }
    }
    if !view.packages.is_empty() {
        let process = line.pid.and_then(|pid| processes.get(&pid));
        let package = package_column.and_then(|i| line.columns.get(i));
        let hit = process
            .map(|name| view.packages.iter().any(|p| p == name))
            .unwrap_or(false)
            || package
                .map(|name| view.packages.iter().any(|p| p == name))
                .unwrap_or(false);
        if !hit {
            return false;
        }
    }
    true
}
