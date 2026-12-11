//! 顺序重滤对照。磁盘文件是正文权威副本。
//!
//! 过滤在不超过 `budget.payload_limit` 的 `read_at` 窗口上滑动完成，不把文件读进
//! 一个 `Vec<u8>`。行索引、级别和命中行号可以常驻，不计入 `resident_payload`。
//!
//! `poll` 在已经设过条件时从偏移 0 整段重滤，不只扫新尾巴。半行和跨窗口的 CR+LF
//! 交给 `scan_scalar` 的 [`ScanState`]。

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

use logbat_backend::FilterSpec;
use logbat_fuse::{Budget, FuseError, FuseLine, FusedStore};
use logbat_match::find_baseline;
use logbat_parse::parse_baseline;
use logbat_scan::scan_scalar;
use logbat_types::{line_kept, ByteSpan, Error, Level, LevelFilter, LineSpan, ScanState};

/// 单线程滑动窗口。`threads` 固定为 1。
pub struct ScanStore {
    file: File,
    budget: u64,
    /// 当前 `read_at` 缓存。长度不超过 `budget`。
    window: Vec<u8>,
    /// 上次成功看到的文件长度。变短则 `poll` 返回 `Shrunk`。
    file_len: u64,
    lines: Vec<LineRec>,
    kept: Vec<u32>,
    cond: Cond,
}

#[derive(Clone, Copy)]
struct LineRec {
    start: u64,
    end: u64,
    term: u8,
    /// `0` 表示没有级别，否则是 `Level::as_byte`。
    level: u8,
}

enum Cond {
    None,
    Literal(LiteralCond),
    Regex(RegexCond),
}

struct LiteralCond {
    level: LevelFilter,
    include: Vec<Vec<u8>>,
    exclude: Vec<Vec<u8>>,
    fold: bool,
}

struct RegexCond {
    re: regex::bytes::Regex,
    level: LevelFilter,
    fast: FastPat,
}

enum FastPat {
    /// 交给 `regex::bytes`。
    Engine,
    /// 模式整体是字面量，可选 `^` / `$`。
    Literal {
        bytes: Vec<u8>,
        anchored_start: bool,
        anchored_end: bool,
        fold: bool,
    },
    /// 这些字面量必须按顺序出现，命中后再用正则确认。
    Ordered { parts: Vec<Vec<u8>>, fold: bool },
}

impl ScanStore {
    fn io(err: std::io::Error) -> FuseError {
        FuseError::Io(err.to_string())
    }

    fn stat_len(&self) -> Result<u64, FuseError> {
        Ok(self.file.metadata().map_err(Self::io)?.len())
    }

    fn load_window(&mut self, off: u64, n: usize) -> Result<(), FuseError> {
        if n as u64 > self.budget {
            return Err(FuseError::Io("window exceeds payload budget".into()));
        }
        self.window.resize(n, 0);
        if n > 0 {
            self.file.read_exact_at(&mut self.window, off).map_err(Self::io)?;
        }
        Ok(())
    }

