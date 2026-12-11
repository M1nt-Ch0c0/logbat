//! 稀疏锚点跟读。
//!
//! 磁盘文件是正文的权威副本。索引不存每一行的起点，只在行界上记锚点：
//! 满 [`ANCHOR_LINES`] 行，或距上一锚点的字节数达到块预算时，记一个
//! `(文件偏移, 起始行号)`。定位时从左边最近的锚点把那一块读进来再扫描。
//!
//! 尾部最近一块钉在内存里。`poll` 只把新字节接进这块；超出块预算就在行界上
//! 切开，旧块留给磁盘。半行和跨块的 CR+LF 交给 `scan_scalar` 的 [`ScanState`]。
//! 级别列和过滤结果不算进 `resident_payload`，它们与锚点表一起计入 `index_bytes`。

use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::fs::FileExt;
use std::path::Path;

use logbat_backend::FilterSpec;
use logbat_follow::{Budget, FollowError, FollowLine, FollowStore as FollowStoreTrait};
use logbat_match::find_baseline;
use logbat_parse::parse_baseline;
use logbat_scan::scan_scalar;
use logbat_types::{line_kept, ByteSpan, Error, Level, LevelFilter, LineSpan, ScanState};

/// 满这么多完整行就落一个锚点。行太长时还会被块预算提前切开。
const ANCHOR_LINES: u64 = 64;

#[derive(Clone, Copy)]
struct Anchor {
    off: u64,
    line: u64,
}

struct Block {
    off: u64,
    data: Vec<u8>,
}

pub struct FollowStore {
    file: File,
    payload_limit: u64,
    /// 钉住的尾块，以及锚点之间的目标跨度。不超过预算的一半，这样尾块之外还能再缓存一块。
    block_limit: usize,
    file_len: u64,
    /// 含起点 `{off: 0, line: 0}`。只出现在行界上。
    anchors: Vec<Anchor>,
    /// 已经看到换行的行数。文件末尾没有换行的那一行不算在这里。
    complete: u64,
    /// 扫过 `[0, file_len)` 且 `eof = false` 之后的状态。
    scan: ScanState,
    /// 与原始行号对齐，含末尾那条尚未换行的行。0 表示没有级别。
    levels: Vec<u8>,
    tail_off: u64,
    tail: Vec<u8>,
    /// 历史块，越靠后越近用过。尾块不在这里。
    blocks: Vec<Block>,
    kept: Vec<u64>,
}

fn encode_level(level: Option<Level>) -> u8 {
    match level {
        Some(level) => level.as_byte().unwrap_or(0),
        None => 0,
    }
}

fn decode_level(byte: u8) -> Option<Level> {
    if byte == 0 {
        None
    } else {
        Level::from_byte(byte)
    }
}

fn block_limit_of(payload_limit: u64) -> usize {
    if payload_limit <= 1 {
        payload_limit as usize
    } else {
        (payload_limit / 2) as usize
    }
}

impl FollowStore {
    fn raw_count(&self) -> u64 {
        self.complete + u64::from(self.provisional())
    }

    fn provisional(&self) -> bool {
        match self.scan.partial_start {
            Some(start) => start < self.file_len,
            None => false,
        }
    }

    fn resident_bytes(&self) -> u64 {
        self.tail.len() as u64
            + self.blocks
                .iter()
                .map(|block| block.data.len() as u64)
                .sum::<u64>()
    }

    fn pread(&self, buf: &mut [u8], off: u64) -> Result<(), FollowError> {
        let mut done = 0;
        while done < buf.len() {
            match self.file.read_at(&mut buf[done..], off + done as u64) {
                Ok(0) => {
                    return Err(FollowError::Shrunk {
                        previous: off + buf.len() as u64,
                        now: off + done as u64,
                    });
                }
                Ok(n) => done += n,
                Err(err) if err.kind() == ErrorKind::Interrupted => {}
                Err(err) => return Err(FollowError::Io(err.to_string())),
            }
        }
        Ok(())
    }

    fn evict_for(&mut self, extra: u64) {
        while !self.blocks.is_empty()
            && self.resident_bytes().saturating_add(extra) > self.payload_limit
        {
            self.blocks.remove(0);
        }
    }

