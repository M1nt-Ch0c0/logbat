//! 单线程增量跟读。
//!
//! 行索引和级别常驻。正文只在不超过 `payload_limit` 的 `read_at` 窗口里出现，
//! 调用返回后不保留。换 `set_filter` / `set_regex` 时滑动窗口重滤全文件；
//! `poll` 只读新字节，并重判未完成的最后一行。

use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::fs::FileExt;
use std::path::Path;

use logbat_backend::FilterSpec;
use logbat_fuse::{Budget, FuseError, FuseLine, FusedStore};
use logbat_match::find_baseline;
use logbat_parse::parse_baseline;
use logbat_scan::scan_scalar;
use logbat_types::{
    line_kept, ByteSpan, Error, Level, LevelFilter, LineSpan, ScanState,
};
use memchr::memmem::Finder;
use regex_syntax::hir::literal::{ExtractKind, Extractor, Seq};
use regex_syntax::hir::{Hir, HirKind};

/// 磁盘是权威副本。索引里只留行界、级别和命中行号。
pub struct Store {
    file: File,
    budget: u64,
    /// 已经纳入索引的文件长度。
    len: u64,
    /// `bounds[i]` 是第 i 行的起点，`bounds[raw_lines]` 是已索引长度。
    bounds: Vec<u64>,
    terms: Vec<u8>,
    levels: Vec<u8>,
    kept: Vec<u64>,
    /// `scan_scalar(..., eof=false)` 扫完 `len` 之后的状态。半行不在这里提交。
    scan: ScanState,
    /// 最后一行是 eof 才补出来的半行（`terminator_len == 0`）。
    partial: bool,
    mode: Mode,
}

enum Mode {
    Unset,
    Literal {
        level: LevelFilter,
        include: Vec<Vec<u8>>,
        exclude: Vec<Vec<u8>>,
        fold: bool,
    },
    Regex(RegexCond),
}

struct RegexCond {
    re: regex::bytes::Regex,
    level: LevelFilter,
    kind: Kind,
}

enum Kind {
    /// 模式能匹配空串，每一行都算命中。
    All,
    /// 模式匹配不了任何字节串。
    Never,
    /// 纯字面量（或精确的字面量分支），memmem 即最终结果。
    Memmem(LitAny),
    /// 必现字面量先筛，再用 regex 确认。
    Confirm {
        prefixes: Option<LitAny>,
        suffixes: Option<LitAny>,
    },
}

struct LitAny {
    finders: Vec<Finder<'static>>,
}

impl LitAny {
    fn from_seq_lits(lits: &[regex_syntax::hir::literal::Literal]) -> Self {
        let finders = lits
            .iter()
            .filter(|lit| !lit.as_bytes().is_empty())
            .map(|lit| {
                memchr::memmem::FinderBuilder::new()
                    .build_forward_owned(lit.as_bytes().to_vec().into_boxed_slice())
            })
            .collect();
        Self { finders }
    }

    fn any(&self, text: &[u8]) -> bool {
        self.finders.iter().any(|finder| finder.find(text).is_some())
    }
}

impl RegexCond {
    fn compile(
        pattern: &str,
        case_insensitive: bool,
        level: LevelFilter,
    ) -> Result<Self, FuseError> {
        let re = regex::bytes::RegexBuilder::new(pattern)
            .unicode(false)
            .case_insensitive(case_insensitive)
            .build()
            .map_err(|err| {
                let text = err.to_string();
                FuseError::Regex(if text.is_empty() {
                    "invalid regex".to_string()
                } else {
                    text
                })
            })?;
        let kind = match regex_syntax::ParserBuilder::new()
            .utf8(false)
            .unicode(false)
            .case_insensitive(case_insensitive)
            .octal(false)
            .multi_line(false)
            .dot_matches_new_line(false)
            .build()
            .parse(pattern)
        {
            Ok(hir) => classify(&hir),
            Err(_) => Kind::Confirm {
                prefixes: None,
                suffixes: None,
            },
        };
        Ok(Self { re, level, kind })
    }

    fn matches(&self, text: &[u8]) -> bool {
        match &self.kind {
            Kind::All => true,
            Kind::Never => false,
            Kind::Memmem(lits) => lits.any(text),
            Kind::Confirm { prefixes, suffixes } => {
                if let Some(prefixes) = prefixes {
                    if !prefixes.any(text) {
                        return false;
                    }
                }
                if let Some(suffixes) = suffixes {
                    if !suffixes.any(text) {
                        return false;
                    }
                }
                self.re.is_match(text)
            }
        }
    }