    /// 从偏移 0 重建行索引。条件已经设过时，同一遍里整段重滤。
    fn rescan(&mut self) -> Result<(), FuseError> {
        let len = self.stat_len()?;
        if len < self.file_len {
            return Err(FuseError::Shrunk {
                previous: self.file_len,
                now: len,
            });
        }
        self.file_len = len;
        self.lines.clear();
        self.kept.clear();
        self.window.clear();
        if len == 0 {
            return Ok(());
        }
        let budget = usize::try_from(self.budget).unwrap_or(usize::MAX);
        if budget == 0 {
            return Err(FuseError::Io("payload budget is 0".into()));
        }

        let mut buf: Vec<u8> = Vec::new();
        let mut buf_off: u64 = 0;
        let mut file_pos: u64 = 0;
        let mut spans: Vec<LineSpan> = Vec::new();
        let mut hits: Vec<ByteSpan> = Vec::new();

        loop {
            if file_pos >= len && buf.is_empty() {
                break;
            }
            if file_pos < len {
                let room = budget.saturating_sub(buf.len());
                if room == 0 {
                    self.oversize_line(&mut buf, &mut buf_off, &mut file_pos, len, &mut hits)?;
                    continue;
                }
                let n = room.min((len - file_pos) as usize);
                let at = buf.len();
                buf.resize(at + n, 0);
                self.file
                    .read_exact_at(&mut buf[at..], file_pos)
                    .map_err(Self::io)?;
                file_pos += n as u64;
            }
            let eof = file_pos >= len;
            spans.clear();
            // 窗口从当前半行的起点开始，CR 还在缓冲里，所以携带状态用默认值。
            // 返回的 `partial_start` / `prev_was_cr` 决定下一块怎么接。
            let state = scan_scalar(buf_off, &buf, ScanState::default(), eof, &mut spans);
            for span in spans.iter().copied() {
                if span.content.start < buf_off || span.content.end > buf_off + buf.len() as u64 {
                    return Err(FuseError::Io("line escaped the read window".into()));
                }
                let s = (span.content.start - buf_off) as usize;
                let e = (span.content.end - buf_off) as usize;
                self.push_line(
                    span.content.start,
                    span.content.end,
                    span.terminator_len,
                    &buf[s..e],
                    &mut hits,
                )?;
            }
            if eof {
                break;
            }
            match state.partial_start {
                Some(start) => {
                    debug_assert!(state.prev_was_cr == (buf.last() == Some(&b'\r')));
                    let rel = (start - buf_off) as usize;
                    buf.copy_within(rel.., 0);
                    buf.truncate(buf.len() - rel);
                    buf_off = start;
                }
                None => {
                    buf.clear();
                    buf_off = file_pos;
                }
            }
        }
        if buf.len() as u64 > self.budget {
            buf.clear();
        }
        self.window = buf;
        Ok(())
    }

    /// 一行已经占满预算还没有换行。继续用 `ScanState` 的 CR 携带找行尾，
    /// 正文放进调用期间的临时缓冲，不留在 `window` 里。
    fn oversize_line(
        &mut self,
        buf: &mut Vec<u8>,
        buf_off: &mut u64,
        file_pos: &mut u64,
        len: u64,
        hits: &mut Vec<ByteSpan>,
    ) -> Result<(), FuseError> {
        let start = *buf_off;
        let mut acc = std::mem::take(buf);
        let mut prev_cr = acc.last() == Some(&b'\r');
        let mut chunk = vec![0u8; 8 * 1024];
        while *file_pos < len {
            let n = ((len - *file_pos) as usize).min(chunk.len());
            self.file
                .read_exact_at(&mut chunk[..n], *file_pos)
                .map_err(Self::io)?;
            if let Some(i) = chunk[..n].iter().position(|&b| b == b'\n') {
                let cr = if i == 0 {
                    prev_cr
                } else {
                    chunk[i - 1] == b'\r'
                };
                if i == 0 && cr {
                    acc.pop();
                } else {
                    let take = if cr { i - 1 } else { i };
                    acc.extend_from_slice(&chunk[..take]);
                }
                let end = start + acc.len() as u64;
                let term = 1 + u8::from(cr);
                self.push_line(start, end, term, &acc, hits)?;
                *file_pos += i as u64 + 1;
                *buf_off = *file_pos;
                return Ok(());
            }
            acc.extend_from_slice(&chunk[..n]);
            prev_cr = chunk[n - 1] == b'\r';
            *file_pos += n as u64;
        }
        let end = start + acc.len() as u64;
        self.push_line(start, end, 0, &acc, hits)?;
        *buf_off = *file_pos;
        Ok(())
    }

    fn push_line(
        &mut self,
        start: u64,
        end: u64,
        term: u8,
        text: &[u8],
        hits: &mut Vec<ByteSpan>,
    ) -> Result<(), FuseError> {
        let parsed = parse_baseline(start, text);
        let level = parsed.level;
        let level_b = match level.and_then(Level::as_byte) {
            Some(b) if b != 0 => b,
            _ => 0,
        };
        let idx = self.lines.len();
        if idx > u32::MAX as usize {
            return Err(FuseError::Io("too many lines for u32 index".into()));
        }
        self.lines.push(LineRec {
            start,
            end,
            term,
            level: level_b,
        });
        if keep_line(&self.cond, level, text, hits)? {
            self.kept.push(idx as u32);
        }
        Ok(())
    }

