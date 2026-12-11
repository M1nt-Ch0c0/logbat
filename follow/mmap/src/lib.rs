//! 映射窗口。磁盘文件是正文的权威副本。
//!
//! `resident_payload` 只计当前映射窗口的字节。行起点、内容终点、级别和过滤结果是索引，
//! 不计入。窗口上限是预算向下按页对齐后的长度；文件尾不足一窗时只映射剩余字节。
//! 跨在窗口外的一行用 `pread` 进临时缓冲，公开方法返回前丢弃，不为它扩大映射。
//!
//! 已完成的行只记起点和终点。`poll` 发现文件变长时，用上次留下的 [`ScanState`]
//! 只扫新尾巴：半行继续，上一块末尾的 CR 和这一块开头的 LF 合成 CRLF。

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

use logbat_backend::FilterSpec;
use logbat_follow::{Budget, FollowError, FollowLine, FollowStore};
use logbat_match::find_baseline;
use logbat_parse::parse_baseline;
use logbat_scan::scan_memchr;
use logbat_types::{line_kept, ByteOffset, ByteSpan, Error, Level, ScanState};
use memmap2::{Advice, Mmap, MmapOptions};

/// 日志正文的一个页对齐映射。`end` 不超过打开或 poll 时看到的文件长度。
struct MapWin {
    map: Mmap,
    start: u64,
    end: u64,
}

pub struct MmapStore {
    file: File,
    /// 已经喂给扫描器的文件长度。变短时与新长度一起返回 [`FollowError::Shrunk`]。
    indexed_len: u64,
    page: u64,
    /// 映射长度上限，不超过预算，预算够一页时按页对齐。
    window_cap: u64,
    win: Option<MapWin>,
    /// 已结束行的内容起点（不含尚未换行的尾巴）。
    starts: Vec<u64>,
    /// 已结束行的内容终点，不含终结符。
    ends: Vec<u64>,
    /// 已结束行的级别。0 是未解析，1..=7 是 [`Level::severity`]。
    levels: Vec<u8>,
    /// 扫过 `indexed_len` 之后的状态。`partial_start` 有值表示文件末尾还有一行没换行。
    scan: ScanState,
    kept: Vec<u64>,
}

fn page_size() -> u64 {
    // SAFETY: sysconf(_SC_PAGESIZE) 只查询页大小，不改状态。
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if n > 0 {
        n as u64
    } else {
        4096
    }
}

/// 预算装得下一页时，窗口取不超过预算的最大页倍数。更小的预算就用预算本身，避免写死 64KiB。
fn window_cap_for(budget: u64, page: u64) -> u64 {
    if page > 0 && budget >= page {
        budget - budget % page
    } else {
        budget
    }
}

fn encode_level(level: Option<Level>) -> u8 {
    match level {
        None => 0,
        Some(level) => level.severity() as u8,
    }
}

fn decode_level(code: u8) -> Option<Level> {
    Some(match code {
        0 => return None,
        1 => Level::Verbose,
        2 => Level::Debug,
        3 => Level::Info,
        4 => Level::Warn,
        5 => Level::Error,
        6 => Level::Fatal,
        7 => Level::Silent,
        other => Level::Other(other),
    })
}

fn pread_into(file: &File, start: u64, end: u64, out: &mut Vec<u8>) -> Result<(), FollowError> {
    let want = usize::try_from(end - start).map_err(|_| FollowError::Io("line too long".into()))?;
    let base = out.len();
    out.resize(base + want, 0);
    file.read_exact_at(&mut out[base..], start)
        .map_err(|err| FollowError::Io(err.to_string()))?;
    Ok(())
}