    fn matches_everything(&self) -> bool {
        matches!(self.kind, Kind::All)
    }
}

fn classify(hir: &Hir) -> Kind {
    let prefixes = Extractor::new().kind(ExtractKind::Prefix).extract(hir);
    let suffixes = Extractor::new().kind(ExtractKind::Suffix).extract(hir);
    if !contains_look(hir) && prefixes.is_exact() && prefixes.is_finite() {
        if let Some(lits) = prefixes.literals() {
            if lits.is_empty() {
                return Kind::Never;
            }
            if lits.iter().any(|lit| lit.is_empty()) {
                return Kind::All;
            }
            return Kind::Memmem(LitAny::from_seq_lits(lits));
        }
    }
    let pre = constraint_from(prefixes);
    let suf = constraint_from(suffixes);
    if matches!(pre, Constraint::Impossible) || matches!(suf, Constraint::Impossible) {
        return Kind::Never;
    }
    Kind::Confirm {
        prefixes: match pre {
            Constraint::Any(v) => Some(v),
            _ => None,
        },
        suffixes: match suf {
            Constraint::Any(v) => Some(v),
            _ => None,
        },
    }
}

enum Constraint {
    None,
    Impossible,
    Any(LitAny),
}

fn constraint_from(seq: Seq) -> Constraint {
    if !seq.is_finite() {
        return Constraint::None;
    }
    let Some(lits) = seq.literals() else {
        return Constraint::None;
    };
    if lits.is_empty() {
        return Constraint::Impossible;
    }
    // 空字面量表示匹配可以避开所有非空前缀，不能拿来否决。
    if lits.iter().any(|lit| lit.is_empty()) {
        return Constraint::None;
    }
    // 分支太多就退回确认，避免每行扫一长串针。
    if lits.len() > 16 {
        return Constraint::None;
    }
    Constraint::Any(LitAny::from_seq_lits(lits))
}

fn contains_look(hir: &Hir) -> bool {
    match hir.kind() {
        HirKind::Look(_) => true,
        HirKind::Concat(xs) | HirKind::Alternation(xs) => xs.iter().any(contains_look),
        HirKind::Repetition(rep) => contains_look(&rep.sub),
        HirKind::Capture(cap) => contains_look(&cap.sub),
        HirKind::Empty | HirKind::Literal(_) | HirKind::Class(_) => false,
    }
}

impl Store {
    fn block(&self) -> usize {
        self.budget.max(1).min(usize::MAX as u64) as usize
    }

    fn raw_count(&self) -> u64 {
        self.terms.len() as u64
    }

    fn content_end(&self, line: u64) -> u64 {
        let i = line as usize;
        self.bounds[i + 1] - u64::from(self.terms[i])
    }

    fn stat_len(&self) -> Result<u64, FuseError> {
        self.file
            .metadata()
            .map(|meta| meta.len())
            .map_err(|err| FuseError::Io(err.to_string()))
    }

    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> Result<(), FuseError> {
        while !buf.is_empty() {
            match self.file.read_at(buf, offset) {
                Ok(0) => {
                    let now = self.stat_len()?;
                    if now < offset + buf.len() as u64 {
                        return Err(FuseError::Shrunk {
                            previous: self.len,
                            now,
                        });
                    }
                    return Err(FuseError::Io("short read".to_string()));
                }
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => return Err(FuseError::Io(err.to_string())),
            }
        }
        Ok(())
    }

    fn read_span(&self, start: u64, end: u64) -> Result<Vec<u8>, FuseError> {
        let n = usize::try_from(end - start).map_err(|_| {
            FuseError::Io(format!("span {start}..{end} does not fit usize"))
        })?;
        let mut buf = vec![0u8; n];
        if n > 0 {
            self.read_exact_at(&mut buf, start)?;
        }
        Ok(buf)
    }