    fn refilter(&mut self) -> Result<u64, FuseError> {
        self.kept.clear();
        if matches!(self.cond, Cond::None) || self.lines.is_empty() {
            return Ok(0);
        }
        let budget = usize::try_from(self.budget).unwrap_or(usize::MAX);
        let mut hits = Vec::new();
        let mut i = 0usize;
        while i < self.lines.len() {
            if let Some(keep) = keep_known(&self.cond, decode_level(self.lines[i].level)) {
                if keep {
                    self.kept.push(i as u32);
                }
                i += 1;
                continue;
            }
            let line = self.lines[i];
            let line_len = (line.end - line.start) as usize;
            if line_len > budget {
                let mut tmp = vec![0u8; line_len];
                if line_len > 0 {
                    self.file.read_exact_at(&mut tmp, line.start).map_err(Self::io)?;
                }
                let level = decode_level(self.lines[i].level);
                if keep_line(&self.cond, level, &tmp, &mut hits)? {
                    self.kept.push(i as u32);
                }
                i += 1;
                continue;
            }
            let n = budget.min((self.file_len - line.start) as usize);
            let win_off = line.start;
            self.load_window(win_off, n)?;
            loop {
                if i >= self.lines.len() {
                    break;
                }
                let line = self.lines[i];
                if line.start < win_off || line.end > win_off + self.window.len() as u64 {
                    break;
                }
                if let Some(keep) = keep_known(&self.cond, decode_level(line.level)) {
                    if keep {
                        self.kept.push(i as u32);
                    }
                    i += 1;
                    continue;
                }
                let s = (line.start - win_off) as usize;
                let e = (line.end - win_off) as usize;
                let level = decode_level(line.level);
                let keep = keep_line(&self.cond, level, &self.window[s..e], &mut hits)?;
                if keep {
                    self.kept.push(i as u32);
                }
                i += 1;
            }
        }
        Ok(self.kept.len() as u64)
    }

    fn line_rec(&self, raw_line: u64) -> Result<LineRec, FuseError> {
        self.lines.get(raw_line as usize).copied().ok_or(FuseError::Log(
            Error::OutOfRange {
                requested: raw_line,
                len: self.lines.len() as u64,
            },
        ))
    }

    fn read_range(&self, start: u64, end: u64, out: &mut Vec<u8>) -> Result<(), FuseError> {
        let n = (end - start) as usize;
        out.clear();
        out.resize(n, 0);
        if n > 0 {
            self.file.read_exact_at(out, start).map_err(Self::io)?;
        }
        Ok(())
    }
}

impl FusedStore for ScanStore {
    fn open(path: &Path, budget: Budget) -> Result<Self, FuseError> {
        let file = File::open(path).map_err(Self::io)?;
        let mut store = Self {
            file,
            budget: budget.payload_limit,
            window: Vec::new(),
            file_len: 0,
            lines: Vec::new(),
            kept: Vec::new(),
            cond: Cond::None,
        };
        store.rescan()?;
        Ok(store)
    }

    fn poll(&mut self) -> Result<u64, FuseError> {
        // 对照：不管文件长了多少，都从开头重扫、按当前条件整段重滤。
        self.rescan()?;
        Ok(self.lines.len() as u64)
    }

    fn raw_lines(&self) -> u64 {
        self.lines.len() as u64
    }

    fn resident_payload(&self) -> u64 {
        self.window.len() as u64
    }

    fn index_bytes(&self) -> u64 {
        (self.lines.capacity() * std::mem::size_of::<LineRec>()
            + self.kept.capacity() * std::mem::size_of::<u32>()) as u64
    }

