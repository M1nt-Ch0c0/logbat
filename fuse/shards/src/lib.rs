//! 按文件字节区间分片。最多 8 个线程，每片用 `read_at` 滑动，
//! 同时存在的窗口之和不超过 `budget.payload_limit`。
//! 行索引常驻，不算 payload。poll 只重做未结束的最后一行和新尾巴。

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::thread;

use logbat_backend::FilterSpec;
use logbat_fuse::{Budget, FuseError, FuseLine, FusedStore};
use logbat_match::find_baseline;
use logbat_parse::parse_baseline;
use logbat_scan::scan_memchr;
use logbat_types::{line_kept, ByteSpan, Error, Level, LevelFilter, ScanState};
use memchr::memmem::Finder;
use regex::bytes::Regex;
use regex::bytes::RegexBuilder;
use regex_syntax::hir::{Hir, HirKind};
use regex_syntax::ParserBuilder;

const MAX_THREADS: u32 = 8;

pub struct Shards {
    file: File,
    len: u64,
    budget: u64,
    /// 行内容起点。下一行起点是下一个元素，最后一行到 `len`。
    starts: Vec<u64>,
    /// 0 无终结符，1 LF，2 CRLF。
    terms: Vec<u8>,
    /// 0 = 没有级别，否则 `Level::severity()`。
    levels: Vec<u8>,
    kept: Vec<u64>,
    cond: Cond,
    /// 真正 spawn 过的最大线程数。只有一片时是 1。
    threads: u32,
}

enum Cond {
    None,
    Literal {
        level: LevelFilter,
        include: Vec<Vec<u8>>,
        exclude: Vec<Vec<u8>>,
        fold: bool,
    },
    Regex {
        level: LevelFilter,
        plan: Plan,
    },
}

enum Plan {
    /// 纯字面量（或字面量交替）。大小写敏感，不含锚点。
    Exact(Vec<Vec<u8>>),
    /// 必现字面量先筛，再 `regex::bytes` 确认。
    Pre {
        needles: Vec<Vec<u8>>,
        fold: bool,
        re: Regex,
    },
    Scan(Regex),
}

struct Indexed {
    starts: Vec<u64>,
    terms: Vec<u8>,
    levels: Vec<u8>,
}

impl FusedStore for Shards {
    fn open(path: &Path, budget: Budget) -> Result<Self, FuseError> {
        let file = File::open(path).map_err(|e| FuseError::Io(e.to_string()))?;
        let len = file_len(&file)?;
        let mut store = Self {
            file,
            len: 0,
            budget: budget.payload_limit.max(1),
            starts: Vec::new(),
            terms: Vec::new(),
            levels: Vec::new(),
            kept: Vec::new(),
            cond: Cond::None,
            threads: 1,
        };
        store.ingest(0, len)?;
        store.len = len;
        Ok(store)
    }

    fn poll(&mut self) -> Result<u64, FuseError> {
        let now = file_len(&self.file)?;
        if now < self.len {
            return Err(FuseError::Shrunk {
                previous: self.len,
                now,
            });
        }
        if now == self.len {
            log_poll(0, 0, 0);
            return Ok(self.raw_lines());
        }
        let mut partial = 0u64;
        let mut from = self.len;
        if self.terms.last().copied() == Some(0) {
            partial = 1;
            let idx = self.starts.len() as u64 - 1;
            if self.kept.last().copied() == Some(idx) {
                self.kept.pop();
            }
            from = self.starts.pop().expect("term without start");
            self.terms.pop();
            self.levels.pop();
        }
        let before = self.starts.len();
        self.ingest(from, now)?;
        self.len = now;
        let new_lines = (self.starts.len() - before) as u64;
        if self.cond_active() {
            let extra = self.filter_lines(before as u64, self.starts.len() as u64)?;
            self.kept.extend(extra);
        }
        log_poll(new_lines, now - from, partial);
        Ok(self.raw_lines())
    }

