//! 只读新尾巴：记住 inode 和已读长度，变长只读新增字节。

use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use logbat_ingest::{CommandOutput, Ingest, SplitOutput};
use same_file::Handle;
use logbat_scan::scan_scalar;
use logbat_types::{LineSpan, ScanState};

const SPLIT_BUF: usize = 8 * 1024 * 1024;

pub struct TailIngest {
    lines: Vec<Vec<u8>>,
    /// 当前 inode 之前留下的行数。同一 inode 变短时保留这段，后面整段重读。
    prefix_len: usize,
    limit: Option<usize>,
    split: SplitOutput,
    marks: Vec<u64>,
    /// 末尾没有 LF 的半行。已在 `lines` 末尾时这里为空，避免两份正文。
    partial: Vec<u8>,
    partial_shown: bool,
    follow: Option<Follow>,
    cmd: Option<CommandOutput>,
}

struct Follow {
    path: PathBuf,
    handle: Handle,
    seen_len: u64,
}


impl TailIngest {
    fn reset_buffer(&mut self) -> Result<(), String> {
        self.lines.clear();
        self.prefix_len = 0;
        self.marks.clear();
        self.partial.clear();
        self.partial_shown = false;
        self.split.reset().map_err(|e| e.to_string())
    }

    fn shift_marks(&mut self, drop_n: usize) {
        if drop_n == 0 {
            return;
        }
        let drop_n = drop_n as u64;
        self.marks = self
            .marks
            .iter()
            .copied()
            .filter_map(|mark| mark.checked_sub(drop_n))
            .collect();
    }

    fn apply_scroll(&mut self) -> Result<(), String> {
        let Some(limit) = self.limit else {
            return Ok(());
        };
        if self.lines.len() <= limit {
            return Ok(());
        }
        let drop_n = self.lines.len() - limit;
        let dropped: Vec<Vec<u8>> = self.lines.drain(..drop_n).collect();
        self.write_split_lines(&dropped)?;
        self.prefix_len = self.prefix_len.saturating_sub(drop_n);
        self.shift_marks(drop_n);
        if self.partial_shown && self.partial.is_empty() && self.lines.last().is_none() {
            if let Some(raw) = dropped.last() {
                self.partial = raw.clone();
            }
        }
        Ok(())
    }