    fn maybe_cache(&mut self, off: u64, data: &[u8]) {
        if data.is_empty() || self.block_limit == 0 {
            return;
        }
        let end = off + data.len() as u64;
        let tail_end = self.tail_off + self.tail.len() as u64;
        if off < tail_end && end > self.tail_off {
            return;
        }
        if data.len() as u64 > self.payload_limit {
            return;
        }
        self.evict_for(data.len() as u64);
        if self.resident_bytes() + data.len() as u64 > self.payload_limit {
            return;
        }
        if let Some(i) = self.blocks.iter().position(|block| block.off == off) {
            self.blocks.remove(i);
        }
        self.blocks.push(Block {
            off,
            data: data.to_vec(),
        });
    }

    /// 把 `[start, end)` 写入 `dst`。能命中尾块或历史块就不再读盘。
    fn read_range(
        &mut self,
        start: u64,
        end: u64,
        dst: &mut Vec<u8>,
        allow_cache: bool,
    ) -> Result<(), FollowError> {
        if end < start {
            return Err(FollowError::Log(Error::InvertedRange { start, end }));
        }
        dst.clear();
        if start == end {
            return Ok(());
        }
        let tail_end = self.tail_off + self.tail.len() as u64;
        if start >= self.tail_off && end <= tail_end {
            let a = (start - self.tail_off) as usize;
            let b = (end - self.tail_off) as usize;
            dst.extend_from_slice(&self.tail[a..b]);
            return Ok(());
        }
        if let Some(i) = self.blocks.iter().position(|block| {
            start >= block.off && end <= block.off + block.data.len() as u64
        }) {
            let a = (start - self.blocks[i].off) as usize;
            let b = (end - self.blocks[i].off) as usize;
            dst.extend_from_slice(&self.blocks[i].data[a..b]);
            let block = self.blocks.remove(i);
            self.blocks.push(block);
            return Ok(());
        }
        let len = (end - start) as usize;
        dst.resize(len, 0);
        self.pread(dst, start)?;
        if allow_cache {
            self.maybe_cache(start, dst);
        }
        Ok(())
    }

    fn maybe_anchor(&mut self, next_off: u64) {
        let last = self.anchors[self.anchors.len() - 1];
        if next_off <= last.off {
            return;
        }
        let lines_since = self.complete - last.line;
        let bytes_since = next_off - last.off;
        let byte_cap = (self.block_limit as u64).max(1);
        if lines_since >= ANCHOR_LINES || bytes_since >= byte_cap {
            self.anchors.push(Anchor {
                off: next_off,
                line: self.complete,
            });
        }
    }

    fn level_of(start: u64, text: &[u8]) -> u8 {
        encode_level(parse_baseline(start, text).level)
    }