    fn raw_lines(&self) -> u64 {
        self.starts.len() as u64
    }

    fn resident_payload(&self) -> u64 {
        // 窗口在调用返回前释放，不把正文留在结构里。
        0
    }

    fn index_bytes(&self) -> u64 {
        (self.starts.len() * std::mem::size_of::<u64>()
            + self.terms.len()
            + self.levels.len()
            + self.kept.len() * std::mem::size_of::<u64>()) as u64
    }

    fn threads(&self) -> u32 {
        self.threads
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FuseError> {
        if spec
            .include
            .iter()
            .chain(spec.exclude.iter())
            .any(|n| n.is_empty())
        {
            return Err(FuseError::Log(Error::EmptyNeedle));
        }
        self.cond = Cond::Literal {
            level: spec.level,
            include: spec.include.iter().map(|n| n.to_vec()).collect(),
            exclude: spec.exclude.iter().map(|n| n.to_vec()).collect(),
            fold: spec.ascii_case_fold,
        };
        self.refilter()
    }

    fn set_regex(
        &mut self,
        pattern: &str,
        case_insensitive: bool,
        level: LevelFilter,
    ) -> Result<u64, FuseError> {
        let plan = compile_plan(pattern, case_insensitive)?;
        self.cond = Cond::Regex { level, plan };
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
        if count == 0 || kept_start >= self.kept.len() as u64 {
            return Ok(());
        }
        let end = (kept_start + u64::from(count)).min(self.kept.len() as u64);
        out.reserve((end - kept_start) as usize);
        for kept_index in kept_start..end {
            let raw_line = self.kept[kept_index as usize];
            let mut content = Vec::new();
            self.read_content(raw_line, &mut content)?;
            out.push(FuseLine {
                raw_line,
                kept_index,
                content,
                level: decode(self.levels[raw_line as usize]),
            });
        }
        Ok(())
    }

    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FuseError> {
        if raw_line >= self.raw_lines() {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: raw_line,
                len: self.raw_lines(),
            }));
        }
        self.read_content(raw_line, out)
    }

    fn line_at_offset(&mut self, offset: u64) -> Result<u64, FuseError> {
        if self.starts.is_empty() || offset >= self.len {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len: self.len,
            }));
        }
        let idx = self.starts.partition_point(|&s| s <= offset);
        if idx == 0 {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len: self.raw_lines(),
            }));
        }
        let i = idx - 1;
        let next = self.next_start(i as u64);
        if offset >= next {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len: self.len,
            }));
        }
        Ok(i as u64)
    }
}

impl Shards {
    fn cond_active(&self) -> bool {
        !matches!(self.cond, Cond::None)
    }

    fn refilter(&mut self) -> Result<u64, FuseError> {
        self.kept = self.filter_lines(0, self.starts.len() as u64)?;
        Ok(self.kept.len() as u64)
    }

    fn next_start(&self, line: u64) -> u64 {
        let next = line as usize + 1;
        if next >= self.starts.len() {
            self.len
        } else {
            self.starts[next]
        }
    }

    fn content_end(&self, line: u64) -> u64 {
        self.next_start(line) - u64::from(self.terms[line as usize])
    }

    fn read_content(&self, line: u64, out: &mut Vec<u8>) -> Result<(), FuseError> {
        let start = self.starts[line as usize];
        let end = self.content_end(line);
        let n = (end - start) as usize;
        out.clear();
        if n == 0 {
            return Ok(());
        }
        out.resize(n, 0);
        pread(&self.file, out, start)
    }

