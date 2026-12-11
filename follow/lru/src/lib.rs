//! 大文件跟读：固定块 `read_at` + LRU。
//!
//! 磁盘文件是正文的权威副本。行起点、终结符长度和级别可以常驻，不算
//! `resident_payload`。缓存里所有块的字节数之和就是驻留正文，返回前不超过预算。

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;
use std::path::Path;

use logbat_backend::FilterSpec;
use logbat_follow::{Budget, FollowError, FollowLine, FollowStore};
use logbat_match::find_baseline;
use logbat_parse::parse_baseline;
use logbat_scan::scan_dispatch;
use logbat_types::{line_kept, ByteOffset, ByteSpan, Error, Level, LineSpan, ScanState};

/// 预算够大时也不超过这一块。64KiB 正好放进 `check_follow` 的预算；
/// 再大的固定块在 64KiB 预算下会直接超限。随机读一行也不必拖进整兆字节。
const MAX_BLOCK: u64 = 64 * 1024;

/// 不超过 `min(limit, MAX_BLOCK)` 的最大 2 的幂。`limit == 0` 时不缓存，
/// 返回值只当作一次性 `read_at` 的长度。
fn choose_block_size(limit: u64) -> u64 {
    if limit == 0 {
        return MAX_BLOCK;
    }
    let max = limit.min(MAX_BLOCK);
    let mut size = 1u64;
    while size <= max / 2 {
        size *= 2;
    }
    size
}

fn pack_level(level: Option<Level>) -> u8 {
    match level {
        None => 0,
        Some(level) => level.severity() as u8,
    }
}