fn any_hit(
    base: ByteOffset,
    text: &[u8],
    needles: &[&[u8]],
    fold: bool,
    hits: &mut Vec<ByteSpan>,
) -> Result<bool, FollowError> {
    for needle in needles {
        hits.clear();
        find_baseline(base, text, needle, fold, hits).map_err(FollowError::Log)?;
        if !hits.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

impl MmapStore {
    fn raw_lines_count(&self) -> u64 {
        self.starts.len() as u64 + u64::from(self.scan.partial_start.is_some())
    }

    fn content_bounds(&self, line: u64) -> Result<(u64, u64), FollowError> {
        let n = self.raw_lines_count();
        if line >= n {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: line,
                len: n,
            }));
        }
        let i = line as usize;
        if i < self.starts.len() {
            Ok((self.starts[i], self.ends[i]))
        } else {
            let start = self.scan.partial_start.unwrap_or(self.indexed_len);
            Ok((start, self.indexed_len))
        }
    }

    fn covers(&self, start: u64, end: u64) -> bool {
        match &self.win {
            Some(win) => start >= win.start && end <= win.end,
            None => false,
        }
    }

    fn unmap(&mut self) {
        self.win = None;
    }

    /// 把窗口移到覆盖 `aligned` 起、不超过 `file_len` 和窗口上限的一段。`aligned` 必须按页对齐。
    fn remap(&mut self, aligned: u64, file_len: u64) -> Result<(), FollowError> {
        debug_assert!(self.page == 0 || aligned % self.page == 0);
        if aligned >= file_len || self.window_cap == 0 {
            self.unmap();
            return Ok(());
        }
        let len = (file_len - aligned).min(self.window_cap);
        if let Some(win) = &self.win {
            if win.start == aligned && win.end == aligned + len {
                return Ok(());
            }
        }
        // SAFETY: 只映射刚才 stat 到的 `[aligned, aligned+len)`，文件只追加。
        // poll 发现变短时先卸掉映射再返回，不读已经缩掉的页。
        let map = unsafe {
            MmapOptions::new()
                .offset(aligned)
                .len(len as usize)
                .map(&self.file)
                .map_err(|err| FollowError::Io(err.to_string()))?
        };
        map.advise(Advice::Sequential).ok();
        self.win = Some(MapWin {
            map,
            start: aligned,
            end: aligned + len,
        });
        Ok(())
    }

    /// 顺序过滤时把窗口滑到能盖住 `[start, end)` 的位置。盖不住（行比窗口长）就返回 false，调用方改 pread。
    fn slide_to(&mut self, start: u64, end: u64) -> Result<bool, FollowError> {
        if self.covers(start, end) {
            return Ok(true);
        }
        if end < start || end > self.indexed_len || self.page == 0 {
            return Ok(false);
        }
        let aligned = start - start % self.page;
        if end - aligned > self.window_cap {
            return Ok(false);
        }
        self.remap(aligned, self.indexed_len)?;
        Ok(self.covers(start, end))
    }

    fn mapped_slice(&self, start: u64, end: u64) -> &[u8] {
        let win = self.win.as_ref().expect("covers checked");
        let s = (start - win.start) as usize;
        let e = (end - win.start) as usize;
        &win.map[s..e]
    }

    fn parse_level(&mut self, start: u64, end: u64, tmp: &mut Vec<u8>) -> Result<u8, FollowError> {
        if start == end {
            return Ok(encode_level(parse_baseline(start, &[]).level));
        }
        if self.covers(start, end) {
            let level = parse_baseline(start, self.mapped_slice(start, end)).level;
            return Ok(encode_level(level));
        }
        tmp.clear();
        pread_into(&self.file, start, end, tmp)?;
        let level = encode_level(parse_baseline(start, tmp).level);
        tmp.clear();
        Ok(level)
    }

    fn level_of(&mut self, line: u64, tmp: &mut Vec<u8>) -> Result<Option<Level>, FollowError> {
        let n = self.raw_lines_count();
        if line >= n {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: line,
                len: n,
            }));
        }
        if (line as usize) < self.levels.len() {
            return Ok(decode_level(self.levels[line as usize]));
        }
        let (start, end) = self.content_bounds(line)?;
        Ok(decode_level(self.parse_level(start, end, tmp)?))
    }

    fn text_hit(
        &mut self,
        start: u64,
        end: u64,
        needles: &[&[u8]],
        fold: bool,
        hits: &mut Vec<ByteSpan>,
        tmp: &mut Vec<u8>,
    ) -> Result<bool, FollowError> {
        if start == end || needles.is_empty() {
            return Ok(false);
        }
        if self.slide_to(start, end)? {
            return any_hit(start, self.mapped_slice(start, end), needles, fold, hits);
        }
        tmp.clear();
        pread_into(&self.file, start, end, tmp)?;
        let hit = any_hit(start, tmp, needles, fold, hits)?;
        tmp.clear();
        Ok(hit)
    }

    fn read_into(&mut self, start: u64, end: u64, out: &mut Vec<u8>) -> Result<(), FollowError> {
        if start == end {
            return Ok(());
        }
        // 随机读不搬窗口：整窗换页会比读一行贵。顺序过滤才 slide。
        if self.covers(start, end) {
            out.extend_from_slice(self.mapped_slice(start, end));
            return Ok(());
        }
        pread_into(&self.file, start, end, out)
    }

    /// 只扫描 `(indexed_len, new_len]`。已推进 `starts` 的行不会再看。
    fn ingest_until(&mut self, new_len: u64) -> Result<(), FollowError> {
        if new_len < self.indexed_len {
            self.unmap();
            return Err(FollowError::Shrunk {
                previous: self.indexed_len,
                now: new_len,
            });
        }
        if new_len == self.indexed_len {
            return Ok(());
        }
        if self.starts.is_empty() {
            let guess = (new_len / 48) as usize;
            self.starts.reserve(guess);
            self.ends.reserve(guess);
            self.levels.reserve(guess);
        }
        let mut state = self.scan;
        let mut pos = self.indexed_len;
        let mut tmp = Vec::new();
        let mut spans = Vec::new();
        let mut read_buf = Vec::new();
        while pos < new_len {
            spans.clear();
            let chunk_end;
            let chunk = if self.window_cap < self.page {
                // A page-aligned mapping shorter than a page leaves gaps between windows.
                chunk_end = pos + (new_len - pos).min(self.page);
                read_buf.clear();
                pread_into(&self.file, pos, chunk_end, &mut read_buf)?;
                &read_buf[..]
            } else {
                let aligned = pos - pos % self.page;
                self.remap(aligned, new_len)?;
                let win = self.win.as_ref().expect("nonempty mapped window");
                chunk_end = win.end;
                &win.map[(pos - win.start) as usize..]
            };
            state = scan_memchr(pos, chunk, state, false, &mut spans);
            for span in spans.drain(..) {
                let level = self.parse_level(span.content.start, span.content.end, &mut tmp)?;
                self.starts.push(span.content.start);
                self.ends.push(span.content.end);
                self.levels.push(level);
            }
            pos = chunk_end;
        }
        self.scan = state;
        self.indexed_len = new_len;
        Ok(())
    }
}

