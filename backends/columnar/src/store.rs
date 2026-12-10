use logbat_backend::{FilterSpec, LogStore, WindowLine};
use logbat_parse::parse_chosen;
use logbat_scan::scan_dispatch;
use logbat_types::{ByteOffset, ByteSpan, Error, Level, LineSpan, ScanState};

/// 起点 `u64`（多一个流末尾哨兵）+ 终结符长度 + 每行一个级别字节。
///
/// `levels[i] == 0` 是未解析行。1..=7 是 V..=S 的严重度，和 [`Level::severity`] 一致。
pub struct ColumnarStore {
    bytes: Vec<u8>,
    starts: Vec<u64>,
    terms: Vec<u8>,
    levels: Vec<u8>,
    kept: Vec<u32>,
}

impl ColumnarStore {
    fn push_parsed(&mut self, span: LineSpan) {
        let start = span.content.start as usize;
        let end = span.content.end as usize;
        debug_assert!(start <= end && end <= self.bytes.len());
        let sev = severity_byte(parse_chosen(span.content.start, &self.bytes[start..end]).level);
        self.starts.push(span.content.start);
        self.terms.push(span.terminator_len);
        self.levels.push(sev);
    }

    /// 去掉流末尾哨兵，扫入新行，再把哨兵放到当前缓冲末尾。
    fn integrate(&mut self, spans: Vec<LineSpan>) {
        self.starts.pop();
        for span in spans {
            self.push_parsed(span);
        }
        self.starts.push(self.bytes.len() as u64);
    }

    #[inline(always)]
    fn content_at(&self, i: usize) -> &[u8] {
        let start = self.starts[i];
        let end = self.starts[i + 1] - u64::from(self.terms[i]);
        &self.bytes[start as usize..end as usize]
    }

    fn keep_by_level(&mut self, mask: u16) {
        for (i, &sev) in self.levels.iter().enumerate() {
            if level_allows(mask, sev) {
                self.kept.push(i as u32);
            }
        }
    }

    fn keep_with_literals(&mut self, spec: &FilterSpec<'_>) {
        let mask = spec.level.mask;
        if spec.ascii_case_fold && any_ascii_letter(spec) {
            self.keep_folded(mask, spec);
        } else {
            self.keep_exact(mask, spec);
        }
    }

    fn keep_exact(&mut self, mask: u16, spec: &FilterSpec<'_>) {
        let n = self.levels.len();
        if let [needle] = spec.include {
            let excl = match spec.exclude {
                [] => None,
                [ex] => Some(*ex),
                _ => {
                    self.keep_exact_general(mask, spec);
                    return;
                }
            };
            for i in 0..n {
                if !level_allows(mask, self.levels[i]) {
                    continue;
                }
                let hay = self.content_at(i);
                if !contains_anchored::<false>(hay, needle) {
                    continue;
                }
                if let Some(ex) = excl {
                    if contains_anchored::<false>(hay, ex) {
                        continue;
                    }
                }
                self.kept.push(i as u32);
            }
            return;
        }
        self.keep_exact_general(mask, spec);
    }

    fn keep_exact_general(&mut self, mask: u16, spec: &FilterSpec<'_>) {
        let inc = spec.include;
        let exc = spec.exclude;
        for i in 0..self.levels.len() {
            if !level_allows(mask, self.levels[i]) {
                continue;
            }
            let hay = self.content_at(i);
            if !inc.is_empty() && !inc.iter().any(|needle| contains_anchored::<false>(hay, needle)) {
                continue;
            }
            if exc.iter().any(|needle| contains_anchored::<false>(hay, needle)) {
                continue;
            }
            self.kept.push(i as u32);
        }
    }