fn unpack_level(code: u8) -> Option<Level> {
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

fn io_err(err: io::Error) -> FollowError {
    FollowError::Io(err.to_string())
}

fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> Result<(), FollowError> {
    while !buf.is_empty() {
        match file.read_at(buf, offset) {
            Ok(0) => {
                return Err(FollowError::Io(format!(
                    "short read at {offset}, want {} more bytes",
                    buf.len()
                )));
            }
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(io_err(err)),
        }
    }
    Ok(())
}

struct Lru {
    block_size: u64,
    limit: u64,
    resident: u64,
    map: HashMap<u64, Vec<u8>>,
    /// 队首最旧，队尾最新。
    order: VecDeque<u64>,
}

impl Lru {
    fn new(block_size: u64, limit: u64) -> Self {
        Self {
            block_size,
            limit,
            resident: 0,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn want(&self, file_len: u64, idx: u64) -> Result<usize, FollowError> {
        let start = idx * self.block_size;
        if start >= file_len {
            return Err(FollowError::Io(format!(
                "block {idx} starts at {start}, file is {file_len}"
            )));
        }
        Ok(((file_len - start).min(self.block_size)) as usize)
    }

    fn touch(&mut self, idx: u64) {
        if self.order.back() == Some(&idx) {
            return;
        }
        if let Some(at) = self.order.iter().position(|&key| key == idx) {
            self.order.remove(at);
            self.order.push_back(idx);
        }
    }

    fn remove(&mut self, idx: u64) {
        if let Some(buf) = self.map.remove(&idx) {
            self.resident -= buf.len() as u64;
            if let Some(at) = self.order.iter().position(|&key| key == idx) {
                self.order.remove(at);
            }
        }
    }

    fn evict_for(&mut self, need: u64) {
        while self.resident + need > self.limit {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(buf) = self.map.remove(&old) {
                self.resident -= buf.len() as u64;
            }
        }
    }

    /// 保证块在缓存里，且长度覆盖当前文件在这块里的字节。文件变长后，原先读短的尾块会重读。
    fn ensure(&mut self, file: &File, file_len: u64, idx: u64) -> Result<(), FollowError> {
        let want = self.want(file_len, idx)?;
        let fresh = self.map.get(&idx).map(|buf| buf.len() == want);
        if fresh == Some(true) {
            self.touch(idx);
            return Ok(());
        }
        self.remove(idx);
        let mut buf = vec![0u8; want];
        read_exact_at(file, &mut buf, idx * self.block_size)?;
        self.evict_for(buf.len() as u64);
        if self.resident + buf.len() as u64 > self.limit {
            return Err(FollowError::Io(format!(
                "block of {want} bytes does not fit budget {}",
                self.limit
            )));
        }
        self.resident += buf.len() as u64;
        self.order.push_back(idx);
        self.map.insert(idx, buf);
        Ok(())
    }
}

/// 行起点常驻。正文只在 LRU 里，装不下就丢掉，用时再 `read_at`。
pub struct LruStore {
    file: File,
    block_size: u64,
    limit: u64,
    /// 已经扫进索引的文件长度。`poll` 只读这之后的新尾巴。
    scanned_len: u64,
    starts: Vec<u64>,
    terms: Vec<u8>,
    levels: Vec<u8>,
    kept: Vec<u64>,
    scan: ScanState,
    /// 最后一条已经算进行数，但还没有换行。下一次 `poll` 用 `scan` 把它接上。
    pending_partial: bool,
    cache: Lru,
}

impl LruStore {
    fn in_budget(&self) {
        debug_assert!(self.cache.resident <= self.limit);
        debug_assert_eq!(
            self.cache.resident,
            self.cache.map.values().map(|buf| buf.len() as u64).sum::<u64>()
        );
        debug_assert_eq!(self.starts.len(), self.terms.len());
        debug_assert_eq!(self.starts.len(), self.levels.len());
    }

    fn span_end(&self, index: usize) -> u64 {
        if index + 1 < self.starts.len() {
            self.starts[index + 1]
        } else {
            self.scanned_len
        }
    }

    fn content_bounds(&self, index: usize) -> Result<(u64, u64), FollowError> {
        let start = self.starts[index];
        let end = self.span_end(index);
        let term = u64::from(self.terms[index]);
        if end < start + term {
            return Err(FollowError::Log(Error::BadLine { line: index as u64 }));
        }
        Ok((start, end - term))
    }

    fn with_block<R>(&mut self, idx: u64, f: impl FnOnce(&[u8]) -> R) -> Result<R, FollowError> {
        if self.limit == 0 {
            let want = self.cache.want(self.scanned_len, idx)?;
            let mut buf = vec![0u8; want];
            read_exact_at(&self.file, &mut buf, idx * self.block_size)?;
            return Ok(f(&buf));
        }
        self.cache.ensure(&self.file, self.scanned_len, idx)?;
        let buf = self.cache.map.get(&idx).expect("block just ensured");
        Ok(f(buf))
    }

    fn read_range(&mut self, start: u64, end: u64, dst: &mut Vec<u8>) -> Result<(), FollowError> {
        if end < start || end > self.scanned_len {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: end,
                len: self.scanned_len,
            }));
        }
        dst.reserve((end - start) as usize);
        let mut pos = start;
        while pos < end {
            let idx = pos / self.block_size;
            let block_start = idx * self.block_size;
            let local = (pos - block_start) as usize;
            let take = self.with_block(idx, |data| {
                let n = ((end - pos) as usize).min(data.len().saturating_sub(local));
                dst.extend_from_slice(&data[local..local + n]);
                n
            })?;
            if take == 0 {
                return Err(FollowError::Io(format!("empty block at {pos}")));
            }
            pos += take as u64;
        }
        Ok(())
    }

    fn parse_range(&mut self, start: u64, end: u64) -> Result<u8, FollowError> {
        if end < start || end > self.scanned_len {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: end,
                len: self.scanned_len,
            }));
        }
        if start == end {
            return Ok(pack_level(parse_baseline(start, &[]).level));
        }
        let b0 = start / self.block_size;
        let b1 = (end - 1) / self.block_size;
        if b0 == b1 && self.limit > 0 {
            self.cache.ensure(&self.file, self.scanned_len, b0)?;
            let local = (start - b0 * self.block_size) as usize;
            let len = (end - start) as usize;
            let level = {
                let data = self.cache.map.get(&b0).expect("block just ensured");
                pack_level(parse_baseline(start, &data[local..local + len]).level)
            };
            return Ok(level);
        }
        let mut tmp = Vec::new();
        self.read_range(start, end, &mut tmp)?;
        Ok(pack_level(parse_baseline(start, &tmp).level))
    }

    fn ingest(&mut self, mut pos: u64, new_len: u64) -> Result<(), FollowError> {
        if new_len < pos {
            return Err(FollowError::Shrunk {
                previous: pos,
                now: new_len,
            });
        }
        if pos == 0 {
            let guess = (new_len / 64).max(1) as usize;
            self.starts.reserve(guess);
            self.terms.reserve(guess);
            self.levels.reserve(guess);
        }
        // 先把可见长度放开，尾块才能把新字节读全。扫描起点仍是旧的 `pos`。
        self.scanned_len = new_len;
        let mut spans = Vec::new();
        while pos < new_len {
            let next = self.scan_one(pos, &mut spans)?;
            if next <= pos {
                return Err(FollowError::Io(format!(
                    "scan did not advance at {pos}"
                )));
            }
            pos = next;
        }
        self.commit_partial()?;
        Ok(())
    }

    /// 从 `pos` 扫到当前块的末尾。完成的行立刻进索引；跨块的半行只留在 `ScanState`。
    fn scan_one(&mut self, pos: u64, spans: &mut Vec<LineSpan>) -> Result<u64, FollowError> {
        let idx = pos / self.block_size;
        let block_start = idx * self.block_size;
        let local = (pos - block_start) as usize;
        let state = self.scan;
        let mut new_state = state;
        let mut levels = Vec::new();
        let mut end_pos = pos;
        self.with_block(idx, |data| {
            end_pos = block_start + data.len() as u64;
            let slice = &data[local..];
            spans.clear();
            new_state = scan_dispatch(pos, slice, state, false, spans);
            levels.reserve(spans.len());
            for span in spans.iter() {
                let cs = span.content.start;
                let ce = span.content.end;
                if cs >= block_start && ce <= end_pos && ce >= cs {
                    let a = (cs - block_start) as usize;
                    let b = (ce - block_start) as usize;
                    levels.push(pack_level(parse_baseline(cs, &data[a..b]).level));
                } else {
                    levels.push(0xFF);
                }
            }
        })?;
        self.scan = new_state;
        for (n, span) in spans.iter().copied().enumerate() {
            if levels[n] == 0xFF {
                levels[n] = self.parse_range(span.content.start, span.content.end)?;
            }
        }
        self.absorb(spans, &levels)?;
        Ok(end_pos)
    }

    fn absorb(&mut self, spans: &[LineSpan], levels: &[u8]) -> Result<(), FollowError> {
        let mut n = 0;
        if self.pending_partial && !spans.is_empty() {
            let idx = self.starts.len() - 1;
            if self.starts[idx] != spans[0].content.start {
                return Err(FollowError::Log(Error::BadLine { line: idx as u64 }));
            }
            self.terms[idx] = spans[0].terminator_len;
            self.levels[idx] = levels[0];
            self.pending_partial = false;
            n = 1;
        }
        while n < spans.len() {
            let span = spans[n];
            if let Some(&prev) = self.starts.last() {
                if span.content.start <= prev {
                    return Err(FollowError::Log(Error::BadLine {
                        line: self.starts.len() as u64,
                    }));
                }
            }
            self.starts.push(span.content.start);
            self.terms.push(span.terminator_len);
            self.levels.push(levels[n]);
            n += 1;
        }
        Ok(())
    }

    fn commit_partial(&mut self) -> Result<(), FollowError> {
        if let Some(start) = self.scan.partial_start {
            if self.pending_partial {
                let idx = self.starts.len() - 1;
                if self.starts[idx] != start {
                    return Err(FollowError::Log(Error::BadLine { line: idx as u64 }));
                }
                self.terms[idx] = 0;
                self.levels[idx] = self.parse_range(start, self.scanned_len)?;
            } else {
                let level = self.parse_range(start, self.scanned_len)?;
                self.starts.push(start);
                self.terms.push(0);
                self.levels.push(level);
                self.pending_partial = true;
            }
        } else {
            self.pending_partial = false;
        }
        Ok(())
    }

    fn hold_block(
        &mut self,
        idx: u64,
        held_idx: &mut u64,
        held: &mut Vec<u8>,
    ) -> Result<(), FollowError> {
        if *held_idx == idx {
            return Ok(());
        }
        self.cache.ensure(&self.file, self.scanned_len, idx)?;
        held.clear();
        held.extend_from_slice(self.cache.map.get(&idx).expect("block just ensured"));
        *held_idx = idx;
        Ok(())
    }
}