    /// 行内容完全落在这次读入的块里就直接切出来，否则再读盘。
    fn line_bytes<'a>(
        &self,
        start: u64,
        end: u64,
        chunk_base: u64,
        chunk: &'a [u8],
        owned: &'a mut Vec<u8>,
    ) -> Result<&'a [u8], FollowError> {
        if start > end {
            return Err(FollowError::Log(Error::InvertedRange { start, end }));
        }
        let chunk_end = chunk_base + chunk.len() as u64;
        if start >= chunk_base && end <= chunk_end {
            let a = (start - chunk_base) as usize;
            let b = (end - chunk_base) as usize;
            return Ok(&chunk[a..b]);
        }
        let len = (end - start) as usize;
        owned.resize(len, 0);
        if len > 0 {
            self.pread(owned, start)?;
        }
        Ok(owned.as_slice())
    }

    fn consume_chunk(&mut self, base: u64, buf: &[u8]) -> Result<(), FollowError> {
        let mut spans = Vec::new();
        let next = scan_scalar(base, buf, self.scan, false, &mut spans);
        let was_provisional = self.provisional();
        let new_end = base + buf.len() as u64;
        let mut owned = Vec::new();
        let mut span_i = 0usize;

        if was_provisional {
            if spans.is_empty() {
                let start = self.scan.partial_start.unwrap_or(base);
                let text = self.line_bytes(start, new_end, base, buf, &mut owned)?;
                let level = Self::level_of(start, text);
                let idx = self.complete as usize;
                if idx >= self.levels.len() {
                    return Err(FollowError::Log(Error::BadLine { line: self.complete }));
                }
                self.levels[idx] = level;
            } else {
                let span = spans[0];
                let text =
                    self.line_bytes(span.content.start, span.content.end, base, buf, &mut owned)?;
                let level = Self::level_of(span.content.start, text);
                let idx = self.complete as usize;
                if idx >= self.levels.len() {
                    return Err(FollowError::Log(Error::BadLine { line: self.complete }));
                }
                self.levels[idx] = level;
                self.complete += 1;
                self.maybe_anchor(span.next_start());
                span_i = 1;
            }
        }

        for span in spans.iter().copied().skip(span_i) {
            let text = self.line_bytes(span.content.start, span.content.end, base, buf, &mut owned)?;
            let level = Self::level_of(span.content.start, text);
            self.levels.push(level);
            self.complete += 1;
            self.maybe_anchor(span.next_start());
        }

        let now_provisional = match next.partial_start {
            Some(start) => start < new_end,
            None => false,
        };
        if now_provisional && !(was_provisional && spans.is_empty()) {
            let start = next.partial_start.unwrap();
            let text = self.line_bytes(start, new_end, base, buf, &mut owned)?;
            let level = Self::level_of(start, text);
            self.levels.push(level);
        }

        self.scan = next;
        Ok(())
    }

    /// 新字节接进尾块。尾块超过块预算时只留后缀，被切掉的部分仍在磁盘上。
    fn note_new_bytes(&mut self, base: u64, buf: &[u8]) -> Result<(), FollowError> {
        let new_end = base + buf.len() as u64;
        let have = self.tail_off + self.tail.len() as u64;
        if have != base {
            self.file_len = new_end;
            return self.rebuild_tail(new_end);
        }
        let anchor_off = self.anchors[self.anchors.len() - 1].off;
        let mut desired = anchor_off;
        let limit = self.block_limit as u64;
        if limit == 0 || new_end.saturating_sub(desired) > limit {
            desired = new_end.saturating_sub(limit);
        }
        if desired >= base {
            let a = (desired - base) as usize;
            self.tail.clear();
            self.tail.extend_from_slice(&buf[a..]);
            self.tail_off = desired;
        } else if desired >= self.tail_off {
            let drop_n = (desired - self.tail_off) as usize;
            if drop_n > 0 {
                self.tail.drain(..drop_n);
            }
            self.tail_off = desired;
            self.tail.extend_from_slice(buf);
        } else {
            self.file_len = new_end;
            return self.rebuild_tail(new_end);
        }
        self.file_len = new_end;
        self.evict_for(0);
        Ok(())
    }

    fn rebuild_tail(&mut self, end: u64) -> Result<(), FollowError> {
        let anchor_off = self.anchors[self.anchors.len() - 1].off;
        let mut desired = anchor_off.min(end);
        let limit = self.block_limit as u64;
        if limit == 0 || end.saturating_sub(desired) > limit {
            desired = end.saturating_sub(limit);
        }
        let len = (end - desired) as usize;
        let mut data = vec![0u8; len];
        if len > 0 {
            self.pread(&mut data, desired)?;
        }
        self.tail = data;
        self.tail_off = desired;
        self.file_len = end;
        self.evict_for(0);
        Ok(())
    }

    fn ingest_until(&mut self, new_len: u64) -> Result<(), FollowError> {
        if new_len < self.file_len {
            return Err(FollowError::Shrunk {
                previous: self.file_len,
                now: new_len,
            });
        }
        let chunk = (self.payload_limit as usize).max(1);
        let mut buf = vec![0u8; chunk.min((new_len - self.file_len) as usize).max(1)];
        let mut pos = self.file_len;
        while pos < new_len {
            let n = chunk.min((new_len - pos) as usize);
            if buf.len() < n {
                buf.resize(n, 0);
            }
            self.pread(&mut buf[..n], pos)?;
            self.consume_chunk(pos, &buf[..n])?;
            self.note_new_bytes(pos, &buf[..n])?;
            pos += n as u64;
            debug_assert_eq!(self.file_len, pos);
            debug_assert_eq!(self.levels.len() as u64, self.raw_count());
            debug_assert!(self.resident_bytes() <= self.payload_limit);
        }
        Ok(())
    }

    fn anchor_for_line(&self, line: u64) -> usize {
        self.anchors.partition_point(|anchor| anchor.line <= line) - 1
    }

    fn anchor_for_offset(&self, offset: u64) -> usize {
        self.anchors.partition_point(|anchor| anchor.off <= offset) - 1
    }

    fn region(&self, index: usize) -> (u64, u64, u64, u64) {
        let anchor = self.anchors[index];
        if index + 1 < self.anchors.len() {
            let next = self.anchors[index + 1];
            (anchor.off, next.off, anchor.line, next.line)
        } else {
            (anchor.off, self.file_len, anchor.line, self.raw_count())
        }
    }

    fn load_spans(&mut self, start: u64, end: u64) -> Result<Vec<LineSpan>, FollowError> {
        let mut spans = Vec::new();
        if start >= end {
            return Ok(spans);
        }
        let eof_region = end == self.file_len;
        let len = (end - start) as usize;
        if (len as u64) <= self.payload_limit {
            let mut buf = Vec::new();
            self.read_range(start, end, &mut buf, true)?;
            scan_scalar(start, &buf, ScanState::default(), eof_region, &mut spans);
            return Ok(spans);
        }
        let chunk = self.block_limit.max(1);
        let mut buf = vec![0u8; chunk];
        let mut pos = start;
        let mut state = ScanState::default();
        while pos < end {
            let n = chunk.min((end - pos) as usize);
            self.pread(&mut buf[..n], pos)?;
            let eof = eof_region && pos + n as u64 == end;
            state = scan_scalar(pos, &buf[..n], state, eof, &mut spans);
            pos += n as u64;
        }
        Ok(spans)
    }

    fn span_of(&mut self, raw: u64) -> Result<LineSpan, FollowError> {
        if raw >= self.raw_count() {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: raw,
                len: self.raw_count(),
            }));
        }
        let index = self.anchor_for_line(raw);
        let (start, end, line0, line1) = self.region(index);
        let spans = self.load_spans(start, end)?;
        if line1 - line0 != spans.len() as u64 {
            return Err(FollowError::Log(Error::BadLine { line: raw }));
        }
        Ok(spans[(raw - line0) as usize])
    }

    fn keep_text(
        level: Option<Level>,
        filter: LevelFilter,
        include: &[&[u8]],
        exclude: &[&[u8]],
        fold: bool,
        base: u64,
        text: &[u8],
        hits: &mut Vec<ByteSpan>,
    ) -> Result<bool, FollowError> {
        if !filter.allows(level) {
            return Ok(false);
        }
        let include_empty = include.is_empty();
        let mut include_hit = false;
        if !include_empty {
            for needle in include {
                hits.clear();
                find_baseline(base, text, needle, fold, hits).map_err(FollowError::Log)?;
                if !hits.is_empty() {
                    include_hit = true;
                    break;
                }
            }
            if !include_hit {
                return Ok(false);
            }
        }
        let mut exclude_hit = false;
        for needle in exclude {
            hits.clear();
            find_baseline(base, text, needle, fold, hits).map_err(FollowError::Log)?;
            if !hits.is_empty() {
                exclude_hit = true;
                break;
            }
        }
        Ok(line_kept(
            level,
            include_empty,
            include_hit,
            exclude_hit,
            filter,
        ))
    }

    fn refilter(&mut self, spec: &FilterSpec<'_>) -> Result<(), FollowError> {
        self.kept.clear();
        if spec.include.is_empty() && spec.exclude.is_empty() {
            for (i, byte) in self.levels.iter().copied().enumerate() {
                if line_kept(decode_level(byte), true, false, false, spec.level) {
                    self.kept.push(i as u64);
                }
            }
            return Ok(());
        }

        let mut pos = 0u64;
        let mut state = ScanState::default();
        let mut line_idx = 0u64;
        let mut hits = Vec::new();
        let mut owned = Vec::new();
        let chunk = (self.payload_limit as usize).max(1);
        let mut buf = vec![0u8; chunk.min(self.file_len as usize).max(1)];
        while pos < self.file_len {
            let n = chunk.min((self.file_len - pos) as usize);
            if buf.len() < n {
                buf.resize(n, 0);
            }
            self.pread(&mut buf[..n], pos)?;
            let mut spans = Vec::new();
            let next = scan_scalar(pos, &buf[..n], state, false, &mut spans);
            for span in spans {
                if line_idx >= self.levels.len() as u64 {
                    return Err(FollowError::Log(Error::BadLine { line: line_idx }));
                }
                let level = decode_level(self.levels[line_idx as usize]);
                let text = self.line_bytes(
                    span.content.start,
                    span.content.end,
                    pos,
                    &buf[..n],
                    &mut owned,
                )?;
                if Self::keep_text(
                    level,
                    spec.level,
                    spec.include,
                    spec.exclude,
                    spec.ascii_case_fold,
                    span.content.start,
                    text,
                    &mut hits,
                )? {
                    self.kept.push(line_idx);
                }
                line_idx += 1;
            }
            state = next;
            pos += n as u64;
        }
        if let Some(start) = state.partial_start {
            if start < self.file_len {
                if line_idx >= self.levels.len() as u64 {
                    return Err(FollowError::Log(Error::BadLine { line: line_idx }));
                }
                let level = decode_level(self.levels[line_idx as usize]);
                owned.clear();
                let len = (self.file_len - start) as usize;
                owned.resize(len, 0);
                if len > 0 {
                    self.pread(&mut owned, start)?;
                }
                if Self::keep_text(
                    level,
                    spec.level,
                    spec.include,
                    spec.exclude,
                    spec.ascii_case_fold,
                    start,
                    &owned,
                    &mut hits,
                )? {
                    self.kept.push(line_idx);
                }
                line_idx += 1;
            }
        }
        if line_idx != self.raw_count() {
            return Err(FollowError::Log(Error::BadLine { line: line_idx }));
        }
        Ok(())
    }
}