impl FollowStore for MmapStore {
    fn open(path: &Path, budget: Budget) -> Result<Self, FollowError> {
        let file = File::open(path).map_err(|err| FollowError::Io(err.to_string()))?;
        let len = file
            .metadata()
            .map_err(|err| FollowError::Io(err.to_string()))?
            .len();
        let page = page_size();
        let mut store = Self {
            file,
            indexed_len: 0,
            page,
            window_cap: window_cap_for(budget.payload_limit, page),
            win: None,
            starts: Vec::new(),
            ends: Vec::new(),
            levels: Vec::new(),
            scan: ScanState::default(),
            kept: Vec::new(),
        };
        store.ingest_until(len)?;
        debug_assert!(store.resident_payload() <= budget.payload_limit);
        Ok(store)
    }

    fn poll(&mut self) -> Result<u64, FollowError> {
        let now = self
            .file
            .metadata()
            .map_err(|err| FollowError::Io(err.to_string()))?
            .len();
        if now < self.indexed_len {
            self.unmap();
            return Err(FollowError::Shrunk {
                previous: self.indexed_len,
                now,
            });
        }
        if now > self.indexed_len {
            self.ingest_until(now)?;
        }
        Ok(self.raw_lines_count())
    }

    fn raw_lines(&self) -> u64 {
        self.raw_lines_count()
    }