    /// 把 `[from, to)` 扫进行索引。`from` 必须是行界。
    fn ingest(&mut self, from: u64, to: u64) -> Result<(), FuseError> {
        if from >= to {
            return Ok(());
        }
        let (threads, window) = plan(to - from, self.budget);
        let bounds = align_bounds(&self.file, from, to, threads, window)?;
        let ranges: Vec<(u64, u64)> = bounds
            .windows(2)
            .filter(|w| w[0] < w[1])
            .map(|w| (w[0], w[1]))
            .collect();
        if ranges.is_empty() {
            return Ok(());
        }
        self.threads = self.threads.max(ranges.len() as u32);
        let file = &self.file;
        let parts: Vec<Result<Indexed, FuseError>> = spawn_map(ranges.len(), |i| {
            let (start, end) = ranges[i];
            index_range(file, start, end, end == to, window)
        });
        for part in parts {
            let part = part?;
            self.starts.extend(part.starts);
            self.terms.extend(part.terms);
            self.levels.extend(part.levels);
        }
        Ok(())
    }

    fn filter_lines(&mut self, lo: u64, hi: u64) -> Result<Vec<u64>, FuseError> {
        if lo >= hi || !self.cond_active() {
            return Ok(Vec::new());
        }
        if self.level_only() {
            return Ok(self.filter_levels(lo, hi));
        }
        let origin = self.starts[lo as usize];
        let end = byte_end(&self.starts, self.len, hi - 1);
        let (threads, window) = plan(end.saturating_sub(origin).max(1), self.budget);
        let ranges = split_lines(&self.starts, self.len, lo, hi, threads);
        self.threads = self.threads.max(ranges.len() as u32);
        let file = &self.file;
        let starts = &self.starts;
        let terms = &self.terms;
        let levels = &self.levels;
        let cond = &self.cond;
        let file_len = self.len;
        let parts: Vec<Result<Vec<u64>, FuseError>> = spawn_map(ranges.len(), |i| {
            let (a, b) = ranges[i];
            filter_range(file, starts, terms, levels, file_len, cond, a, b, window)
        });
        let mut kept = Vec::new();
        for part in parts {
            kept.extend(part?);
        }
        Ok(kept)
    }

    fn level_only(&self) -> bool {
        match &self.cond {
            Cond::Literal {
                include, exclude, ..
            } => include.is_empty() && exclude.is_empty(),
            _ => false,
        }
    }

    fn filter_levels(&self, lo: u64, hi: u64) -> Vec<u64> {
        let Cond::Literal { level, .. } = &self.cond else {
            return Vec::new();
        };
        let mut kept = Vec::new();
        for i in lo..hi {
            if line_kept(decode(self.levels[i as usize]), true, false, false, *level) {
                kept.push(i);
            }
        }
        kept
    }
}

/// 文件不超过预算：一片，1 个线程，窗口可以用满预算。
/// 否则片窗口随预算缩小（8 线程同时读时每片 `budget/8`），线程数不超过 8。
fn plan(len: u64, budget: u64) -> (u32, u64) {
    let budget = budget.max(1);
    if len <= budget {
        return (1, budget);
    }
    let base = (budget / u64::from(MAX_THREADS)).max(1);
    let pieces = (len + base - 1) / base;
    let threads = (pieces as u32).clamp(2, MAX_THREADS);
    let window = (budget / u64::from(threads)).max(1);
    (threads, window)
}

fn align_bounds(
    file: &File,
    from: u64,
    to: u64,
    threads: u32,
    window: u64,
) -> Result<Vec<u64>, FuseError> {
    let mut cuts = Vec::with_capacity(threads as usize + 1);
    cuts.push(from);
    if threads > 1 {
        let span = to - from;
        for i in 1..threads {
            cuts.push(from + span * u64::from(i) / u64::from(threads));
        }
    }
    cuts.push(to);
    let mut bounds = Vec::with_capacity(cuts.len());
    bounds.push(from);
    for &cut in &cuts[1..cuts.len() - 1] {
        let b = align_forward(file, cut, to, window)?;
        let prev = *bounds.last().unwrap();
        if b > prev && b < to {
            bounds.push(b);
        }
    }
    bounds.push(to);
    Ok(bounds)
}