    fn threads(&self) -> u32 {
        1
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FuseError> {
        spec.validate().map_err(FuseError::Log)?;
        self.cond = Cond::Literal(LiteralCond {
            level: spec.level,
            include: spec.include.iter().map(|n| n.to_vec()).collect(),
            exclude: spec.exclude.iter().map(|n| n.to_vec()).collect(),
            fold: spec.ascii_case_fold,
        });
        self.refilter()
    }

    fn set_regex(
        &mut self,
        pattern: &str,
        case_insensitive: bool,
        level: LevelFilter,
    ) -> Result<u64, FuseError> {
        let re = regex::bytes::RegexBuilder::new(pattern)
            .unicode(false)
            .case_insensitive(case_insensitive)
            .multi_line(false)
            .dot_matches_new_line(false)
            .build()
            .map_err(|err| {
                let text = err.to_string();
                FuseError::Regex(if text.is_empty() {
                    "invalid regex".into()
                } else {
                    text
                })
            })?;
        self.cond = Cond::Regex(RegexCond {
            re,
            level,
            fast: classify(pattern, case_insensitive),
        });
        self.refilter()
    }

    fn kept(&self) -> u64 {
        self.kept.len() as u64
    }

    fn window(
        &mut self,
        kept_start: u64,
        count: u32,
        out: &mut Vec<FuseLine>,
    ) -> Result<(), FuseError> {
        out.clear();
        let kept_len = self.kept.len() as u64;
        if kept_start > kept_len {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: kept_start,
                len: kept_len,
            }));
        }
        let avail = (kept_len - kept_start).min(u64::from(count)) as usize;
        out.reserve(avail);
        for slot in 0..avail {
            let kept_index = kept_start + slot as u64;
            let raw = u64::from(self.kept[kept_index as usize]);
            let line = self.lines[raw as usize];
            let mut content = Vec::new();
            self.read_range(line.start, line.end, &mut content)?;
            out.push(FuseLine {
                raw_line: raw,
                kept_index,
                content,
                level: decode_level(line.level),
            });
        }
        Ok(())
    }

    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FuseError> {
        let line = self.line_rec(raw_line)?;
        self.read_range(line.start, line.end, out)
    }

    fn line_at_offset(&mut self, offset: u64) -> Result<u64, FuseError> {
        if offset >= self.file_len {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len: self.file_len,
            }));
        }
        let i = self.lines.partition_point(|line| line.start <= offset);
        if i == 0 {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len: self.file_len,
            }));
        }
        let idx = i - 1;
        let line = &self.lines[idx];
        let next = line.end + u64::from(line.term);
        if offset >= next {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len: self.file_len,
            }));
        }
        Ok(idx as u64)
    }
}

fn decode_level(b: u8) -> Option<Level> {
    if b == 0 {
        None
    } else {
        Level::from_byte(b)
    }
}

/// `Some` 表示不用看正文就能决定。级别被拒，或只有级别条件时，不必读字节。
fn keep_known(cond: &Cond, level: Option<Level>) -> Option<bool> {
    match cond {
        Cond::None => Some(false),
        Cond::Literal(spec) => {
            if !spec.level.allows(level) {
                Some(false)
            } else if spec.include.is_empty() && spec.exclude.is_empty() {
                Some(true)
            } else {
                None
            }
        }
        Cond::Regex(spec) => {
            if !line_kept(level, true, false, false, spec.level) {
                Some(false)
            } else {
                None
            }
        }
    }
}

fn keep_line(
    cond: &Cond,
    level: Option<Level>,
    text: &[u8],
    hits: &mut Vec<ByteSpan>,
) -> Result<bool, FuseError> {
    match cond {
        Cond::None => Ok(false),
        Cond::Literal(spec) => literal_keep(spec, level, text, hits),
        Cond::Regex(spec) => Ok(regex_keep(spec, level, text)),
    }
}

fn literal_keep(
    spec: &LiteralCond,
    level: Option<Level>,
    text: &[u8],
    hits: &mut Vec<ByteSpan>,
) -> Result<bool, FuseError> {
    if !spec.level.allows(level) {
        return Ok(false);
    }
    let include_hit = if spec.include.is_empty() {
        false
    } else {
        let mut any = false;
        for needle in &spec.include {
            hits.clear();
            find_baseline(0, text, needle, spec.fold, hits).map_err(FuseError::Log)?;
            if !hits.is_empty() {
                any = true;
                break;
            }
        }
        any
    };
    let exclude_hit = if spec.exclude.is_empty() {
        false
    } else {
        let mut any = false;
        for needle in &spec.exclude {
            hits.clear();
            find_baseline(0, text, needle, spec.fold, hits).map_err(FuseError::Log)?;
            if !hits.is_empty() {
                any = true;
                break;
            }
        }
        any
    };
    Ok(line_kept(
        level,
        spec.include.is_empty(),
        include_hit,
        exclude_hit,
        spec.level,
    ))
}

