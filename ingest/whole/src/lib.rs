//! 整段重读：每次 poll 把当前跟随的文件整段读入并重新切行。

use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use logbat_ingest::Ingest;

pub struct Whole {
    /// 还留在进程里的行。已经写进拆分目录的前缀不在这里。
    lines: Vec<String>,
    /// 逻辑缓冲最前面已经写进拆分目录的行数。
    archived: usize,
    /// 当前这一段（跟随文件或命令输出）在逻辑缓冲中的起点。
    seg_origin: usize,
    /// 这一段之后、由 append_file 接上的后缀起点。
    suffix_origin: usize,
    limit: Option<usize>,
    split: Option<PathBuf>,
    part_seq: u32,
    marks: Vec<u64>,
    follow: Option<Follow>,
    cmd: Option<Running>,
}

struct Follow {
    path: PathBuf,
    inode: u64,
    seen_len: u64,
}

struct Running {
    child: Child,
    buf: Arc<Mutex<Vec<u8>>>,
    handle: Option<JoinHandle<()>>,
}

impl Whole {
    fn reset_storage(&mut self) -> Result<(), String> {
        self.lines.clear();
        self.archived = 0;
        self.seg_origin = 0;
        self.suffix_origin = 0;
        self.part_seq = 0;
        self.marks.clear();
        self.clear_split_files()
    }

    fn clear_split_files(&self) -> Result<(), String> {
        let Some(dir) = &self.split else {
            return Ok(());
        };
        if !dir.exists() {
            return Ok(());
        }
        for ent in fs::read_dir(dir).map_err(|err| err.to_string())? {
            let path = ent.map_err(|err| err.to_string())?.path();
            if path.is_file() {
                fs::remove_file(path).map_err(|err| err.to_string())?;
            }
        }
        Ok(())
    }

    fn shutdown_sources(&mut self) {
        if let Some(run) = self.cmd.take() {
            let _ = finish_child(run);
        }
        self.follow = None;
    }

    fn write_split(&mut self, lines: &[String]) -> Result<(), String> {
        if lines.is_empty() {
            return Ok(());
        }
        let Some(dir) = self.split.clone() else {
            return Ok(());
        };
        fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
        let path = dir.join(format!("part-{:08}.log", self.part_seq));
        self.part_seq += 1;
        let file = File::create(path).map_err(|err| err.to_string())?;
        let mut out = BufWriter::with_capacity(1 << 20, file);
        for line in lines {
            out.write_all(line.as_bytes()).map_err(|err| err.to_string())?;
            out.write_all(b"\n").map_err(|err| err.to_string())?;
        }
        out.flush().map_err(|err| err.to_string())
    }

    /// 超出上限的最老行一次 split_off 后写入拆分目录。
    fn apply_window(&mut self) -> Result<(), String> {
        let Some(limit) = self.limit else {
            return Ok(());
        };
        let logical = self.archived + self.lines.len();
        let new_start = logical.saturating_sub(limit);
        if new_start < self.archived {
            self.marks.clear();
            return Ok(());
        }
        if new_start == self.archived {
            return Ok(());
        }
        let delta = new_start - self.archived;
        let mut dropped = std::mem::take(&mut self.lines);
        let keep = dropped.split_off(delta);
        if let Err(err) = self.write_split(&dropped) {
            dropped.extend(keep);
            self.lines = dropped;
            return Err(err);
        }
        self.lines = keep;
        self.archived = new_start;
        self.marks = self
            .marks
            .iter()
            .copied()
            .filter_map(|mark| mark.checked_sub(delta as u64))
            .collect();
        Ok(())
    }

    fn install_grown(&mut self, tail: Vec<String>, new_seg_len: usize) -> Result<(), String> {
        let old_logical = self.archived + self.lines.len();
        let suffix_len = old_logical.saturating_sub(self.suffix_origin);
        let suffix = if suffix_len == 0 {
            Vec::new()
        } else {
            let idx = self
                .suffix_origin
                .saturating_sub(self.archived)
                .min(self.lines.len());
            self.lines.split_off(idx)
        };
        if self.archived < self.seg_origin {
            self.lines.truncate(self.seg_origin - self.archived);
        } else {
            self.lines.clear();
        }
        self.lines.extend(tail);
        self.lines.extend(suffix);
        self.suffix_origin = self.seg_origin + new_seg_len;
        self.apply_window()
    }