    /// 文件变长时只扫 `[self.len, new_len)`。`judge` 为真时顺手更新命中。
    fn ingest(&mut self, new_len: u64, judge: bool) -> Result<(), FuseError> {
        if self.partial {
            let idx = self.raw_count() - 1;
            self.bounds.pop();
            self.terms.pop();
            self.levels.pop();
            if self.kept.last().copied() == Some(idx) {
                self.kept.pop();
            }
            self.partial = false;
        }

        let mut state = self.scan;
        let mut pos = self.len;
        let block = self.block();
        let incoming = usize::try_from(new_len - self.len).unwrap_or(block);
        let mut buf = vec![0u8; block.min(incoming).max(1)];
        let mut hits = Vec::new();
        let mut last_base = pos;
        let mut last_n = 0usize;

        if self.terms.is_empty() {
            let guess = (new_len / 48) as usize + 8;
            self.bounds.reserve(guess);
            self.terms.reserve(guess);
            self.levels.reserve(guess);
        }

        while pos < new_len {
            let n = block.min((new_len - pos) as usize);
            if buf.len() < n {
                buf.resize(n, 0);
            }
            self.read_exact_at(&mut buf[..n], pos)?;
            let mut spans = Vec::new();
            state = scan_scalar(pos, &buf[..n], state, false, &mut spans);
            for span in spans {
                self.add_span(span, pos, &buf[..n], judge, &mut hits)?;
            }
            last_base = pos;
            last_n = n;
            pos += n as u64;
        }

        self.scan = state;
        self.len = new_len;
        if let Some(start) = state.partial_start {
            let span = LineSpan::new(start, new_len, 0);
            let chunk_end = last_base + last_n as u64;
            if new_len > 0 && start >= last_base && new_len <= chunk_end && last_n > 0 {
                let s = (start - last_base) as usize;
                let e = (new_len - last_base) as usize;
                let text = buf[s..e].to_vec();
                self.add_text(span, &text, judge, &mut hits)?;
            } else {
                let text = self.read_span(start, new_len)?;
                self.add_text(span, &text, judge, &mut hits)?;
            }
            self.partial = true;
        }
        Ok(())
    }

    fn add_span(
        &mut self,
        span: LineSpan,
        base: u64,
        chunk: &[u8],
        judge: bool,
        hits: &mut Vec<ByteSpan>,
    ) -> Result<(), FuseError> {
        let start = span.content.start;
        let end = span.content.end;
        let chunk_end = base + chunk.len() as u64;
        if start >= base && end <= chunk_end {
            let s = (start - base) as usize;
            let e = (end - base) as usize;
            self.add_text(span, &chunk[s..e], judge, hits)
        } else {
            let text = self.read_span(start, end)?;
            self.add_text(span, &text, judge, hits)
        }
    }

    fn add_text(
        &mut self,
        span: LineSpan,
        text: &[u8],
        judge: bool,
        hits: &mut Vec<ByteSpan>,
    ) -> Result<(), FuseError> {
        let expect = *self.bounds.last().expect("bounds sentinel");
        if span.content.start != expect || text.len() as u64 != span.content.len() {
            return Err(FuseError::Log(Error::BadLine {
                line: self.raw_count(),
            }));
        }
        let parsed = parse_baseline(span.content.start, text);
        let level = parsed.level;
        let idx = self.raw_count();
        let keep = if judge {
            self.decide(level, text, hits)?
        } else {
            false
        };
        self.terms.push(span.terminator_len);
        self.levels.push(encode_level(level));
        self.bounds.push(span.next_start());
        if keep {
            self.kept.push(idx);
        }
        Ok(())
    }

    fn refresh(&mut self) -> Result<(), FuseError> {
        let now = self.stat_len()?;
        if now < self.len {
            return Err(FuseError::Shrunk {
                previous: self.len,
                now,
            });
        }
        if now > self.len {
            self.ingest(now, false)?;
        }
        Ok(())
    }

    fn refilter(&mut self) -> Result<(), FuseError> {
        self.kept.clear();
        let n = self.raw_count();
        if n == 0 {
            return Ok(());
        }
        if let Some(level) = self.level_only_filter() {
            for i in 0..n {
                let lv = decode_level(self.levels[i as usize]);
                if line_kept(lv, true, false, false, level) {
                    self.kept.push(i);
                }
            }
            return Ok(());
        }

        let block = self.block();
        let mut buf = vec![0u8; block];
        let mut hits = Vec::new();
        let mut i = 0u64;
        while i < n {
            let start = self.bounds[i as usize];
            let remain = self.len.saturating_sub(start);
            if remain == 0 {
                return Err(FuseError::Log(Error::BadLine { line: i }));
            }
            let nread = block.min(remain as usize);
            self.read_exact_at(&mut buf[..nread], start)?;
            let win_end = start + nread as u64;
            let before = i;
            while i < n {
                let cend = self.content_end(i);
                if cend > win_end {
                    break;
                }
                let s = (self.bounds[i as usize] - start) as usize;
                let e = (cend - start) as usize;
                let lv = decode_level(self.levels[i as usize]);
                if self.decide(lv, &buf[s..e], &mut hits)? {
                    self.kept.push(i);
                }
                i += 1;
            }
            if i == before {
                let cend = self.content_end(i);
                let text = self.read_span(start, cend)?;
                let lv = decode_level(self.levels[i as usize]);
                if self.decide(lv, &text, &mut hits)? {
                    self.kept.push(i);
                }
                i += 1;
            }
        }
        Ok(())
    }

