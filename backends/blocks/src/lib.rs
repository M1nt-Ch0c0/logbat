//! 64KiB 分块行表。
//!
//! 日志字节只有一份 `Vec<u8>`。每块记一个绝对基址（块号 × 64KiB），
//! 块内行起点是相对该基址的 `u32`。终结符不入库，需要时看原始字节。
//! 追加只重扫尚未封口的最后一块，加上新字节；已经写满的块不重建行起点。

#![deny(unsafe_code)]

use logbat_backend::{FilterSpec, LogStore, WindowLine};
use logbat_match::find_chosen;
use logbat_parse::parse_chosen;
use logbat_scan::scan_dispatch;
use logbat_types::{
    line_kept, ByteOffset, ByteSpan, Error, Level, LineSpan, ScanState,
};

/// 一块的字节数。基址是 `block_index * BLOCK`，相对起点一定放得进 `u32`。
pub const BLOCK: u64 = 64 * 1024;

/// 分块行表后端。`threads` 固定为 1。
#[derive(Debug)]
pub struct BlockStore {
    bytes: Vec<u8>,
    /// `block_lines[b]` 是起点落在块 `b` 的第一行下标。末尾多一个总行数。
    /// 整块都在某行中间时，相邻两项相等。
    block_lines: Vec<u32>,
    /// 相对所在块基址的行起点，按行号排列。
    starts: Vec<u32>,
    /// 0 是未解析，1..=7 对应 `Level::severity`（V..=S）。
    sev: Vec<u8>,
    kept: Vec<u32>,
    /// 过滤用的行标记，复用分配。bit0 包含命中，bit1 排除命中。
    scratch: Vec<u8>,
    hits: Vec<ByteSpan>,
}

fn blocks_needed(len: usize) -> usize {
    if len == 0 {
        0
    } else {
        (len - 1) / (BLOCK as usize) + 1
    }
}

fn severity_of(level: Option<Level>) -> u8 {
    match level {
        None => 0,
        Some(level) => level.severity() as u8,
    }
}

/// 只要级别。快路径和 `parse_chosen` 同一套文法；对不上就回退，避免半解析。
fn line_sev(line: &[u8]) -> u8 {
    match try_line_sev(line) {
        Some(sev) => sev,
        None => severity_of(parse_chosen(0, line).level),
    }
}