fn align_forward(file: &File, cut: u64, end: u64, window: u64) -> Result<u64, FuseError> {
    if cut <= 0 || cut >= end {
        return Ok(cut.min(end));
    }
    let mut prev = [0u8; 1];
    pread(file, &mut prev, cut - 1)?;
    if prev[0] == b'\n' {
        return Ok(cut);
    }
    let mut pos = cut;
    let buf_len = window.min(end - pos).max(1) as usize;
    let mut buf = vec![0u8; buf_len];
    while pos < end {
        let n = ((end - pos) as usize).min(buf.len());
        pread(file, &mut buf[..n], pos)?;
        if let Some(i) = memchr::memchr(b'\n', &buf[..n]) {
            return Ok(pos + i as u64 + 1);
        }
        pos += n as u64;
    }
    Ok(end)
}

fn index_range(
    file: &File,
    start: u64,
    end: u64,
    eof_range: bool,
    window: u64,
) -> Result<Indexed, FuseError> {
    let guess = ((end - start) / 48) as usize + 8;
    let mut indexed = Indexed {
        starts: Vec::with_capacity(guess),
        terms: Vec::with_capacity(guess),
        levels: Vec::with_capacity(guess),
    };
    let buf_len = window.min(end - start).max(1) as usize;
    let mut chunk = vec![0u8; buf_len];
    let mut state = ScanState::default();
    let mut pos = start;
    while pos < end {
        let n = ((end - pos) as usize).min(chunk.len());
        pread(file, &mut chunk[..n], pos)?;
        let is_last = pos + n as u64 == end;
        let mut spans = Vec::new();
        state = scan_memchr(pos, &chunk[..n], state, eof_range && is_last, &mut spans);
        // 跨块的那一行更早，必须先记。先把块内行的级别算完，再覆盖 chunk。
        let mut contained: Vec<(u64, u8, u8)> = Vec::new();
        let mut cross = None;
        for span in spans {
            let inside = span.content.start >= pos && span.content.end <= pos + n as u64;
            if inside {
                let a = (span.content.start - pos) as usize;
                let b = (span.content.end - pos) as usize;
                let level = encode(parse_baseline(span.content.start, &chunk[a..b]).level);
                contained.push((span.content.start, span.terminator_len, level));
            } else {
                cross = Some(span);
            }
        }
        if let Some(span) = cross {
            let len = (span.content.end - span.content.start) as usize;
            if len <= chunk.len() {
                if len > 0 {
                    pread(file, &mut chunk[..len], span.content.start)?;
                }
                push_line(
                    &mut indexed,
                    span.content.start,
                    span.terminator_len,
                    &chunk[..len],
                );
            } else {
                let mut big = vec![0u8; len];
                pread(file, &mut big, span.content.start)?;
                push_line(&mut indexed, span.content.start, span.terminator_len, &big);
            }
        }
        for (start, term, level) in contained {
            indexed.starts.push(start);
            indexed.terms.push(term);
            indexed.levels.push(level);
        }
        pos += n as u64;
    }
    if !eof_range && (state.partial_start.is_some() || state.prev_was_cr) {
        return Err(FuseError::Io(
            "shard boundary split a line; alignment failed".into(),
        ));
    }
    Ok(indexed)
}

fn push_line(indexed: &mut Indexed, start: u64, term: u8, text: &[u8]) {
    let level = encode(parse_baseline(start, text).level);
    indexed.starts.push(start);
    indexed.terms.push(term);
    indexed.levels.push(level);
}