fn regex_keep(spec: &RegexCond, level: Option<Level>, text: &[u8]) -> bool {
    line_kept(level, true, false, false, spec.level) && spec.fast.hit(text, &spec.re)
}

impl FastPat {
    fn hit(&self, text: &[u8], re: &regex::bytes::Regex) -> bool {
        match self {
            FastPat::Engine => re.is_match(text),
            FastPat::Literal {
                bytes,
                anchored_start,
                anchored_end,
                fold,
            } => literal_eq(text, bytes, *anchored_start, *anchored_end, *fold),
            FastPat::Ordered { parts, fold } => {
                ordered_contains(text, parts, *fold) && re.is_match(text)
            }
        }
    }
}

fn literal_eq(text: &[u8], needle: &[u8], start: bool, end: bool, fold: bool) -> bool {
    if start && end {
        eq_fold(text, needle, fold)
    } else if start {
        text.len() >= needle.len() && eq_fold(&text[..needle.len()], needle, fold)
    } else if end {
        text.len() >= needle.len() && eq_fold(&text[text.len() - needle.len()..], needle, fold)
    } else {
        contains_fold(text, needle, fold)
    }
}

fn eq_fold(hay: &[u8], needle: &[u8], fold: bool) -> bool {
    if hay.len() != needle.len() {
        return false;
    }
    if !fold {
        hay == needle
    } else {
        hay.eq_ignore_ascii_case(needle)
    }
}

