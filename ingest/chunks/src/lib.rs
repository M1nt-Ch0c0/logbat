//! 滚动分块读入。设了上限之后，内存里的可见行不超过这个上限，
//! 更老的行在扫描时就写进拆分目录，不先把全部行放进 Vec。

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use logbat_ingest::{CommandOutput, Ingest, SplitOutput};
use same_file::Handle;
use logbat_scan::scan_scalar;
use logbat_types::ScanState;

const CHUNK: usize = 1024 * 1024;
const SPLIT_BUF: usize = 8 * 1024 * 1024;

struct Pending {
    start: usize,
    end: usize,
}

struct Follow {
    path: PathBuf,
    handle: Handle,
    seen_len: u64,
}


pub struct Chunks {
    lines: VecDeque<String>,
    /// 当前跟随文件贡献的行在 `lines` 中的起点。前面是 inode 变之前留下的行。
    file_start: usize,
    last_partial: bool,
    /// 末尾半行的原始字节数。它是文件（或命令缓冲）末尾的后缀。
    partial_len: usize,
    limit: Option<usize>,
    split: SplitOutput,
    writer: Option<BufWriter<File>>,
    bookmarks: Vec<u64>,
    follow: Option<Follow>,
    cmd: Option<CommandOutput>,
    cmd_partial: Vec<u8>,
}

impl Chunks {
    fn reset_window(&mut self) -> Result<(), String> {
        self.lines.clear();
        self.file_start = 0;
        self.last_partial = false;
        self.partial_len = 0;
        self.bookmarks.clear();
        self.cmd_partial.clear();
        self.finish_writer()?;
        self.split.reset().map_err(|e| e.to_string())
    }