fn filter_range(
    file: &File,
    starts: &[u64],
    terms: &[u8],
    levels: &[u8],
    file_len: u64,
    cond: &Cond,
    lo: u64,
    hi: u64,
    window: u64,
) -> Result<Vec<u64>, FuseError> {
    let mut kept = Vec::new();
    let mut hits = Vec::new();
    let (include_finders, exclude_finders, pre_finders, exact_finders) =
        build_finders(cond);
    let mut i = lo;
    while i < hi {
        let origin = starts[i as usize];
        let mut j = i + 1;
        while j < hi {
            let end = byte_end(starts, file_len, j);
            if end - origin > window {
                break;
            }
            j += 1;
        }
        let end = byte_end(starts, file_len, j - 1);
        let n = (end - origin) as usize;
        let mut buf = vec![0u8; n];
        if n > 0 {
            pread(file, &mut buf, origin)?;
        }
        for line in i..j {
            let level_b = levels[line as usize];
            if !level_passes(cond, level_b) {
                continue;
            }
            let cs = starts[line as usize];
            let ce = byte_end(starts, file_len, line) - u64::from(terms[line as usize]);
            let a = (cs - origin) as usize;
            let b = (ce - origin) as usize;
            let text = &buf[a..b];
            if keep_text(
                cond,
                level_b,
                text,
                &include_finders,
                &exclude_finders,
                &pre_finders,
                &exact_finders,
                &mut hits,
            ) {
                kept.push(line);
            }
        }
        i = j;
    }
    Ok(kept)
}

fn level_passes(cond: &Cond, level_b: u8) -> bool {
    let level = decode(level_b);
    match cond {
        Cond::Literal { level: filt, .. } | Cond::Regex { level: filt, .. } => {
            filt.allows(level)
        }
        Cond::None => false,
    }
}