    /// 没有包含、没有排除，或者正则本身匹配一切：不用读正文。
    fn level_only_filter(&self) -> Option<LevelFilter> {
        match &self.mode {
            Mode::Literal {
                level,
                include,
                exclude,
                ..
            } if include.is_empty() && exclude.is_empty() => Some(*level),
            Mode::Regex(cond) if cond.matches_everything() => Some(cond.level),
            _ => None,
        }
    }

    fn decide(
        &self,
        level: Option<Level>,
        text: &[u8],
        hits: &mut Vec<ByteSpan>,
    ) -> Result<bool, FuseError> {
        match &self.mode {
            Mode::Unset => Ok(false),
            Mode::Literal {
                level: filter,
                include,
                exclude,
                fold,
            } => {
                if !filter.allows(level) {
                    return Ok(false);
                }
                let include_hit = if include.is_empty() {
                    false
                } else {
                    any_needle(text, include, *fold, hits)?
                };
                if !include.is_empty() && !include_hit {
                    return Ok(false);
                }
                let exclude_hit = if exclude.is_empty() {
                    false
                } else {
                    any_needle(text, exclude, *fold, hits)?
                };
                Ok(line_kept(
                    level,
                    include.is_empty(),
                    include_hit,
                    exclude_hit,
                    *filter,
                ))
            }
            Mode::Regex(cond) => {
                if !line_kept(level, true, false, false, cond.level) {
                    return Ok(false);
                }
                Ok(cond.matches(text))
            }
        }
    }
}