    fn keep_folded(&mut self, mask: u16, spec: &FilterSpec<'_>) {
        let inc: Vec<Vec<u8>> = spec.include.iter().copied().map(fold_bytes).collect();
        let exc: Vec<Vec<u8>> = spec.exclude.iter().copied().map(fold_bytes).collect();
        let n = self.levels.len();
        if inc.len() == 1 && exc.len() <= 1 {
            let needle = inc[0].as_slice();
            for i in 0..n {
                if !level_allows(mask, self.levels[i]) {
                    continue;
                }
                let hay = self.content_at(i);
                if !contains_anchored::<true>(hay, needle) {
                    continue;
                }
                if exc.len() == 1 && contains_anchored::<true>(hay, &exc[0]) {
                    continue;
                }
                self.kept.push(i as u32);
            }
            return;
        }
        for i in 0..n {
            if !level_allows(mask, self.levels[i]) {
                continue;
            }
            let hay = self.content_at(i);
            if !inc.is_empty() && !inc.iter().any(|needle| contains_anchored::<true>(hay, needle)) {
                continue;
            }
            if exc.iter().any(|needle| contains_anchored::<true>(hay, needle)) {
                continue;
            }
            self.kept.push(i as u32);
        }
    }
}

impl LogStore for ColumnarStore {
    fn open(bytes: Vec<u8>) -> Result<Self, Error> {
        let mut spans = Vec::with_capacity(bytes.len() / 48);
        scan_dispatch(0, &bytes, ScanState::default(), true, &mut spans);
        if spans.len() > u32::MAX as usize {
            return Err(Error::OutOfRange {
                requested: spans.len() as u64,
                len: u32::MAX as u64,
            });
        }
        let n = spans.len();
        let mut store = Self {
            bytes,
            starts: Vec::with_capacity(n + 1),
            terms: Vec::with_capacity(n),
            levels: Vec::with_capacity(n),
            kept: Vec::new(),
        };
        for span in spans {
            store.push_parsed(span);
        }
        store.starts.push(store.bytes.len() as u64);
        store.kept.reserve(n);
        Ok(store)
    }

    fn append(&mut self, extra: &[u8]) -> Result<(), Error> {
        if extra.is_empty() {
            return Ok(());
        }
        let old_len = self.bytes.len();
        let mut base = old_len as u64;
        let mut state = ScanState::default();
        // 最后一行没有换行时，新字节要拼上去。只有这一行的级别作废。
        // 缓冲以 CR 结尾、追加以 LF 开头时，跨边界的 CR+LF 是一行。
        if self.terms.last() == Some(&0) {
            let start = self.starts[self.terms.len() - 1];
            let prev_cr = old_len > 0 && self.bytes[old_len - 1] == b'\r';
            self.starts.pop();
            self.starts.pop();
            self.terms.pop();
            self.levels.pop();
            self.starts.push(start);
            state = ScanState::new(Some(start), prev_cr);
            base = old_len as u64;
        }
        self.bytes.extend_from_slice(extra);
        let mut spans = Vec::new();
        scan_dispatch(base, &self.bytes[base as usize..], state, true, &mut spans);
        self.integrate(spans);
        self.kept.clear();
        Ok(())
    }

    fn raw_lines(&self) -> u64 {
        self.terms.len() as u64
    }

    fn index_bytes(&self) -> u64 {
        (self.starts.len() * std::mem::size_of::<u64>() + self.terms.len() + self.levels.len()) as u64
    }