fn keep_text(
    cond: &Cond,
    level_b: u8,
    text: &[u8],
    include_finders: &[Finder<'_>],
    exclude_finders: &[Finder<'_>],
    pre_finders: &[Finder<'_>],
    exact_finders: &[Finder<'_>],
    hits: &mut Vec<ByteSpan>,
) -> bool {
    let level = decode(level_b);
    match cond {
        Cond::None => false,
        Cond::Literal {
            level: filt,
            include,
            exclude,
            fold,
        } => {
            // 不折叠时 memmem 的「是否出现」与 find_baseline 相同；折叠只能走 find_baseline。
            let include_hit = if include.is_empty() {
                false
            } else if *fold {
                include.iter().any(|n| folded_hit(text, n, hits))
            } else {
                include_finders.iter().any(|f| f.find(text).is_some())
            };
            let exclude_hit = if *fold {
                exclude.iter().any(|n| folded_hit(text, n, hits))
            } else {
                exclude_finders.iter().any(|f| f.find(text).is_some())
            };
            line_kept(
                level,
                include.is_empty(),
                include_hit,
                exclude_hit,
                *filt,
            )
        }
        Cond::Regex { level: filt, plan } => {
            if !line_kept(level, true, false, false, *filt) {
                return false;
            }
            match plan {
                Plan::Exact(_) => exact_finders.iter().any(|f| f.find(text).is_some()),
                Plan::Pre { needles, fold, re } => {
                    let ok = if *fold {
                        needles.iter().all(|n| folded_hit(text, n, hits))
                    } else {
                        pre_finders.iter().all(|f| f.find(text).is_some())
                    };
                    ok && re.is_match(text)
                }
                Plan::Scan(re) => re.is_match(text),
            }
        }
    }
}

fn folded_hit(hay: &[u8], needle: &[u8], hits: &mut Vec<ByteSpan>) -> bool {
    if needle.is_empty() || hay.len() < needle.len() {
        return false;
    }
    let b0 = needle[0];
    let maybe = if b0.is_ascii_alphabetic() {
        memchr::memchr2(b0, b0 ^ 0x20, hay).is_some()
    } else {
        memchr::memchr(b0, hay).is_some()
    };
    if !maybe {
        return false;
    }
    hits.clear();
    find_baseline(0, hay, needle, true, hits).is_ok() && !hits.is_empty()
}

fn build_finders(
    cond: &Cond,
) -> (
    Vec<Finder<'_>>,
    Vec<Finder<'_>>,
    Vec<Finder<'_>>,
    Vec<Finder<'_>>,
) {
    match cond {
        Cond::Literal {
            include,
            exclude,
            fold: false,
            ..
        } => (
            include.iter().map(|n| Finder::new(n)).collect(),
            exclude.iter().map(|n| Finder::new(n)).collect(),
            Vec::new(),
            Vec::new(),
        ),
        Cond::Regex {
            plan: Plan::Pre {
                needles,
                fold: false,
                ..
            },
            ..
        } => (
            Vec::new(),
            Vec::new(),
            needles.iter().map(|n| Finder::new(n)).collect(),
            Vec::new(),
        ),
        Cond::Regex {
            plan: Plan::Exact(needles),
            ..
        } => (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            needles.iter().map(|n| Finder::new(n)).collect(),
        ),
        _ => (Vec::new(), Vec::new(), Vec::new(), Vec::new()),
    }
}

fn split_lines(starts: &[u64], file_len: u64, lo: u64, hi: u64, threads: u32) -> Vec<(u64, u64)> {
    if threads <= 1 || hi <= lo.saturating_add(1) {
        return vec![(lo, hi)];
    }
    let origin = starts[lo as usize];
    let end = if hi as usize >= starts.len() {
        file_len
    } else {
        starts[hi as usize]
    };
    let total = end.saturating_sub(origin).max(1);
    let mut out = Vec::new();
    let mut cur = lo;
    for t in 1..threads {
        if cur >= hi {
            break;
        }
        let target = origin + total * u64::from(t) / u64::from(threads);
        let rel = starts[cur as usize..hi as usize].partition_point(|&s| s < target);
        let mut nxt = cur + rel as u64;
        if nxt <= cur {
            nxt = cur + 1;
        }
        if nxt > hi {
            nxt = hi;
        }
        out.push((cur, nxt));
        cur = nxt;
    }
    if cur < hi {
        out.push((cur, hi));
    }
    out
}

fn byte_end(starts: &[u64], file_len: u64, line: u64) -> u64 {
    let next = line as usize + 1;
    if next >= starts.len() {
        file_len
    } else {
        starts[next]
    }
}

fn compile_plan(pattern: &str, case_insensitive: bool) -> Result<Plan, FuseError> {
    let re = RegexBuilder::new(pattern)
        .unicode(false)
        .case_insensitive(case_insensitive)
        .dot_matches_new_line(false)
        .build()
        .map_err(|err| {
            let text = err.to_string();
            FuseError::Regex(if text.is_empty() {
                "invalid pattern".to_string()
            } else {
                text
            })
        })?;
    let inline = pattern.contains("(?");
    let hir = ParserBuilder::new()
        .utf8(false)
        .unicode(false)
        .case_insensitive(false)
        .dot_matches_new_line(false)
        .build()
        .parse(pattern);
    let Ok(hir) = hir else {
        return Ok(Plan::Scan(re));
    };
    if !case_insensitive && !inline {
        if let Some(lits) = pure_literals(&hir) {
            if !lits.is_empty() && lits.iter().all(|n| !n.is_empty()) {
                return Ok(Plan::Exact(lits));
            }
        }
    }
    if !inline {
        let mut needles = required_literals(&hir);
        needles.retain(|n| n.len() >= 2);
        if !needles.is_empty() {
            needles.sort_by_key(|n| std::cmp::Reverse(n.len()));
            needles.truncate(4);
            return Ok(Plan::Pre {
                needles,
                fold: case_insensitive,
                re,
            });
        }
    }
    Ok(Plan::Scan(re))
}

fn pure_literals(hir: &Hir) -> Option<Vec<Vec<u8>>> {
    match hir.kind() {
        HirKind::Literal(lit) => Some(vec![lit.0.to_vec()]),
        HirKind::Concat(xs) => {
            let mut acc: Vec<Vec<u8>> = vec![Vec::new()];
            for part in xs {
                let alts = pure_literals(part)?;
                let mut next = Vec::new();
                for prefix in &acc {
                    for alt in &alts {
                        if next.len() >= 32 {
                            return None;
                        }
                        let mut joined = Vec::with_capacity(prefix.len() + alt.len());
                        joined.extend_from_slice(prefix);
                        joined.extend_from_slice(alt);
                        next.push(joined);
                    }
                }
                acc = next;
            }
            Some(acc)
        }
        HirKind::Alternation(xs) => {
            let mut all = Vec::new();
            for part in xs {
                let alts = pure_literals(part)?;
                if alts.iter().any(|n| n.is_empty()) {
                    return None;
                }
                all.extend(alts);
                if all.len() > 32 {
                    return None;
                }
            }
            Some(all)
        }
        HirKind::Capture(cap) => pure_literals(&cap.sub),
        _ => None,
    }
}

fn required_literals(hir: &Hir) -> Vec<Vec<u8>> {
    match hir.kind() {
        HirKind::Literal(lit) => {
            if lit.0.is_empty() {
                Vec::new()
            } else {
                vec![lit.0.to_vec()]
            }
        }
        HirKind::Concat(xs) => xs.iter().flat_map(required_literals).collect(),
        HirKind::Alternation(xs) => {
            let sets: Vec<Vec<Vec<u8>>> = xs.iter().map(required_literals).collect();
            if sets.is_empty() {
                return Vec::new();
            }
            sets[0]
                .iter()
                .filter(|lit| sets[1..].iter().all(|set| set.iter().any(|o| o == *lit)))
                .cloned()
                .collect()
        }
        HirKind::Repetition(rep) => {
            if rep.min == 0 {
                Vec::new()
            } else {
                required_literals(&rep.sub)
            }
        }
        HirKind::Capture(cap) => required_literals(&cap.sub),
        _ => Vec::new(),
    }
}

fn encode(level: Option<Level>) -> u8 {
    match level {
        None => 0,
        Some(level) => level.severity() as u8,
    }
}

fn decode(v: u8) -> Option<Level> {
    Some(match v {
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

fn file_len(file: &File) -> Result<u64, FuseError> {
    file.metadata()
        .map(|m| m.len())
        .map_err(|e| FuseError::Io(e.to_string()))
}

fn pread(file: &File, buf: &mut [u8], off: u64) -> Result<(), FuseError> {
    file.read_exact_at(buf, off)
        .map_err(|e| FuseError::Io(e.to_string()))
}

fn spawn_map<T, F>(n: usize, f: F) -> Vec<T>
where
    T: Send,
    F: Sync + Fn(usize) -> T,
{
    if n <= 1 {
        return vec![f(0)];
    }
    thread::scope(|scope| {
        let f = &f;
        let mut handles = Vec::with_capacity(n);
        for i in 0..n {
            handles.push(scope.spawn(move || f(i)));
        }
        handles
            .into_iter()
            .map(|h| h.join().expect("shard worker panicked"))
            .collect()
    })
}

fn log_poll(lines: u64, bytes: u64, partial: u64) {
    if std::env::var_os("FUSE_POLL_LOG").is_some() {
        eprintln!("poll_refilter lines={lines} bytes={bytes} partial={partial}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_memmem_matches_find_baseline() {
        let samples: [&[u8]; 4] = [b"Caught alpha", b"nope", b"aaa", b"startxstart"];
        let needles: [&[u8]; 3] = [b"Caught", b"a", b"start"];
        let mut hits = Vec::new();
        for hay in samples {
            for needle in needles {
                hits.clear();
                find_baseline(0, hay, needle, false, &mut hits).unwrap();
                assert_eq!(
                    Finder::new(needle).find(hay).is_some(),
                    !hits.is_empty(),
                    "memmem diverged"
                );
            }
        }
    }
}