    fn finish_writer(&mut self) -> Result<(), String> {
        if let Some(mut writer) = self.writer.take() {
            writer.flush().map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn write_split_raw(&mut self, content: &[u8]) -> Result<(), String> {
        if self.writer.is_none() {
            let Some(file) = self.split.create_part().map_err(|e| e.to_string())? else {
                return Ok(());
            };
            self.writer = Some(BufWriter::with_capacity(SPLIT_BUF, file));
        }
        let writer = self.writer.as_mut().unwrap();
        writer.write_all(content).map_err(|e| e.to_string())?;
        writer.write_all(b"\n").map_err(|e| e.to_string())?;
        Ok(())
    }

    fn shift_bookmarks(&mut self, n: u64) {
        if n == 0 || self.bookmarks.is_empty() {
            return;
        }
        self.bookmarks.retain_mut(|mark| {
            if let Some(next) = mark.checked_sub(n) {
                *mark = next;
                true
            } else {
                false
            }
        });
    }

    fn spill_front(&mut self) -> Result<(), String> {
        let Some(line) = self.lines.pop_front() else {
            return Ok(());
        };
        if self.file_start > 0 {
            self.file_start -= 1;
        }
        if self.lines.is_empty() {
            self.last_partial = false;
            self.partial_len = 0;
        }
        self.write_split_raw(line.as_bytes())?;
        self.shift_bookmarks(1);
        Ok(())
    }

    fn enforce_limit(&mut self) -> Result<(), String> {
        let Some(limit) = self.limit else {
            return Ok(());
        };
        while self.lines.len() > limit {
            self.spill_front()?;
        }
        Ok(())
    }

    /// 给即将到来的一行腾位置。只从已经可见的旧行前面丢，pending 是本次新行。
    fn make_room(&mut self, bytes: &[u8], pending: &mut VecDeque<Pending>) -> Result<(), String> {
        let Some(limit) = self.limit else {
            return Ok(());
        };
        while self.lines.len() + pending.len() >= limit {
            if !self.lines.is_empty() {
                self.spill_front()?;
            } else if let Some(old) = pending.pop_front() {
                // 这些行还没进过可见索引，书签不用动。
                self.write_split_raw(&bytes[old.start..old.end])?;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn ingest_all(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut pending = VecDeque::new();
        let mut state = ScanState::default();
        let mut spans = Vec::new();
        let mut off = 0usize;
        let mut ended_partial: Option<usize> = None;
        let mut saw = false;
        while off < bytes.len() {
            let end = (off + CHUNK).min(bytes.len());
            let last = end == bytes.len();
            let base = off as u64;
            if state.prev_was_cr && base == 0 {
                return Err("prev_was_cr requires base > 0".into());
            }
            spans.clear();
            state = scan_scalar(base, &bytes[off..end], state, last, &mut spans);
            for span in &spans {
                let start = span.content.start as usize;
                let endc = span.content.end as usize;
                if start > endc || endc > bytes.len() {
                    return Err("span out of range".into());
                }
                let complete = span.terminator_len > 0;
                self.make_room(bytes, &mut pending)?;
                let kept = match self.limit {
                    Some(limit) => self.lines.len() + pending.len() < limit,
                    None => true,
                };
                saw = true;
                if !kept {
                    self.write_split_raw(&bytes[start..endc])?;
                    ended_partial = None;
                    continue;
                }
                pending.push_back(Pending {
                    start,
                    end: endc,
                });
                ended_partial = if complete { None } else { Some(endc - start) };
            }
            off = end;
        }
        for piece in pending {
            let text = String::from_utf8_lossy(&bytes[piece.start..piece.end]).into_owned();
            self.lines.push_back(text);
        }
        if saw {
            match ended_partial {
                Some(n) => {
                    self.last_partial = true;
                    self.partial_len = n;
                }
                None => {
                    self.last_partial = false;
                    self.partial_len = 0;
                }
            }
        }
        Ok(())
    }

    fn ingest_appended(&mut self, full: &[u8], seen: usize) -> Result<(), String> {
        if full.len() == seen {
            return Ok(());
        }
        let rewind = self.last_partial && self.partial_len > 0 && self.file_start < self.lines.len();
        let from = if rewind {
            seen.saturating_sub(self.partial_len)
        } else {
            if self.last_partial {
                self.last_partial = false;
                self.partial_len = 0;
            }
            seen
        };
        if rewind {
            self.lines.pop_back();
            self.last_partial = false;
            self.partial_len = 0;
        }
        if from < full.len() {
            self.ingest_all(&full[from..])?;
        }
        Ok(())
    }

    fn stop_child(&mut self) -> Result<(), String> {
        self.cmd = None;
        self.cmd_partial.clear();
        Ok(())
    }

    fn poll_follow(&mut self) -> Result<(), String> {
        let follow = self.follow.as_ref().unwrap();
        let old_len = follow.seen_len;
        let mut handle = File::open(&follow.path).and_then(Handle::from_file).map_err(|e| e.to_string())?;
        let new_len = handle.as_file().metadata().map_err(|e| e.to_string())?.len();
        let rotated = handle != follow.handle;

        if !rotated && new_len == old_len {
            return Ok(());
        }

        if rotated {
            self.file_start = self.lines.len();
            self.last_partial = false;
            self.partial_len = 0;
            let mut bytes = Vec::new();
            handle.as_file_mut().read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            self.ingest_all(&bytes)?;
            let follow = self.follow.as_mut().unwrap();
            follow.handle = handle;
            follow.seen_len = bytes.len() as u64;
            return self.finish_writer();
        }

        if new_len < old_len {
            while self.lines.len() > self.file_start {
                self.lines.pop_back();
            }
            self.last_partial = false;
            self.partial_len = 0;
            self.bookmarks.retain(|&mark| (mark as usize) < self.lines.len());
            let mut bytes = Vec::new();
            handle.as_file_mut().read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            self.ingest_all(&bytes)?;
            let follow = self.follow.as_mut().unwrap();
            follow.handle = handle;
            follow.seen_len = bytes.len() as u64;
            return self.finish_writer();
        }

        let rewind = self.last_partial && self.partial_len > 0 && self.file_start < self.lines.len();
        let from = if rewind {
            old_len.saturating_sub(self.partial_len as u64)
        } else {
            if self.last_partial {
                self.last_partial = false;
                self.partial_len = 0;
            }
            old_len
        };
        let bytes = read_range(handle.as_file_mut(), from, new_len)?;
        if rewind {
            self.lines.pop_back();
            self.last_partial = false;
            self.partial_len = 0;
        }
        self.ingest_all(&bytes)?;
        let follow = self.follow.as_mut().unwrap();
        follow.seen_len = new_len;
        self.finish_writer()
    }

    fn ingest_command_bytes(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut combined = std::mem::take(&mut self.cmd_partial);
        let seen = combined.len();
        combined.extend(bytes);
        self.ingest_appended(&combined, seen)?;
        if self.last_partial {
            self.cmd_partial.extend_from_slice(&combined[combined.len() - self.partial_len..]);
        }
        self.finish_writer()
    }

    fn poll_cmd(&mut self) -> Result<(), String> {
        let bytes = self.cmd.as_mut().expect("cmd").poll().map_err(|e| e.to_string())?;
        self.ingest_command_bytes(bytes)
    }
}

impl Ingest for Chunks {
    fn open() -> Self {
        Self {
            lines: VecDeque::new(),
            file_start: 0,
            last_partial: false,
            partial_len: 0,
            limit: None,
            split: SplitOutput::default(),
            writer: None,
            bookmarks: Vec::new(),
            follow: None,
            cmd: None,
            cmd_partial: Vec::new(),
        }
    }

    fn open_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        self.stop_child()?;
        self.follow = None;
        self.reset_window()?;
        for path in paths {
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            self.ingest_all(&bytes)?;
        }
        self.finish_writer()
    }

    fn append_file(&mut self, path: &Path) -> Result<(), String> {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        self.ingest_all(&bytes)?;
        self.finish_writer()
    }

    fn follow(&mut self, path: &Path) -> Result<(), String> {
        self.stop_child()?;
        self.follow = None;
        self.reset_window()?;
        let mut handle = File::open(path).and_then(Handle::from_file).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        handle.as_file_mut().read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        self.ingest_all(&bytes)?;
        self.follow = Some(Follow {
            path: path.to_path_buf(),
            handle,
            seen_len: bytes.len() as u64,
        });
        self.finish_writer()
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
        let before = self.follow.as_ref().unwrap().seen_len;
        let started = Instant::now();
        loop {
            let now = fs::metadata(&path).map_err(|e| e.to_string())?.len();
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
        self.stop_child()?;
        self.follow = None;
        self.reset_window()?;
        self.cmd = Some(CommandOutput::start(program, args).map_err(|e| e.to_string())?);
        Ok(())
    }

    fn stop_command(&mut self) -> Result<(), String> {
        let Some(mut command) = self.cmd.take() else {
            return Ok(());
        };
        let bytes = command.stop().map_err(|e| e.to_string())?;
        self.ingest_command_bytes(bytes)
    }

    fn list_adb_devices(&mut self) -> Result<Vec<String>, String> {
        let out = Command::new("adb")
            .arg("devices")
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).into_owned();
            return Err(if err.is_empty() {
                format!("adb exited {}", out.status)
            } else {
                err
            });
        }
        Ok(parse_adb(&out.stdout))
    }

    fn set_scrollback(&mut self, limit: usize, split_dir: Option<PathBuf>) -> Result<(), String> {
        self.finish_writer()?;
        self.limit = Some(limit);
        self.split.set_directory(split_dir);
        self.enforce_limit()?;
        self.finish_writer()
    }

    fn len(&self) -> u64 {
        self.lines.len() as u64
    }

    fn line(&self, index: u64) -> Result<String, String> {
        self.lines
            .get(index as usize)
            .cloned()
            .ok_or_else(|| "out of range".to_string())
    }

    fn bookmark(&mut self, index: u64) {
        if index < self.len() && !self.bookmarks.contains(&index) {
            self.bookmarks.push(index);
        }
    }

    fn bookmarks(&self) -> Vec<u64> {
        let mut marks = self.bookmarks.clone();
        marks.sort_unstable();
        marks
    }

    fn resident_payload(&self) -> u64 {
        self.lines.iter().map(|line| line.len() as u64).sum::<u64>()
            + self.cmd_partial.len() as u64
            + self.cmd.as_ref().map_or(0, CommandOutput::pending_bytes)
    }
}

fn read_range(file: &mut File, from: u64, to: u64) -> Result<Vec<u8>, String> {
    if to < from {
        return Err("file range inverted".into());
    }
    file.seek(SeekFrom::Start(from)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; (to - from) as usize];
    file.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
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