    fn install_general(&mut self, new_seg: Vec<String>) -> Result<(), String> {
        let old_logical = self.archived + self.lines.len();
        let old_archived = self.archived;
        let suffix_len = old_logical.saturating_sub(self.suffix_origin);
        let suffix = if suffix_len == 0 {
            Vec::new()
        } else {
            let idx = self
                .suffix_origin
                .saturating_sub(self.archived)
                .min(self.lines.len());
            self.lines.split_off(idx)
        };
        if self.seg_origin > self.archived {
            let keep = (self.seg_origin - self.archived).min(self.lines.len());
            self.lines.truncate(keep);
        } else {
            self.lines.clear();
        }
        if self.archived > self.seg_origin {
            self.archived = self.seg_origin;
            self.marks.clear();
        }
        let new_seg_len = new_seg.len();
        self.lines.extend(new_seg);
        self.lines.extend(suffix);
        self.suffix_origin = self.seg_origin + new_seg_len;
        let new_logical = self.archived + self.lines.len();
        let new_start = self
            .limit
            .map(|limit| new_logical.saturating_sub(limit))
            .unwrap_or(0);
        if new_start < old_archived {
            self.marks.clear();
        }
        self.apply_window()
    }

    fn ingest_segment_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        let old_seg_len = self.suffix_origin.saturating_sub(self.seg_origin);
        if self.archived <= self.suffix_origin {
            let skip = self
                .archived
                .saturating_sub(self.seg_origin)
                .min(old_seg_len);
            let (total, tail) = split_from(bytes, skip);
            if total >= old_seg_len {
                return self.install_grown(tail, total);
            }
        }
        let (_total, full) = split_from(bytes, 0);
        self.install_general(full)
    }

    fn poll_follow(&mut self) -> Result<(), String> {
        let path = self.follow.as_ref().expect("follow").path.clone();
        let old_inode = self.follow.as_ref().expect("follow").inode;
        let (bytes, inode) = read_file(&path)?;
        let seen = bytes.len() as u64;
        if inode != old_inode {
            let (_total, new_seg) = split_from(&bytes, 0);
            let old_logical = self.archived + self.lines.len();
            self.seg_origin = old_logical;
            self.lines.extend(new_seg);
            self.suffix_origin = self.archived + self.lines.len();
            let follow = self.follow.as_mut().expect("follow");
            follow.inode = inode;
            follow.seen_len = seen;
            return self.apply_window();
        }
        self.ingest_segment_bytes(&bytes)?;
        self.follow.as_mut().expect("follow").seen_len = seen;
        Ok(())
    }

    fn poll_cmd(&mut self) -> Result<(), String> {
        let finished = {
            let run = self.cmd.as_mut().expect("cmd");
            let finished = run.child.try_wait().map_err(|err| err.to_string())?.is_some();
            let buf = run.buf.lock().map_err(|err| err.to_string())?.clone();
            (finished, buf)
        };
        self.ingest_segment_bytes(&finished.1)?;
        if finished.0 {
            if let Some(run) = self.cmd.take() {
                let buf = finish_child(run)?;
                self.ingest_segment_bytes(&buf)?;
            }
        }
        Ok(())
    }
}

impl Drop for Whole {
    fn drop(&mut self) {
        if let Some(run) = self.cmd.take() {
            let _ = finish_child(run);
        }
    }
}

impl Ingest for Whole {
    fn open() -> Self {
        Self {
            lines: Vec::new(),
            archived: 0,
            seg_origin: 0,
            suffix_origin: 0,
            limit: None,
            split: None,
            part_seq: 0,
            marks: Vec::new(),
            follow: None,
            cmd: None,
        }
    }