impl FollowStoreTrait for FollowStore {
    fn open(path: &Path, budget: Budget) -> Result<Self, FollowError> {
        let file = File::open(path).map_err(|err| FollowError::Io(err.to_string()))?;
        let len = file
            .metadata()
            .map_err(|err| FollowError::Io(err.to_string()))?
            .len();
        let mut store = Self {
            file,
            payload_limit: budget.payload_limit,
            block_limit: block_limit_of(budget.payload_limit),
            file_len: 0,
            anchors: vec![Anchor { off: 0, line: 0 }],
            complete: 0,
            scan: ScanState::default(),
            levels: Vec::new(),
            tail_off: 0,
            tail: Vec::new(),
            blocks: Vec::new(),
            kept: Vec::new(),
        };
        store.ingest_until(len)?;
        debug_assert!(store.resident_bytes() <= store.payload_limit);
        Ok(store)
    }

    fn poll(&mut self) -> Result<u64, FollowError> {
        let now = self
            .file
            .metadata()
            .map_err(|err| FollowError::Io(err.to_string()))?
            .len();
        if now < self.file_len {
            return Err(FollowError::Shrunk {
                previous: self.file_len,
                now,
            });
        }
        if now > self.file_len {
            self.ingest_until(now)?;
        }
        debug_assert!(self.resident_bytes() <= self.payload_limit);
        Ok(self.raw_count())
    }