fn any_hit(
    base: ByteOffset,
    text: &[u8],
    needles: &[&[u8]],
    fold: bool,
    hits: &mut Vec<ByteSpan>,
) -> Result<bool, Error> {
    for needle in needles {
        hits.clear();
        find_baseline(base, text, needle, fold, hits)?;
        if !hits.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn text_kept(
    base: ByteOffset,
    text: &[u8],
    level: Option<Level>,
    spec: &FilterSpec<'_>,
    hits: &mut Vec<ByteSpan>,
) -> Result<bool, Error> {
    let include_empty = spec.include.is_empty();
    let include_hit = if include_empty {
        false
    } else {
        any_hit(base, text, spec.include, spec.ascii_case_fold, hits)?
    };
    if !include_empty && !include_hit {
        return Ok(false);
    }
    let exclude_hit = if spec.exclude.is_empty() {
        false
    } else {
        any_hit(base, text, spec.exclude, spec.ascii_case_fold, hits)?
    };
    Ok(line_kept(
        level,
        include_empty,
        include_hit,
        exclude_hit,
        spec.level,
    ))
}

impl FollowStore for LruStore {
    fn open(path: &Path, budget: Budget) -> Result<Self, FollowError> {
        let file = File::open(path).map_err(io_err)?;
        let len = file.metadata().map_err(io_err)?.len();
        let block_size = choose_block_size(budget.payload_limit);
        let mut store = Self {
            file,
            block_size,
            limit: budget.payload_limit,
            scanned_len: 0,
            starts: Vec::new(),
            terms: Vec::new(),
            levels: Vec::new(),
            kept: Vec::new(),
            scan: ScanState::default(),
            pending_partial: false,
            cache: Lru::new(block_size, budget.payload_limit),
        };
        if len > 0 {
            store.ingest(0, len)?;
        }
        store.in_budget();
        Ok(store)
    }

    fn poll(&mut self) -> Result<u64, FollowError> {
        let now = self.file.metadata().map_err(io_err)?.len();
        if now < self.scanned_len {
            return Err(FollowError::Shrunk {
                previous: self.scanned_len,
                now,
            });
        }
        if now > self.scanned_len {
            let from = self.scanned_len;
            self.ingest(from, now)?;
        }
        self.in_budget();
        Ok(self.starts.len() as u64)
    }

    fn raw_lines(&self) -> u64 {
        self.starts.len() as u64
    }

    fn resident_payload(&self) -> u64 {
        self.cache.resident
    }

    fn index_bytes(&self) -> u64 {
        let n = self.starts.len() as u64;
        // 行起点 u64、终结符 u8、级别 u8，加上当前保留行号。
        n * 8 + n + n + self.kept.len() as u64 * 8
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FollowError> {
        spec.validate().map_err(FollowError::Log)?;
        self.kept.clear();
        let n = self.starts.len();
        self.kept.reserve(n / 2);
        let no_text = spec.include.is_empty() && spec.exclude.is_empty();
        let mut hits = Vec::new();
        let mut tmp = Vec::new();
        let mut held_idx = u64::MAX;
        let mut held = Vec::new();
        let mut i = 0;
        while i < n {
            let level = unpack_level(self.levels[i]);
            if !spec.level.allows(level) {
                i += 1;
                continue;
            }
            if no_text {
                self.kept.push(i as u64);
                i += 1;
                continue;
            }
            let (cs, ce) = self.content_bounds(i)?;
            let pass = if cs == ce || self.limit == 0 {
                tmp.clear();
                self.read_range(cs, ce, &mut tmp)?;
                text_kept(cs, &tmp, level, spec, &mut hits).map_err(FollowError::Log)?
            } else {
                let b0 = cs / self.block_size;
                let b1 = (ce - 1) / self.block_size;
                if b0 != b1 {
                    tmp.clear();
                    self.read_range(cs, ce, &mut tmp)?;
                    text_kept(cs, &tmp, level, spec, &mut hits).map_err(FollowError::Log)?
                } else {
                    self.hold_block(b0, &mut held_idx, &mut held)?;
                    let local = (cs - b0 * self.block_size) as usize;
                    let len = (ce - cs) as usize;
                    if local + len > held.len() {
                        tmp.clear();
                        self.read_range(cs, ce, &mut tmp)?;
                        text_kept(cs, &tmp, level, spec, &mut hits).map_err(FollowError::Log)?
                    } else {
                        text_kept(cs, &held[local..local + len], level, spec, &mut hits)
                            .map_err(FollowError::Log)?
                    }
                }
            };
            if pass {
                self.kept.push(i as u64);
            }
            i += 1;
        }
        self.in_budget();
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
        let kept_len = self.kept.len() as u64;
        if kept_start > kept_len {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: kept_start,
                len: kept_len,
            }));
        }
        let end = kept_start
            .saturating_add(u64::from(count))
            .min(kept_len);
        out.reserve((end - kept_start) as usize);
        for kept_index in kept_start..end {
            let raw = self.kept[kept_index as usize];
            let mut content = Vec::new();
            self.copy_line(raw, &mut content)?;
            out.push(FollowLine {
                raw_line: raw,
                kept_index,
                content,
                level: unpack_level(self.levels[raw as usize]),
            });
        }
        self.in_budget();
        Ok(())
    }

    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FollowError> {
        out.clear();
        if raw_line >= self.starts.len() as u64 {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: raw_line,
                len: self.starts.len() as u64,
            }));
        }
        let (start, end) = self.content_bounds(raw_line as usize)?;
        self.read_range(start, end, out)?;
        self.in_budget();
        Ok(())
    }

    fn line_at_offset(&mut self, offset: ByteOffset) -> Result<u64, FollowError> {
        if self.starts.is_empty() || offset >= self.scanned_len {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: offset,
                len: self.scanned_len,
            }));
        }
        let idx = self.starts.partition_point(|&start| start <= offset);
        if idx == 0 {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: offset,
                len: self.scanned_len,
            }));
        }
        Ok((idx - 1) as u64)
    }
}

#[cfg(test)]
mod tests {
    use logbat_follow::{Budget, FollowStore};

    use super::*;

    #[test]
    fn block_size_shrinks_with_budget() {
        assert_eq!(choose_block_size(64 * 1024), 64 * 1024);
        assert_eq!(choose_block_size(8 * 1024 * 1024), 64 * 1024);
        assert_eq!(choose_block_size(32), 32);
        assert_eq!(choose_block_size(100), 64);
        assert_eq!(choose_block_size(1), 1);
        assert_eq!(choose_block_size(0), 64 * 1024);
    }

    #[test]
    fn zero_budget_still_reads_lines() {
        let dir = std::env::temp_dir().join(format!("logbat-lru-zero-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("z.log");
        std::fs::write(&path, b"abc\n").unwrap();
        let mut store = LruStore::open(
            &path,
            Budget {
                payload_limit: 0,
            },
        )
        .unwrap();
        assert_eq!(store.resident_payload(), 0);
        assert_eq!(store.raw_lines(), 1);
        let mut line = Vec::new();
        store.copy_line(0, &mut line).unwrap();
        assert_eq!(line, b"abc");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