fn any_needle(
    text: &[u8],
    needles: &[Vec<u8>],
    fold: bool,
    hits: &mut Vec<ByteSpan>,
) -> Result<bool, FuseError> {
    for needle in needles {
        hits.clear();
        find_baseline(0, text, needle, fold, hits).map_err(FuseError::Log)?;
        if !hits.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn encode_level(level: Option<Level>) -> u8 {
    match level {
        None => 0,
        Some(Level::Verbose) => 1,
        Some(Level::Debug) => 2,
        Some(Level::Info) => 3,
        Some(Level::Warn) => 4,
        Some(Level::Error) => 5,
        Some(Level::Fatal) => 6,
        Some(Level::Silent) => 7,
        Some(Level::Other(b)) => 0x80 | (b & 0x7f),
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
        other => Level::Other(other & 0x7f),
    })
}

impl FusedStore for Store {
    fn open(path: &Path, budget: Budget) -> Result<Self, FuseError> {
        let file = File::open(path).map_err(|err| FuseError::Io(err.to_string()))?;
        let mut store = Self {
            file,
            budget: budget.payload_limit,
            len: 0,
            bounds: vec![0],
            terms: Vec::new(),
            levels: Vec::new(),
            kept: Vec::new(),
            scan: ScanState::default(),
            partial: false,
            mode: Mode::Unset,
        };
        let len = store.stat_len()?;
        if len > 0 {
            store.ingest(len, false)?;
        }
        Ok(store)
    }

    fn poll(&mut self) -> Result<u64, FuseError> {
        let now = self.stat_len()?;
        if now < self.len {
            return Err(FuseError::Shrunk {
                previous: self.len,
                now,
            });
        }
        if now > self.len {
            self.ingest(now, true)?;
        }
        Ok(self.raw_count())
    }

    fn raw_lines(&self) -> u64 {
        self.raw_count()
    }

    fn resident_payload(&self) -> u64 {
        // 返回后不保留映射或正文缓存。行索引、级别、命中行号不计入。
        0
    }

    fn index_bytes(&self) -> u64 {
        let mut n = 0u64;
        n += self.bounds.len() as u64 * std::mem::size_of::<u64>() as u64;
        n += self.terms.len() as u64;
        n += self.levels.len() as u64;
        n += self.kept.len() as u64 * std::mem::size_of::<u64>() as u64;
        if let Mode::Literal {
            include, exclude, ..
        } = &self.mode
        {
            for needle in include.iter().chain(exclude.iter()) {
                n += needle.len() as u64;
            }
        }
        n
    }

    fn threads(&self) -> u32 {
        1
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FuseError> {
        spec.validate().map_err(FuseError::Log)?;
        self.refresh()?;
        self.mode = Mode::Literal {
            level: spec.level,
            include: spec.include.iter().map(|n| n.to_vec()).collect(),
            exclude: spec.exclude.iter().map(|n| n.to_vec()).collect(),
            fold: spec.ascii_case_fold,
        };
        self.refilter()?;
        Ok(self.kept.len() as u64)
    }

    fn set_regex(
        &mut self,
        pattern: &str,
        case_insensitive: bool,
        level: LevelFilter,
    ) -> Result<u64, FuseError> {
        let cond = RegexCond::compile(pattern, case_insensitive, level)?;
        self.refresh()?;
        self.mode = Mode::Regex(cond);
        self.refilter()?;
        Ok(self.kept.len() as u64)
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
        let n = u64::from(count).min(kept_len - kept_start);
        if n == 0 {
            return Ok(());
        }
        let first = self.kept[kept_start as usize];
        let last = self.kept[(kept_start + n - 1) as usize];
        let byte_lo = self.bounds[first as usize];
        let byte_hi = self.content_end(last);
        let span = byte_hi.saturating_sub(byte_lo);
        if span <= self.budget {
            let mut buf = vec![0u8; span as usize];
            if span > 0 {
                self.read_exact_at(&mut buf, byte_lo)?;
            }
            for k in 0..n {
                let kept_index = kept_start + k;
                let raw = self.kept[kept_index as usize];
                let s = (self.bounds[raw as usize] - byte_lo) as usize;
                let e = (self.content_end(raw) - byte_lo) as usize;
                out.push(FuseLine {
                    raw_line: raw,
                    kept_index,
                    content: buf[s..e].to_vec(),
                    level: decode_level(self.levels[raw as usize]),
                });
            }
            return Ok(());
        }
        for k in 0..n {
            let kept_index = kept_start + k;
            let raw = self.kept[kept_index as usize];
            let mut content = Vec::new();
            self.copy_line(raw, &mut content)?;
            out.push(FuseLine {
                raw_line: raw,
                kept_index,
                content,
                level: decode_level(self.levels[raw as usize]),
            });
        }
        Ok(())
    }

    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FuseError> {
        if raw_line >= self.raw_count() {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: raw_line,
                len: self.raw_count(),
            }));
        }
        let start = self.bounds[raw_line as usize];
        let end = self.content_end(raw_line);
        let n = (end - start) as usize;
        out.clear();
        out.resize(n, 0);
        if n > 0 {
            self.read_exact_at(out, start)?;
        }
        Ok(())
    }

    fn line_at_offset(&mut self, offset: u64) -> Result<u64, FuseError> {
        let len = self.len;
        if self.raw_count() == 0 || offset >= len {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len,
            }));
        }
        let i = match self.bounds.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        if i >= self.terms.len() {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len,
            }));
        }
        Ok(i as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefilter_matches_regex_engine() {
        let patterns = [
            "Caught.*window",
            "alpha.{0,80}Caught",
            "^bar",
            "bar$",
            "^$",
            "foo",
            "foo|bar",
            "a*",
            "a+",
            "x?",
            "foo\nbar",
            "(?i)foo",
            "",
        ];
        let lines: &[&[u8]] = &[
            b"",
            b"foo",
            b"bar",
            b"Foo",
            b"FOO",
            b"Caught window",
            b"window Caught",
            b"Caught\nwindow",
            b"alpha xx Caught",
            b"xbar",
            b"bar",
            b"foobar",
            b"a",
            b"bbb",
            b"foo\nbar",
        ];
        for pattern in patterns {
            for fold in [false, true] {
                let cond = RegexCond::compile(pattern, fold, LevelFilter::all())
                    .unwrap_or_else(|err| panic!("compile {pattern}: {err}"));
                for line in lines {
                    assert_eq!(
                        cond.matches(line),
                        cond.re.is_match(line),
                        "pattern {pattern:?} fold {fold} line {line:?} kind-mismatch"
                    );
                }
            }
        }
    }

    #[test]
    fn invalid_regex_is_nonempty() {
        match RegexCond::compile("(", false, LevelFilter::all()) {
            Err(FuseError::Regex(text)) => assert!(!text.is_empty()),
            Err(other) => panic!("unexpected {other}"),
            Ok(_) => panic!("invalid pattern compiled"),
        }
    }
}