    fn raw_lines(&self) -> u64 {
        self.raw_count()
    }

    fn resident_payload(&self) -> u64 {
        self.resident_bytes()
    }

    fn index_bytes(&self) -> u64 {
        (std::mem::size_of_val(self.anchors.as_slice())
            + self.levels.len()
            + std::mem::size_of_val(self.kept.as_slice())) as u64
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FollowError> {
        spec.validate().map_err(FollowError::Log)?;
        self.refilter(spec)?;
        debug_assert!(self.resident_bytes() <= self.payload_limit);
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
        let end = kept_start.saturating_add(u64::from(count)).min(kept_len);
        let mut slot = kept_start;
        while slot < end {
            let raw = self.kept[slot as usize];
            let span = self.span_of(raw)?;
            let mut content = Vec::new();
            self.read_range(span.content.start, span.content.end, &mut content, false)?;
            let level = decode_level(self.levels[raw as usize]);
            out.push(FollowLine {
                raw_line: raw,
                kept_index: slot,
                content,
                level,
            });
            slot += 1;
        }
        debug_assert!(self.resident_bytes() <= self.payload_limit);
        Ok(())
    }

    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FollowError> {
        let span = self.span_of(raw_line)?;
        self.read_range(span.content.start, span.content.end, out, false)?;
        debug_assert!(self.resident_bytes() <= self.payload_limit);
        Ok(())
    }

    fn line_at_offset(&mut self, offset: u64) -> Result<u64, FollowError> {
        if offset >= self.file_len {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: offset,
                len: self.file_len,
            }));
        }
        let index = self.anchor_for_offset(offset);
        let (start, end, line0, line1) = self.region(index);
        let spans = self.load_spans(start, end)?;
        if line1 - line0 != spans.len() as u64 {
            return Err(FollowError::Log(Error::BadLine { line: line0 }));
        }
        let mut line = line0;
        for span in spans {
            if offset < span.next_start() {
                debug_assert!(self.resident_bytes() <= self.payload_limit);
                return Ok(line);
            }
            line += 1;
        }
        Err(FollowError::Log(Error::BadLine { line: line0 }))
    }
}

#[cfg(test)]
mod tests {
    use super::FollowStore;
    use logbat_follow::check_follow;
    use std::path::PathBuf;

    #[test]
    fn follow_check() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/follow-check");
        check_follow::<FollowStore>(&dir).expect("check_follow");
    }
}