    fn open_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let mut loaded = Vec::new();
        for path in paths {
            let bytes = fs::read(path).map_err(|err| err.to_string())?;
            let (_total, lines) = split_from(&bytes, 0);
            loaded.extend(lines);
        }
        self.shutdown_sources();
        self.reset_storage()?;
        self.seg_origin = 0;
        self.suffix_origin = loaded.len();
        self.lines = loaded;
        self.apply_window()
    }

    fn append_file(&mut self, path: &Path) -> Result<(), String> {
        let bytes = fs::read(path).map_err(|err| err.to_string())?;
        let (_total, lines) = split_from(&bytes, 0);
        self.lines.extend(lines);
        self.apply_window()
    }

    fn follow(&mut self, path: &Path) -> Result<(), String> {
        let (bytes, inode) = read_file(path)?;
        self.shutdown_sources();
        self.reset_storage()?;
        let (total, lines) = split_from(&bytes, 0);
        self.lines = lines;
        self.seg_origin = 0;
        self.suffix_origin = total;
        self.follow = Some(Follow {
            path: path.to_path_buf(),
            inode,
            seen_len: bytes.len() as u64,
        });
        self.apply_window()
    }

    fn poll(&mut self) -> Result<u64, String> {
        if self.cmd.is_some() {
            self.poll_cmd()?;
        } else if self.follow.is_some() {
            self.poll_follow()?;
        }
        Ok(self.len())
    }

    fn wait_growth(&mut self, timeout: Duration) -> Result<bool, String> {
        let path = self
            .follow
            .as_ref()
            .ok_or_else(|| "not following".to_string())?
            .path
            .clone();
        let before = self.follow.as_ref().expect("follow").seen_len;
        let started = Instant::now();
        loop {
            let now = fs::metadata(&path).map_err(|err| err.to_string())?.len();
            if now > before {
                self.poll()?;
                return Ok(true);
            }
            if started.elapsed() >= timeout {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn start_command(&mut self, program: &str, args: &[String]) -> Result<(), String> {
        self.shutdown_sources();
        self.reset_storage()?;
        let mut child = Command::new(program)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| err.to_string())?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "no stdout".to_string())?;
        let buf = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&buf);
        let handle = std::thread::spawn(move || {
            let mut tmp = [0u8; 8192];
            loop {
                match stdout.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Ok(mut guard) = shared.lock() {
                            guard.extend_from_slice(&tmp[..n]);
                        } else {
                            break;
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
        self.cmd = Some(Running {
            child,
            buf,
            handle: Some(handle),
        });
        Ok(())
    }

    fn stop_command(&mut self) -> Result<(), String> {
        let Some(run) = self.cmd.take() else {
            return Ok(());
        };
        let buf = finish_child(run)?;
        self.ingest_segment_bytes(&buf)
    }

    fn list_adb_devices(&mut self) -> Result<Vec<String>, String> {
        let out = Command::new("adb")
            .arg("devices")
            .output()
            .map_err(|err| err.to_string())?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.is_empty() {
                return Err(format!("adb devices: {}", out.status));
            }
            return Err(err);
        }
        Ok(parse_adb(&out.stdout))
    }

    fn set_scrollback(&mut self, limit: usize, split_dir: Option<PathBuf>) -> Result<(), String> {
        self.limit = Some(limit);
        self.split = split_dir;
        self.apply_window()
    }

    fn len(&self) -> u64 {
        self.lines.len() as u64
    }

    fn line(&self, index: u64) -> Result<String, String> {
        self.lines
            .get(index as usize)
            .cloned()
            .ok_or_else(|| format!("line {index} out of range"))
    }

    fn bookmark(&mut self, index: u64) {
        if index < self.len() && !self.marks.contains(&index) {
            self.marks.push(index);
        }
    }

    fn bookmarks(&self) -> Vec<u64> {
        let len = self.len();
        let mut marks: Vec<u64> = self.marks.iter().copied().filter(|mark| *mark < len).collect();
        marks.sort_unstable();
        marks.dedup();
        marks
    }

    fn resident_payload(&self) -> u64 {
        self.lines.iter().map(|line| line.len() as u64).sum()
    }
}

fn finish_child(mut run: Running) -> Result<Vec<u8>, String> {
    let _ = run.child.kill();
    let _ = run.child.wait();
    if let Some(handle) = run.handle.take() {
        let _ = handle.join();
    }
    let buf = run.buf.lock().map_err(|err| err.to_string())?.clone();
    Ok(buf)
}

fn read_file(path: &Path) -> Result<(Vec<u8>, u64), String> {
    let mut file = File::open(path).map_err(|err| err.to_string())?;
    let meta = file.metadata().map_err(|err| err.to_string())?;
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.read_to_end(&mut bytes).map_err(|err| err.to_string())?;
    Ok((bytes, inode))
}

fn line_from(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// 只在 LF 断行。CRLF 的 CR 不算内容，裸 CR 算内容，文件末尾没有 LF 也算一行。
/// `skip` 之前的行只计数，不分配字符串。
fn split_from(bytes: &[u8], skip: usize) -> (usize, Vec<String>) {
    let mut total = 0usize;
    let mut start = 0usize;
    let mut out = Vec::new();
    if skip == 0 && !bytes.is_empty() {
        let mut n = 0usize;
        for &byte in bytes {
            if byte == b'\n' {
                n += 1;
            }
        }
        if bytes[bytes.len() - 1] != b'\n' {
            n += 1;
        }
        out.reserve(n);
    }
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            if total >= skip {
                let mut end = i;
                if end > start && bytes[end - 1] == b'\r' {
                    end -= 1;
                }
                out.push(line_from(&bytes[start..end]));
            }
            total += 1;
            start = i + 1;
        }
        i += 1;
    }
    if start < bytes.len() {
        if total >= skip {
            out.push(line_from(&bytes[start..]));
        }
        total += 1;
    }
    (total, out)
}

fn parse_adb(stdout: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for line in String::from_utf8_lossy(stdout).lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
            continue;
        }
        if let Some(serial) = line.split_whitespace().next() {
            out.push(serial.to_string());
        }
    }
    out.sort();
    out
}