    fn write_split_lines(&mut self, lines: &[Vec<u8>]) -> Result<(), String> {
        if lines.is_empty() {
            return Ok(());
        }
        let Some(file) = self.split.writer().map_err(|e| e.to_string())? else {
            return Ok(());
        };
        let mut out = BufWriter::with_capacity(SPLIT_BUF, file);
        for line in lines {
            out.write_all(line).map_err(|e| e.to_string())?;
            out.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
        Ok(())
    }

    fn write_split_spans(&mut self, bytes: &[u8], spans: &[LineSpan]) -> Result<(), String> {
        if spans.is_empty() {
            return Ok(());
        }
        let Some(file) = self.split.writer().map_err(|e| e.to_string())? else {
            return Ok(());
        };
        let mut out = BufWriter::with_capacity(SPLIT_BUF, file);
        for span in spans {
            let start = span.content.start as usize;
            let end = span.content.end as usize;
            out.write_all(&bytes[start..end])
                .map_err(|e| e.to_string())?;
            out.write_all(b"\n").map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 把一块已经读入的字节切成行。半行先显示，并记下来以便下次收回。
    fn append_scanned(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut spans = Vec::new();
        scan_scalar(0, bytes, ScanState::default(), true, &mut spans);
        if spans.is_empty() {
            return Ok(());
        }

        let limit = self.limit.unwrap_or(usize::MAX);
        let total = self.lines.len() + spans.len();
        let drop_n = total.saturating_sub(limit);
        let drop_existing = drop_n.min(self.lines.len());
        let drop_new = drop_n - drop_existing;

        if drop_existing > 0 {
            let dropped: Vec<Vec<u8>> = self.lines.drain(..drop_existing).collect();
            self.write_split_lines(&dropped)?;
            self.prefix_len = self.prefix_len.saturating_sub(drop_existing);
            self.shift_marks(drop_existing);
        }
        if drop_new > 0 {
            self.write_split_spans(bytes, &spans[..drop_new])?;
        }

        let keep = &spans[drop_new..];
        self.lines.reserve(keep.len());
        for span in keep {
            let start = span.content.start as usize;
            let end = span.content.end as usize;
            self.lines.push(bytes[start..end].to_vec());
        }

        if spans.last().is_some_and(|span| span.terminator_len == 0) {
            let last = spans.last().expect("last span");
            let start = last.content.start as usize;
            let end = last.content.end as usize;
            let raw = &bytes[start..end];
            if self.lines.last().map(Vec::as_slice) == Some(raw) {
                self.partial.clear();
            } else {
                self.partial = raw.to_vec();
            }
            self.partial_shown = true;
        } else {
            self.partial.clear();
            self.partial_shown = false;
        }
        Ok(())
    }

    fn take_partial(&mut self) -> Vec<u8> {
        if !self.partial.is_empty() {
            self.partial_shown = false;
            return std::mem::take(&mut self.partial);
        }
        if self.partial_shown {
            self.partial_shown = false;
            if self.lines.len() > self.prefix_len {
                return self.lines.pop().unwrap_or_default();
            }
        }
        Vec::new()
    }

    fn ingest_stream(&mut self, new_bytes: &[u8]) -> Result<(), String> {
        if new_bytes.is_empty() {
            return Ok(());
        }
        let partial = self.take_partial();
        if partial.is_empty() {
            self.append_scanned(new_bytes)
        } else {
            let mut combined = partial;
            combined.extend_from_slice(new_bytes);
            self.append_scanned(&combined)
        }
    }

    fn freeze_partial(&mut self) {
        // 半行已经在可见缓冲里。inode 切换或另接文件时不再收回。
        self.partial.clear();
        self.partial_shown = false;
    }

    fn discard_command(&mut self) {
        self.cmd = None;
    }

    fn poll_follow(&mut self) -> Result<(), String> {
        let follow = self.follow.as_ref().expect("follow");
        let seen = follow.seen_len;
        let mut handle = File::open(&follow.path).and_then(Handle::from_file).map_err(|e| e.to_string())?;
        let len = handle.as_file().metadata().map_err(|e| e.to_string())?.len();
        let rotated = handle != follow.handle;
        if rotated || len < seen {
            let mut bytes = Vec::new();
            handle.as_file_mut().read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            if rotated {
                self.freeze_partial();
                self.prefix_len = self.lines.len();
            } else {
                self.lines.truncate(self.prefix_len);
                self.marks.retain(|mark| *mark < self.prefix_len as u64);
                self.partial.clear();
                self.partial_shown = false;
            }
            self.append_scanned(&bytes)?;
            let follow = self.follow.as_mut().expect("follow");
            follow.handle = handle;
            follow.seen_len = bytes.len() as u64;
            return Ok(());
        }
        if len == seen {
            return Ok(());
        }
        let file = handle.as_file_mut();
        file.seek(SeekFrom::Start(seen)).map_err(|e| e.to_string())?;
        let mut fresh = Vec::with_capacity((len - seen) as usize);
        file.read_to_end(&mut fresh).map_err(|e| e.to_string())?;
        let read = fresh.len() as u64;
        self.ingest_stream(&fresh)?;
        if let Some(follow) = self.follow.as_mut() {
            follow.seen_len = seen + read;
        }
        Ok(())
    }

    fn poll_cmd(&mut self) -> Result<(), String> {
        let bytes = self.cmd.as_mut().expect("cmd").poll().map_err(|e| e.to_string())?;
        self.ingest_stream(&bytes)
    }
}

impl Ingest for TailIngest {
    fn open() -> Self {
        Self {
            lines: Vec::new(),
            prefix_len: 0,
            limit: None,
            split: SplitOutput::default(),
            marks: Vec::new(),
            partial: Vec::new(),
            partial_shown: false,
            follow: None,
            cmd: None,
        }
    }

    fn open_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let mut files = Vec::with_capacity(paths.len());
        for path in paths {
            files.push(fs::read(path).map_err(|e| e.to_string())?);
        }
        self.discard_command();
        self.follow = None;
        self.reset_buffer()?;
        for bytes in &files {
            self.append_scanned(bytes)?;
        }
        Ok(())
    }

    fn append_file(&mut self, path: &Path) -> Result<(), String> {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        self.freeze_partial();
        self.append_scanned(&bytes)
    }

    fn follow(&mut self, path: &Path) -> Result<(), String> {
        let mut handle = File::open(path).and_then(Handle::from_file).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        handle.as_file_mut().read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        self.discard_command();
        self.follow = None;
        self.reset_buffer()?;
        self.append_scanned(&bytes)?;
        self.follow = Some(Follow {
            path: path.to_path_buf(),
            handle,
            seen_len: bytes.len() as u64,
        });
        Ok(())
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
        self.discard_command();
        self.follow = None;
        self.reset_buffer()?;
        self.cmd = Some(CommandOutput::start(program, args).map_err(|e| e.to_string())?);
        Ok(())
    }

    fn stop_command(&mut self) -> Result<(), String> {
        let Some(mut command) = self.cmd.take() else {
            return Ok(());
        };
        let bytes = command.stop().map_err(|e| e.to_string())?;
        self.ingest_stream(&bytes)
    }

    fn list_adb_devices(&mut self) -> Result<Vec<String>, String> {
        let out = Command::new("adb")
            .arg("devices")
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.is_empty() {
                return Err(format!("adb exited with {}", out.status));
            }
            return Err(err);
        }
        let mut serials = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
                continue;
            }
            if let Some(serial) = line.split_whitespace().next() {
                serials.push(serial.to_string());
            }
        }
        Ok(serials)
    }

    fn set_scrollback(&mut self, limit: usize, split_dir: Option<PathBuf>) -> Result<(), String> {
        self.limit = Some(limit);
        self.split.set_directory(split_dir);
        self.apply_scroll()
    }

    fn len(&self) -> u64 {
        self.lines.len() as u64
    }

    fn line(&self, index: u64) -> Result<String, String> {
        self.lines
            .get(index as usize)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .ok_or_else(|| "out of range".to_string())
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
        self.lines.iter().map(|line| line.len() as u64).sum::<u64>()
            + self.partial.len() as u64
            + self.cmd.as_ref().map_or(0, CommandOutput::pending_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_split_and_command_lifecycle() {
        logbat_ingest::check_ingest::<TailIngest>(&std::env::temp_dir()).unwrap();
    }
}