    fn threads(&self) -> u32 {
        1
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, Error> {
        if spec
            .include
            .iter()
            .chain(spec.exclude.iter())
            .any(|needle| needle.is_empty())
        {
            return Err(Error::EmptyNeedle);
        }
        self.kept.clear();
        if spec.include.is_empty() && spec.exclude.is_empty() {
            // 竞速第二次过滤只有级别。这里不读 bytes。
            self.keep_by_level(spec.level.mask);
        } else {
            self.keep_with_literals(spec);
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
        let start = kept_start as usize;
        let end = (start + count as usize).min(self.kept.len());
        for (k, &raw) in self.kept[start..end].iter().enumerate() {
            let i = raw as usize;
            let line_start = self.starts[i];
            let next = self.starts[i + 1];
            let term = self.terms[i];
            out.push(WindowLine {
                raw_line: u64::from(raw),
                kept_index: kept_start + k as u64,
                content: ByteSpan::new(line_start, next - u64::from(term)),
                level: level_from_byte(self.levels[i]),
            });
        }
        Ok(())
    }

    fn line_at_offset(&self, offset: ByteOffset) -> Result<u64, Error> {
        let end = self.bytes.len() as u64;
        if self.terms.is_empty() || offset >= end {
            return Err(Error::OutOfRange {
                requested: offset,
                len: end,
            });
        }
        let idx = self.starts.partition_point(|&start| start <= offset);
        if idx == 0 {
            return Err(Error::OutOfRange {
                requested: offset,
                len: end,
            });
        }
        Ok((idx - 1) as u64)
    }
}

#[inline(always)]
fn level_allows(mask: u16, sev: u8) -> bool {
    sev < 16 && mask & (1u16 << sev) != 0
}

fn severity_byte(level: Option<Level>) -> u8 {
    match level {
        None => 0,
        Some(level) => level.severity() as u8,
    }
}

fn level_from_byte(sev: u8) -> Option<Level> {
    Some(match sev {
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

fn any_ascii_letter(spec: &FilterSpec<'_>) -> bool {
    spec.include
        .iter()
        .chain(spec.exclude.iter())
        .any(|needle| needle.iter().any(u8::is_ascii_alphabetic))
}

#[inline(always)]
fn fold_byte(b: u8) -> u8 {
    if b.is_ascii_uppercase() {
        b | 0x20
    } else {
        b
    }
}

fn fold_bytes(needle: &[u8]) -> Vec<u8> {
    needle.iter().copied().map(fold_byte).collect()
}

#[inline(always)]
fn contains_anchored<const FOLD: bool>(hay: &[u8], needle: &[u8]) -> bool {
    let n = needle.len();
    if n == 0 || hay.len() < n {
        return false;
    }
    let last = hay.len() - n;
    let mut i = 0usize;
    if FOLD {
        let first = needle[0];
        let alt = if first.is_ascii_lowercase() {
            first ^ 0x20
        } else {
            first
        };
        while i <= last {
            let rel = if alt == first {
                memchr::memchr(first, &hay[i..=last])
            } else {
                memchr::memchr2(first, alt, &hay[i..=last])
            };
            let Some(rel) = rel else {
                return false;
            };
            let pos = i + rel;
            if hay[pos..pos + n]
                .iter()
                .zip(needle.iter())
                .all(|(&h, &b)| fold_byte(h) == b)
            {
                return true;
            }
            i = pos + 1;
        }
        false
    } else {
        let first = needle[0];
        while i <= last {
            let Some(rel) = memchr::memchr(first, &hay[i..=last]) else {
                return false;
            };
            let pos = i + rel;
            if &hay[pos..pos + n] == needle {
                return true;
            }
            i = pos + 1;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_types::{
        append_threadtime, Level, LevelFilter, Newline, XorShift64, SEED_BENCH, SEED_DIFF,
    };

    fn all_levels() -> FilterSpec<'static> {
        FilterSpec {
            level: LevelFilter::all(),
            include: &[],
            exclude: &[],
            ascii_case_fold: false,
        }
    }

    #[test]
    fn append_keeps_finished_line_levels() {
        let mut bytes = Vec::new();
        append_threadtime(&mut bytes, 20, SEED_BENCH, 0, Newline::Lf);
        let mut store = ColumnarStore::open(bytes).unwrap();
        let before = store.levels.clone();
        store.append(b"not-threadtime tail").unwrap();
        assert_eq!(&store.levels[..before.len()], &before[..]);
        assert_eq!(store.levels.len(), before.len() + 1);
        assert_eq!(*store.levels.last().unwrap(), 0);
    }

    #[test]
    fn extending_last_line_reparses_only_that_line() {
        let mut bytes = Vec::new();
        append_threadtime(&mut bytes, 8, SEED_BENCH, 0, Newline::Lf);
        assert_eq!(bytes.pop(), Some(b'\n'));
        let mut store = ColumnarStore::open(bytes).unwrap();
        let before = store.levels.clone();
        store.append(b" extra\n").unwrap();
        assert_eq!(&store.levels[..before.len() - 1], &before[..before.len() - 1]);
        assert_eq!(store.levels.len(), before.len());
        assert_ne!(store.levels[before.len() - 1], 0);
    }

    #[test]
    fn empty_store_and_empty_needle() {
        let mut store = ColumnarStore::open(Vec::new()).unwrap();
        assert_eq!(store.raw_lines(), 0);
        assert_eq!(store.set_filter(&all_levels()).unwrap(), 0);
        let mut out = Vec::new();
        store.window(0, 10, &mut out).unwrap();
        assert!(out.is_empty());
        assert!(store.line_at_offset(0).is_err());
        let spec = FilterSpec {
            level: LevelFilter::all(),
            include: &[b""],
            exclude: &[],
            ascii_case_fold: false,
        };
        assert_eq!(store.set_filter(&spec).unwrap_err(), Error::EmptyNeedle);
    }

    #[test]
    fn anchored_contains_matches_naive() {
        let mut rng = XorShift64::new(SEED_DIFF);
        let alphabet = b"abcABC \n\rxyz012Binder:-";
        for nlen in 1..10 {
            for hlen in [0usize, 1, 2, 7, 8, 9, 15, 24, 40] {
                let mut needle = vec![0u8; nlen];
                let mut hay = vec![0u8; hlen];
                for _ in 0..30 {
                    for b in &mut needle {
                        *b = alphabet[rng.gen(alphabet.len() as u32) as usize];
                    }
                    for b in &mut hay {
                        *b = alphabet[rng.gen(alphabet.len() as u32) as usize];
                    }
                    let naive = hay.windows(nlen).any(|w| w == needle);
                    assert_eq!(contains_anchored::<false>(&hay, &needle), naive);
                    let lower = fold_bytes(&needle);
                    let naive_fold = hay.windows(nlen).any(|w| {
                        w.iter().zip(lower.iter()).all(|(&h, &n)| fold_byte(h) == n)
                    });
                    assert_eq!(contains_anchored::<true>(&hay, &lower), naive_fold);
                }
            }
        }
        assert!(contains_anchored::<false>(b"aaaa", b"aa"));
        assert!(contains_anchored::<true>(b"BindER", b"binder"));
        assert!(!contains_anchored::<true>(b"bind", b"binder"));
    }

    #[test]
    fn literal_does_not_cross_lines_and_level_drops_first() {
        let bytes = b"\
11-20 23:29:26.908  1  2 V tag     : Caught\n\
11-20 23:29:26.909  1  2 I tag     : Cat\n\
11-20 23:29:26.910  1  2 I tag     : ught\n\
11-20 23:29:26.911  1  2 I Binder  : binder\n"
            .to_vec();
        let mut store = ColumnarStore::open(bytes).unwrap();
        let info_caught = FilterSpec {
            level: LevelFilter::at_least(Level::Info),
            include: &[b"Caught"],
            exclude: &[],
            ascii_case_fold: false,
        };
        assert_eq!(store.set_filter(&info_caught).unwrap(), 0);
        let fold = FilterSpec {
            level: LevelFilter::all(),
            include: &[b"binder"],
            exclude: &[b"alpha"],
            ascii_case_fold: true,
        };
        assert_eq!(store.set_filter(&fold).unwrap(), 1);
        assert_eq!(store.kept[0], 3);
    }
}