    fn resident_payload(&self) -> u64 {
        self.win.as_ref().map(|win| win.end - win.start).unwrap_or(0)
    }

    fn index_bytes(&self) -> u64 {
        let starts = self.starts.len() * std::mem::size_of::<u64>();
        let ends = self.ends.len() * std::mem::size_of::<u64>();
        let levels = self.levels.len();
        let kept = self.kept.len() * std::mem::size_of::<u64>();
        (starts + ends + levels + kept) as u64
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FollowError> {
        spec.validate().map_err(FollowError::Log)?;
        let include_empty = spec.include.is_empty();
        let exclude_empty = spec.exclude.is_empty();
        let n = self.raw_lines_count();
        let mut kept = Vec::new();
        let mut hits = Vec::new();
        let mut tmp = Vec::new();
        for line in 0..n {
            let level = self.level_of(line, &mut tmp)?;
            if !spec.level.allows(level) {
                continue;
            }
            let (include_hit, exclude_hit) = if include_empty && exclude_empty {
                (false, false)
            } else {
                let (start, end) = self.content_bounds(line)?;
                let include_hit = if include_empty {
                    false
                } else {
                    let hit = self.text_hit(start, end, spec.include, spec.ascii_case_fold, &mut hits, &mut tmp)?;
                    if !hit {
                        continue;
                    }
                    hit
                };
                let exclude_hit = if exclude_empty {
                    false
                } else {
                    self.text_hit(start, end, spec.exclude, spec.ascii_case_fold, &mut hits, &mut tmp)?
                };
                (include_hit, exclude_hit)
            };
            if line_kept(level, include_empty, include_hit, exclude_hit, spec.level) {
                kept.push(line);
            }
        }
        self.kept = kept;
        Ok(self.kept.len() as u64)
    }

    fn kept(&self) -> u64 {
        self.kept.len() as u64
    }

    fn window(
        &mut self,
        kept_start: u64,
        count: u32,
        out: &mut Vec<FollowLine>,
    ) -> Result<(), FollowError> {
        let n = self.kept.len() as u64;
        if kept_start > n {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: kept_start,
                len: n,
            }));
        }
        let end = kept_start.saturating_add(u64::from(count)).min(n);
        let mut tmp = Vec::new();
        for kept_index in kept_start..end {
            let raw = self.kept[kept_index as usize];
            let (start, content_end) = self.content_bounds(raw)?;
            let mut content = Vec::new();
            self.read_into(start, content_end, &mut content)?;
            let level = self.level_of(raw, &mut tmp)?;
            out.push(FollowLine {
                raw_line: raw,
                kept_index,
                content,
                level,
            });
        }
        Ok(())
    }

    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FollowError> {
        out.clear();
        let (start, end) = self.content_bounds(raw_line)?;
        self.read_into(start, end, out)
    }

    fn line_at_offset(&mut self, offset: ByteOffset) -> Result<u64, FollowError> {
        if offset >= self.indexed_len || self.raw_lines_count() == 0 {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: offset,
                len: self.indexed_len,
            }));
        }
        let idx = self.starts.partition_point(|&start| start <= offset);
        if idx == 0 {
            return Ok(0);
        }
        let line = idx - 1;
        let next = if line + 1 < self.starts.len() {
            self.starts[line + 1]
        } else if let Some(partial) = self.scan.partial_start {
            partial
        } else {
            self.indexed_len
        };
        if offset < next {
            Ok(line as u64)
        } else {
            Ok(self.starts.len() as u64)
        }
    }
}