fn contains_fold(hay: &[u8], needle: &[u8], fold: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    if !fold {
        return memchr::memmem::find(hay, needle).is_some();
    }
    if hay.len() < needle.len() {
        return false;
    }
    let last = hay.len() - needle.len();
    (0..=last).any(|i| hay[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

fn ordered_contains(hay: &[u8], parts: &[Vec<u8>], fold: bool) -> bool {
    let mut from = 0usize;
    for part in parts {
        if part.is_empty() {
            continue;
        }
        match find_from(hay, part, from, fold) {
            Some(pos) => from = pos + part.len(),
            None => return false,
        }
    }
    true
}

fn find_from(hay: &[u8], needle: &[u8], from: usize, fold: bool) -> Option<usize> {
    if from > hay.len() {
        return None;
    }
    let sub = &hay[from..];
    if !fold {
        return memchr::memmem::find(sub, needle).map(|pos| from + pos);
    }
    if needle.is_empty() {
        return Some(from);
    }
    if sub.len() < needle.len() {
        return None;
    }
    let last = sub.len() - needle.len();
    (0..=last)
        .find(|&i| sub[i..i + needle.len()].eq_ignore_ascii_case(needle))
        .map(|i| from + i)
}

/// 只识别「字面量与 `.` 量词串联」这种必现字面量。其余交给正则引擎，不按具体模式写死。
fn classify(pattern: &str, fold: bool) -> FastPat {
    match parse_fast(pattern) {
        Some(ParsedFast::Literal {
            bytes,
            anchored_start,
            anchored_end,
        }) => FastPat::Literal {
            bytes,
            anchored_start,
            anchored_end,
            fold,
        },
        Some(ParsedFast::Ordered(parts)) if !parts.is_empty() => FastPat::Ordered { parts, fold },
        _ => FastPat::Engine,
    }
}

enum ParsedFast {
    Literal {
        bytes: Vec<u8>,
        anchored_start: bool,
        anchored_end: bool,
    },
    Ordered(Vec<Vec<u8>>),
}

fn parse_fast(pattern: &str) -> Option<ParsedFast> {
    let b = pattern.as_bytes();
    let mut i = 0usize;
    let mut anchored_start = false;
    if i < b.len() && b[i] == b'^' {
        anchored_start = true;
        i += 1;
    }
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut saw_dot = false;
    while i < b.len() {
        if b[i] == b'$' && i + 1 == b.len() {
            break;
        }
        if b[i] == b'.' {
            if !cur.is_empty() {
                parts.push(std::mem::take(&mut cur));
            }
            saw_dot = true;
            i += 1;
            i = skip_quantifier(b, i)?;
            continue;
        }
        if is_meta(b[i]) {
            return None;
        }
        let (byte, next) = parse_atom(b, i)?;
        cur.push(byte);
        i = next;
    }
    let anchored_end = i < b.len() && b[i] == b'$';
    if anchored_end {
        i += 1;
    }
    if i != b.len() {
        return None;
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    if parts.is_empty() {
        return None;
    }
    if !saw_dot && parts.len() == 1 {
        return Some(ParsedFast::Literal {
            bytes: parts.pop().unwrap(),
            anchored_start,
            anchored_end,
        });
    }
    Some(ParsedFast::Ordered(parts))
}

fn is_meta(b: u8) -> bool {
    matches!(
        b,
        b'^' | b'$' | b'.' | b'|' | b'*' | b'+' | b'?' | b'(' | b')' | b'[' | b']' | b'{' | b'}'
            | b'\\'
    )
}

fn parse_atom(bytes: &[u8], i: usize) -> Option<(u8, usize)> {
    if bytes[i] != b'\\' {
        return Some((bytes[i], i + 1));
    }
    let n = *bytes.get(i + 1)?;
    let byte = match n {
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'a' => 0x07,
        b'f' => 0x0c,
        b'v' => 0x0b,
        b'\\' | b'.' | b'*' | b'+' | b'?' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'|'
        | b'^' | b'$' | b'/' => n,
        _ => return None,
    };
    Some((byte, i + 2))
}

fn skip_quantifier(bytes: &[u8], i: usize) -> Option<usize> {
    if i >= bytes.len() {
        return Some(i);
    }
    match bytes[i] {
        b'*' | b'+' | b'?' => {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'?' {
                j += 1;
            }
            Some(j)
        }
        b'{' => {
            let mut j = i + 1;
            if j >= bytes.len() || !bytes[j].is_ascii_digit() {
                return None;
            }
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b',' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
            }
            if j >= bytes.len() || bytes[j] != b'}' {
                return None;
            }
            j += 1;
            if j < bytes.len() && bytes[j] == b'?' {
                j += 1;
            }
            Some(j)
        }
        _ => Some(i),
    }
}

#[cfg(test)]
mod fast_tests {
    use super::*;

    #[test]
    fn fast_path_matches_regex_engine() {
        let patterns = [
            ("Caught.*window", false),
            ("alpha.{0,80}Caught", false),
            ("^bar", false),
            ("bar$", false),
            ("^bar$", false),
            ("foo\nbar", false),
            ("literal", true),
            (r"foo\.bar", false),
            ("a.*aa", false),
        ];
        let mut lines: Vec<Vec<u8>> = vec![
            b"Caught the window".to_vec(),
            b"window then Caught".to_vec(),
            b"Caughtwindow".to_vec(),
            b"alpha Caught".to_vec(),
            b"bar".to_vec(),
            b"xbar".to_vec(),
            b"barx".to_vec(),
            b"foo".to_vec(),
            b"foo.bar".to_vec(),
            b"LITERAL".to_vec(),
            b"aa".to_vec(),
            b"aaa".to_vec(),
            b"".to_vec(),
        ];
        lines.push({
            let mut v = b"alpha".to_vec();
            v.extend(std::iter::repeat(b'x').take(80));
            v.extend_from_slice(b"Caught");
            v
        });
        lines.push({
            let mut v = b"alpha".to_vec();
            v.extend(std::iter::repeat(b'x').take(81));
            v.extend_from_slice(b"Caught");
            v
        });
        for (pat, fold) in patterns {
            let re = regex::bytes::RegexBuilder::new(pat)
                .unicode(false)
                .case_insensitive(fold)
                .build()
                .unwrap();
            let fast = classify(pat, fold);
            for line in &lines {
                assert_eq!(
                    fast.hit(line, &re),
                    re.is_match(line),
                    "pat {pat:?} fold {fold} line {line:?}"
                );
            }
        }
    }
}