fn try_line_sev(line: &[u8]) -> Option<u8> {
    if line.last() == Some(&b'\r') {
        return None;
    }
    let year = line.get(4) == Some(&b'-');
    if year {
        if line.len() < 29 {
            return None;
        }
    } else if line.len() < 24 {
        return None;
    }
    let mut i = if year { 5 } else { 0 };
    let month = pair_at(line, i)?;
    if *line.get(i + 2)? != b'-' {
        return None;
    }
    let day = pair_at(line, i + 3)?;
    if *line.get(i + 5)? != b' ' {
        return None;
    }
    let hour = pair_at(line, i + 6)?;
    if *line.get(i + 8)? != b':' {
        return None;
    }
    let minute = pair_at(line, i + 9)?;
    if *line.get(i + 11)? != b':' {
        return None;
    }
    let second = pair_at(line, i + 12)?;
    if *line.get(i + 14)? != b'.' {
        return None;
    }
    if year {
        // YYYY 四位，年份本身不设范围。
        pair_at(line, 0)?;
        pair_at(line, 2)?;
        if line.get(4) != Some(&b'-') {
            return None;
        }
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59
    {
        return None;
    }
    i += 15;
    if i >= line.len() || !line[i].is_ascii_digit() {
        return None;
    }
    let mut digits = 0u8;
    while i < line.len() && line[i].is_ascii_digit() {
        digits += 1;
        if digits > 9 {
            return None;
        }
        i += 1;
    }
    if !(1..=9).contains(&digits) {
        return None;
    }
    i = skip_spaces(line, i)?;
    i = skip_u32(line, i)?;
    i = skip_spaces(line, i)?;
    i = skip_u32(line, i)?;
    i = skip_spaces(line, i)?;
    let level = Level::from_byte(*line.get(i)?)?;
    if !tag_ok(line, i + 1) {
        return None;
    }
    Some(level.severity() as u8)
}

fn pair_at(line: &[u8], i: usize) -> Option<u8> {
    let a = *line.get(i)?;
    let b = *line.get(i + 1)?;
    if !a.is_ascii_digit() || !b.is_ascii_digit() {
        return None;
    }
    Some((a - b'0') * 10 + (b - b'0'))
}

fn skip_spaces(line: &[u8], mut i: usize) -> Option<usize> {
    if line.get(i) != Some(&b' ') {
        return None;
    }
    i += 1;
    while line.get(i) == Some(&b' ') {
        i += 1;
    }
    Some(i)
}

fn skip_u32(line: &[u8], mut i: usize) -> Option<usize> {
    if !line.get(i).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut v: u32 = 0;
    while i < line.len() && line[i].is_ascii_digit() {
        let d = u32::from(line[i] - b'0');
        v = v.checked_mul(10)?.checked_add(d)?;
        i += 1;
    }
    Some(i)
}

fn tag_ok(line: &[u8], mut i: usize) -> bool {
    if line.get(i) != Some(&b' ') {
        return false;
    }
    i += 1;
    while line.get(i) == Some(&b' ') {
        i += 1;
    }
    while i < line.len() && line[i] != b':' {
        i += 1;
    }
    i < line.len()
}

fn level_of(sev: u8) -> Option<Level> {
    match sev {
        0 => None,
        1 => Some(Level::Verbose),
        2 => Some(Level::Debug),
        3 => Some(Level::Info),
        4 => Some(Level::Warn),
        5 => Some(Level::Error),
        6 => Some(Level::Fatal),
        7 => Some(Level::Silent),
        // 解析器只产出上面这些。留一条退路，避免静默变成未解析。
        byte => Some(Level::Other(byte)),
    }
}

/// 下一行起点前的字节：LF 是 1，CRLF 是 2，否则这行没有终结符。
fn terminator_len(bytes: &[u8], next: u64) -> u8 {
    if next == 0 {
        return 0;
    }
    let i = (next as usize).wrapping_sub(1);
    if i >= bytes.len() || bytes[i] != b'\n' {
        return 0;
    }
    if i > 0 && bytes[i - 1] == b'\r' {
        2
    } else {
        1
    }
}

fn needle_has_break(needle: &[u8]) -> bool {
    needle.contains(&b'\n') || needle.contains(&b'\r')
}

/// 行内是否出现 needle。不含 CR/LF 的 needle 不会跨行，也不可能只落在 CRLF 终结符上。
/// 大小写折叠只动 ASCII `A-Z`/`a-z`。重叠命中不用逐个记下：一行有一次就够。
fn mark_needle(
    bytes: &[u8],
    starts: &[u32],
    block_lines: &[u32],
    needle: &[u8],
    fold: bool,
    bit: u8,
    flags: &mut [u8],
) {
    if needle.is_empty() || bytes.len() < needle.len() || block_lines.len() < 2 {
        return;
    }
    let mut cursor = LineCursor { block: 0, local: 0 };
    if fold && has_ascii_letter(needle) {
        mark_fold(bytes, starts, block_lines, needle, bit, flags, &mut cursor);
    } else {
        let finder = memchr::memmem::Finder::new(needle);
        for at in finder.find_iter(bytes) {
            cursor.mark(starts, block_lines, at as u64, bit, flags);
        }
    }
}

fn has_ascii_letter(needle: &[u8]) -> bool {
    needle.iter().any(|b| b.is_ascii_alphabetic())
}

fn eq_ascii_fold(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() == needle.len()
        && hay
            .iter()
            .zip(needle)
            .all(|(h, n)| h.to_ascii_lowercase() == n.to_ascii_lowercase())
}

fn mark_fold(
    bytes: &[u8],
    starts: &[u32],
    block_lines: &[u32],
    needle: &[u8],
    bit: u8,
    flags: &mut [u8],
    cursor: &mut LineCursor,
) {
    let n = needle.len();
    // 有非字母就拿它当锚（必须原样相等）。否则用首字节的大小写两种。
    let anchor = needle
        .iter()
        .position(|b| !b.is_ascii_alphabetic())
        .unwrap_or(0);
    let anch = needle[anchor];
    let mut from = 0usize;
    while from + n <= bytes.len() {
        let window = from + anchor;
        let found = if anch.is_ascii_alphabetic() {
            memchr::memchr2(
                anch.to_ascii_lowercase(),
                anch.to_ascii_uppercase(),
                &bytes[window..],
            )
        } else {
            memchr::memchr(anch, &bytes[window..])
        };
        let Some(rel) = found else {
            break;
        };
        let at = window + rel;
        let start = at - anchor;
        if start + n <= bytes.len() && eq_ascii_fold(&bytes[start..start + n], needle) {
            cursor.mark(starts, block_lines, start as u64, bit, flags);
            match memchr::memchr(b'\n', &bytes[start..]) {
                Some(nl) => {
                    from = start + nl + 1;
                    continue;
                }
                None => break,
            }
        }
        from = start + 1;
    }
}

struct LineCursor {
    block: usize,
    local: usize,
}

impl LineCursor {
    fn mark(
        &mut self,
        starts: &[u32],
        block_lines: &[u32],
        off: u64,
        bit: u8,
        flags: &mut [u8],
    ) {
        let nblocks = block_lines.len() - 1;
        let nb = (off / BLOCK) as usize;
        if nb >= nblocks {
            return;
        }
        if nb != self.block {
            self.block = nb;
            self.local = 0;
        }
        let begin = block_lines[self.block] as usize;
        let end = block_lines[self.block + 1] as usize;
        let count = end - begin;
        let rel = (off - (self.block as u64) * BLOCK) as u32;
        if count == 0 {
            if begin > 0 {
                flags[begin - 1] |= bit;
            }
            return;
        }
        while self.local + 1 < count && starts[begin + self.local + 1] <= rel {
            self.local += 1;
        }
        if starts[begin + self.local] <= rel {
            flags[begin + self.local] |= bit;
        } else if begin > 0 {
            flags[begin - 1] |= bit;
        }
    }
}

impl BlockStore {
    fn reindex_all(&mut self) {
        self.starts.clear();
        self.sev.clear();
        self.block_lines.clear();
        self.kept.clear();
        if self.bytes.is_empty() {
            self.block_lines.push(0);
            return;
        }
        let guess = self.bytes.len() / 48 + 1;
        self.starts.reserve(guess);
        self.sev.reserve(guess);
        self.scan_from(0, ScanState::default());
    }

    /// 从 `from` 扫到流尾（`eof`）。起点早于 `from` 的行已经在表里，只重算级别。
    fn scan_from(&mut self, from: u64, state: ScanState) {
        let mut spans: Vec<LineSpan> = Vec::new();
        {
            let buf = &self.bytes[from as usize..];
            if buf.len() > 4096 {
                spans.reserve(buf.len() / 48 + 1);
            }
            scan_dispatch(from, buf, state, true, &mut spans);
        }
        let mut saw_partial = false;
        for span in spans {
            let start = span.content.start;
            let lo = start as usize;
            let hi = span.content.end as usize;
            let sev = line_sev(&self.bytes[lo..hi]);
            if start < from {
                debug_assert!(!saw_partial);
                debug_assert_eq!(state.partial_start, Some(start));
                saw_partial = true;
                let line = self.sev.len() - 1;
                self.sev[line] = sev;
                continue;
            }
            self.push_line(start, sev);
        }
        self.seal_blocks();
    }

    fn push_line(&mut self, start: u64, sev: u8) {
        let b = (start / BLOCK) as usize;
        let base = (b as u64) * BLOCK;
        debug_assert!(start >= base && start - base < BLOCK);
        let lines_now = self.starts.len() as u32;
        while self.block_lines.len() <= b {
            self.block_lines.push(lines_now);
        }
        self.starts.push((start - base) as u32);
        self.sev.push(sev);
    }

    fn seal_blocks(&mut self) {
        let nblocks = blocks_needed(self.bytes.len());
        let lines = self.starts.len() as u32;
        if nblocks == 0 {
            self.block_lines.clear();
            self.block_lines.push(0);
            return;
        }
        while self.block_lines.len() < nblocks {
            self.block_lines.push(lines);
        }
        debug_assert_eq!(self.block_lines.len(), nblocks);
        self.block_lines.push(lines);
    }

    /// 假定已经扫完 `[0, pos)`、且 `pos` 还不是 eof 语义下的流尾截断。
    /// `pos == len` 时用真实结尾：最后一个字节是 LF 才算行界，否则半行还开着。
    fn scan_state_at(&self, pos: u64) -> ScanState {
        if pos == 0 {
            return ScanState::default();
        }
        let len = self.bytes.len() as u64;
        debug_assert!(pos <= len);
        debug_assert!(pos == len || pos % BLOCK == 0);
        if pos == len {
            if self.bytes[pos as usize - 1] == b'\n' {
                return ScanState::default();
            }
            let line = self.starts.len() - 1;
            let prev_was_cr = self.bytes[pos as usize - 1] == b'\r';
            return ScanState::new(Some(self.line_start(line)), prev_was_cr);
        }
        let b = (pos / BLOCK) as usize;
        let first = self.block_lines[b] as usize;
        debug_assert!(first > 0, "非空流的第一行从 0 开始");
        let line = first - 1;
        if self.following_start(line) == Some(pos) {
            ScanState::default()
        } else {
            let prev_was_cr = self.bytes[pos as usize - 1] == b'\r';
            ScanState::new(Some(self.line_start(line)), prev_was_cr)
        }
    }

    fn following_start(&self, line: usize) -> Option<u64> {
        if line + 1 < self.starts.len() {
            Some(self.line_start(line + 1))
        } else {
            None
        }
    }

    fn line_start(&self, line: usize) -> u64 {
        let nblocks = self.block_lines.len() - 1;
        let b = self.block_lines[..nblocks]
            .partition_point(|&first| (first as usize) <= line)
            - 1;
        (b as u64) * BLOCK + u64::from(self.starts[line])
    }

    fn next_start(&self, line: usize) -> u64 {
        if line + 1 < self.starts.len() {
            self.line_start(line + 1)
        } else {
            self.bytes.len() as u64
        }
    }

    fn content_of(&self, line: usize) -> (ByteSpan, Option<Level>) {
        let start = self.line_start(line);
        let next = self.next_start(line);
        let term = terminator_len(&self.bytes, next);
        debug_assert!(next >= start + u64::from(term));
        (
            ByteSpan::new(start, next - u64::from(term)),
            level_of(self.sev[line]),
        )
    }

    fn filter_per_line(&mut self, spec: &FilterSpec<'_>) -> Result<u64, Error> {
        let n = self.starts.len();
        let include_empty = spec.include.is_empty();
        let fold = spec.ascii_case_fold;
        for i in 0..n {
            let level = level_of(self.sev[i]);
            if !spec.level.allows(level) {
                continue;
            }
            let (span, _) = self.content_of(i);
            let text = &self.bytes[span.start as usize..span.end as usize];
            let include_hit = if include_empty {
                false
            } else {
                let mut hit = false;
                for needle in spec.include {
                    self.hits.clear();
                    find_chosen(span.start, text, needle, fold, &mut self.hits)?;
                    if !self.hits.is_empty() {
                        hit = true;
                        break;
                    }
                }
                hit
            };
            let mut exclude_hit = false;
            for needle in spec.exclude {
                self.hits.clear();
                find_chosen(span.start, text, needle, fold, &mut self.hits)?;
                if !self.hits.is_empty() {
                    exclude_hit = true;
                    break;
                }
            }
            if line_kept(level, include_empty, include_hit, exclude_hit, spec.level) {
                self.kept.push(i as u32);
            }
        }
        Ok(self.kept.len() as u64)
    }
}

impl LogStore for BlockStore {
    fn open(bytes: Vec<u8>) -> Result<Self, Error> {
        let mut store = Self {
            bytes,
            block_lines: Vec::new(),
            starts: Vec::new(),
            sev: Vec::new(),
            kept: Vec::new(),
            scratch: Vec::new(),
            hits: Vec::new(),
        };
        store.reindex_all();
        Ok(store)
    }

    fn append(&mut self, extra: &[u8]) -> Result<(), Error> {
        if extra.is_empty() {
            return Ok(());
        }
        let old_len = self.bytes.len() as u64;
        if old_len == 0 {
            self.bytes.extend_from_slice(extra);
            self.reindex_all();
            return Ok(());
        }
        // 写满 64KiB 的块封口。没写满就整块重做；封口了就只扫新字节。
        // 半行和块尾的 CR 放进 ScanState，不把封口块的行起点表拆掉。
        let sealed = old_len % BLOCK == 0;
        let rescan_from = if sealed {
            old_len
        } else {
            (old_len / BLOCK) * BLOCK
        };
        let state = self.scan_state_at(rescan_from);
        let rescan_block = (rescan_from / BLOCK) as usize;
        let keep = self.block_lines[rescan_block] as usize;
        self.starts.truncate(keep);
        self.sev.truncate(keep);
        self.block_lines.truncate(rescan_block);
        self.kept.clear();
        self.bytes.extend_from_slice(extra);
        self.scan_from(rescan_from, state);
        Ok(())
    }

    fn raw_lines(&self) -> u64 {
        self.starts.len() as u64
    }

    fn index_bytes(&self) -> u64 {
        self.block_lines.len() as u64 * std::mem::size_of::<u32>() as u64
            + self.starts.len() as u64 * std::mem::size_of::<u32>() as u64
            + self.sev.len() as u64
    }

    fn threads(&self) -> u32 {
        1
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, Error> {
        for needle in spec.include.iter().chain(spec.exclude.iter()) {
            if needle.is_empty() {
                return Err(Error::EmptyNeedle);
            }
        }
        self.kept.clear();
        let n = self.starts.len();
        if n == 0 {
            return Ok(0);
        }
        let include_empty = spec.include.is_empty();
        if include_empty && spec.exclude.is_empty() {
            let mask = spec.level.mask;
            for (i, &sev) in self.sev.iter().enumerate() {
                if mask & (1u16 << sev) != 0 {
                    self.kept.push(i as u32);
                }
            }
            return Ok(self.kept.len() as u64);
        }
        let crosses = spec
            .include
            .iter()
            .chain(spec.exclude.iter())
            .any(|needle| needle_has_break(needle));
        if crosses {
            return self.filter_per_line(spec);
        }
        self.scratch.clear();
        self.scratch.resize(n, 0);
        for needle in spec.include {
            mark_needle(
                &self.bytes,
                &self.starts,
                &self.block_lines,
                needle,
                spec.ascii_case_fold,
                1,
                &mut self.scratch,
            );
        }
        for needle in spec.exclude {
            mark_needle(
                &self.bytes,
                &self.starts,
                &self.block_lines,
                needle,
                spec.ascii_case_fold,
                2,
                &mut self.scratch,
            );
        }
        let mask = spec.level.mask;
        for i in 0..n {
            let sev = self.sev[i];
            if mask & (1u16 << sev) == 0 {
                continue;
            }
            let flag = self.scratch[i];
            let include_hit = flag & 1 != 0;
            let exclude_hit = flag & 2 != 0;
            if (include_empty || include_hit) && !exclude_hit {
                self.kept.push(i as u32);
            }
        }
        Ok(self.kept.len() as u64)
    }

    fn kept(&self) -> u64 {
        self.kept.len() as u64
    }

    fn window(&self, kept_start: u64, count: u32, out: &mut Vec<WindowLine>) -> Result<(), Error> {
        let n = self.kept.len() as u64;
        if kept_start > n {
            return Err(Error::OutOfRange {
                requested: kept_start,
                len: n,
            });
        }
        let end = (kept_start + u64::from(count)).min(n);
        out.reserve((end - kept_start) as usize);
        for k in kept_start..end {
            let raw = self.kept[k as usize] as usize;
            let (content, level) = self.content_of(raw);
            out.push(WindowLine {
                raw_line: raw as u64,
                kept_index: k,
                content,
                level,
            });
        }
        Ok(())
    }

    fn line_at_offset(&self, offset: ByteOffset) -> Result<u64, Error> {
        let len = self.bytes.len() as u64;
        if offset >= len || self.starts.is_empty() {
            return Err(Error::OutOfRange {
                requested: offset,
                len,
            });
        }
        let b = (offset / BLOCK) as usize;
        let nblocks = self.block_lines.len() - 1;
        if b >= nblocks {
            return Err(Error::OutOfRange {
                requested: offset,
                len,
            });
        }
        let rel = (offset - (b as u64) * BLOCK) as u32;
        let begin = self.block_lines[b] as usize;
        let end = self.block_lines[b + 1] as usize;
        let local = self.starts[begin..end].partition_point(|&start| start <= rel);
        if local == 0 {
            if begin == 0 {
                return Err(Error::OutOfRange {
                    requested: offset,
                    len,
                });
            }
            return Ok((begin - 1) as u64);
        }
        Ok((begin + local - 1) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_backend::{check_store, hidden_filter, recompute};
    use logbat_types::{append_threadtime, LevelFilter, Newline, SEED_BENCH, SEED_DIFF};

    #[test]
    fn level_byte_matches_parse_chosen() {
        for case in logbat_types::parse_cases() {
            assert_eq!(
                line_sev(case.line),
                severity_of(parse_chosen(case.base, case.line).level),
                "parse case {}",
                case.name
            );
        }
        let mut bytes = Vec::new();
        append_threadtime(&mut bytes, 800, SEED_DIFF, 0, Newline::Mixed);
        let mut spans = Vec::new();
        logbat_scan::scan_dispatch(0, &bytes, logbat_types::ScanState::default(), true, &mut spans);
        for span in &spans {
            let text = &bytes[span.content.start as usize..span.content.end as usize];
            assert!(try_line_sev(text).is_some(), "good line missed fast path");
            assert_eq!(
                line_sev(text),
                severity_of(parse_chosen(span.content.start, text).level)
            );
        }
        let mut bad = Vec::new();
        append_threadtime(&mut bad, 400, SEED_BENCH, 7, Newline::Crlf);
        spans.clear();
        logbat_scan::scan_dispatch(0, &bad, logbat_types::ScanState::default(), true, &mut spans);
        for span in &spans {
            let text = &bad[span.content.start as usize..span.content.end as usize];
            assert_eq!(
                line_sev(text),
                severity_of(parse_chosen(span.content.start, text).level)
            );
        }
        for line in [
            b"".as_slice(),
            b"\r",
            b"nope",
            b"13-01 00:00:00.1  1  2 I tag: x",
            b"01-01 00:00:00.1  1  2 i tag: x",
            b"01-01 00:00:00.1  1  2 I tag x",
            b"01-32 00:00:00.1  1  2 I tag: x",
        ] {
            assert_eq!(
                line_sev(line),
                severity_of(parse_chosen(0, line).level),
                "{}",
                String::from_utf8_lossy(line)
            );
        }
    }

    fn assert_index_sane(store: &BlockStore) {
        if store.bytes.is_empty() {
            assert_eq!(store.raw_lines(), 0);
            assert!(store.line_at_offset(0).is_err());
            return;
        }
        assert!(store.raw_lines() > 0);
        assert_eq!(store.line_start(0), 0);
        let mut prev = 0u64;
        for i in 0..store.starts.len() {
            let start = store.line_start(i);
            if i > 0 {
                assert!(start > prev, "line {i} start {start} <= {prev}");
            }
            prev = start;
            assert_eq!(store.line_at_offset(start).unwrap(), i as u64);
            let next = store.next_start(i);
            if next > start {
                assert_eq!(store.line_at_offset(next - 1).unwrap(), i as u64);
            }
            let (content, _) = store.content_of(i);
            assert!(content.end <= next);
            assert_eq!(content.start, start);
        }
        assert!(store.line_at_offset(store.bytes.len() as u64).is_err());
        assert_eq!(*store.block_lines.last().unwrap() as usize, store.starts.len());
        assert_eq!(store.threads(), 1);
    }

    #[test]
    fn crlf_split_across_append_is_one_line() {
        let bytes = b"11-20 23:29:26.908  1  2 I tag     : foo\r".to_vec();
        let extra = b"\n11-20 23:29:26.909  1  2 I tag     : bar\n";
        check_store::<BlockStore>(bytes, extra).unwrap();
    }

    #[test]
    fn generated_log_matches_itself() {
        let mut bytes = Vec::new();
        append_threadtime(&mut bytes, 400, SEED_BENCH, 7, Newline::Mixed);
        let mut extra = Vec::new();
        append_threadtime(&mut extra, 40, SEED_BENCH ^ 3, 0, Newline::Lf);
        check_store::<BlockStore>(bytes, &extra).unwrap();
    }

    #[test]
    fn empty_then_append_and_custom_fold() {
        check_store::<BlockStore>(Vec::new(), b"a\r\nb\n").unwrap();
        let mut bytes = Vec::new();
        append_threadtime(&mut bytes, 300, SEED_DIFF, 2, Newline::Mixed);
        let mut store = BlockStore::open(bytes.clone()).unwrap();
        assert_index_sane(&store);
        let spec = logbat_backend::FilterSpec {
            level: LevelFilter::at_least(Level::Info),
            include: &[b"Test"],
            exclude: &[b"window"],
            ascii_case_fold: true,
        };
        let expect = recompute(&bytes, &spec);
        let n = store.set_filter(&spec).unwrap();
        assert_eq!(n, expect.kept.len() as u64);
        let mut out = Vec::new();
        store.window(0, n.min(u32::MAX as u64) as u32, &mut out).unwrap();
        assert_eq!(out.len(), expect.kept.len());
        for (k, row) in out.iter().enumerate() {
            let raw = expect.kept[k];
            assert_eq!(row.raw_line, raw);
            assert_eq!(row.content, expect.raw[raw as usize].span.content);
            assert_eq!(row.level, expect.raw[raw as usize].level);
        }
        let hidden = hidden_filter();
        let expect = recompute(&bytes, &hidden);
        assert_eq!(store.set_filter(&hidden).unwrap(), expect.kept.len() as u64);
    }

    #[test]
    fn sealed_block_starts_survive_append() {
        let bytes = vec![b'\n'; BLOCK as usize];
        let mut store = BlockStore::open(bytes).unwrap();
        assert_index_sane(&store);
        let before = store.starts.clone();
        assert_eq!(before.len(), BLOCK as usize);
        store.append(b"more\n").unwrap();
        assert_eq!(&store.starts[..before.len()], &before[..]);
        assert!(store.starts.len() > before.len());
        assert_index_sane(&store);
    }

    #[test]
    fn crlf_on_block_boundary_stays_one_line() {
        let mut bytes = vec![b'a'; BLOCK as usize];
        bytes[BLOCK as usize - 1] = b'\r';
        let extra = b"\nZ\n";
        let mut store = BlockStore::open(bytes.clone()).unwrap();
        assert_eq!(store.raw_lines(), 1);
        let sealed = store.starts.clone();
        store.append(extra).unwrap();
        assert_eq!(&store.starts[..sealed.len()], &sealed[..]);
        assert_eq!(store.raw_lines(), 2);
        let (content, _) = store.content_of(0);
        assert_eq!(content.end - content.start, BLOCK - 1);
        check_store::<BlockStore>(bytes, extra).unwrap();
    }

    #[test]
    fn partial_block_and_long_line_match_recompute() {
        let mut bytes = vec![b'b'; BLOCK as usize - 1];
        bytes[BLOCK as usize - 2] = b'\n';
        bytes[BLOCK as usize - 1 - 1] = b'\r';
        // 上面把倒数第二字节写成了 CR，最后一字节仍是 'b'。再补一个跨块长行。
        bytes.extend(std::iter::repeat(b'c').take(BLOCK as usize + 20));
        let extra = b"\r\nnext\n";
        check_store::<BlockStore>(bytes, extra).unwrap();

        let mut big = Vec::new();
        append_threadtime(&mut big, 2500, SEED_BENCH, 3, Newline::Mixed);
        assert!(big.len() > (BLOCK as usize) * 2, "len {}", big.len());
        let mut extra = Vec::new();
        append_threadtime(&mut extra, 80, SEED_BENCH ^ 11, 0, Newline::Lf);
        let mut store = BlockStore::open(big.clone()).unwrap();
        let sealed_upto = (big.len() as u64 / BLOCK) as usize;
        let keep = store.block_lines[sealed_upto] as usize;
        let prefix = store.starts[..keep].to_vec();
        store.append(&extra).unwrap();
        assert_eq!(&store.starts[..prefix.len()], &prefix[..]);
        assert_index_sane(&store);
        check_store::<BlockStore>(big, &extra).unwrap();
    }

    #[test]
    fn overlap_and_phrase_match_recompute() {
        let bytes = b"aaaa\nba\naa\nfoo bar\nFoo Bar\n".to_vec();
        fn check(bytes: &[u8], include: &[&[u8]], fold: bool) {
            let spec = FilterSpec {
                level: LevelFilter::all(),
                include,
                exclude: &[],
                ascii_case_fold: fold,
            };
            let expect = recompute(bytes, &spec);
            let mut store = BlockStore::open(bytes.to_vec()).unwrap();
            assert_eq!(store.set_filter(&spec).unwrap(), expect.kept.len() as u64);
            let mut out = Vec::new();
            store.window(0, 20, &mut out).unwrap();
            for (k, row) in out.iter().enumerate() {
                assert_eq!(row.raw_line, expect.kept[k]);
            }
        }
        check(&bytes, &[b"aa"], false);
        check(&bytes, &[b"foo bar"], false);
        check(&bytes, &[b"foo bar"], true);
        check(&bytes, &[b"AA"], true);
    }

    #[test]
    fn newline_inside_needle_does_not_cross_lines() {
        let bytes = b"foo\nbar\nfoo\nbar\n".to_vec();
        let mut store = BlockStore::open(bytes.clone()).unwrap();
        let spec = FilterSpec {
            level: LevelFilter::all(),
            include: &[b"foo\nbar"],
            exclude: &[],
            ascii_case_fold: false,
        };
        let expect = recompute(&bytes, &spec);
        assert_eq!(store.set_filter(&spec).unwrap(), expect.kept.len() as u64);
        assert_eq!(store.kept(), 0, "跨行字节不算一行里的子串");
    }
}
