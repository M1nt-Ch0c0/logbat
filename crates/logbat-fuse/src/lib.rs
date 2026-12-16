//! 映射窗口上的过滤竞速。接口约定见 `docs/kernel.md` 第 9 节。
//!
//! `poll` 在已经设过条件时必须自己把命中更新到和新文件一致，调用方不会再 `set_filter`。

use std::fs::{self, OpenOptions};
use std::hint::black_box;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use logbat_backend::{bench_filters, hidden_filter, race_buffers, recompute, FilterSpec};
use logbat_filter::regex_line_hits;
use logbat_parse::parse_baseline;
use logbat_scan::scan_scalar;
use logbat_types::{
    line_kept, sample_from_elapsed, write_report, ByteOffset, Error, Level, LevelFilter, Machine,
    ScanState,
};

pub const CHECK_BUDGET: u64 = 64 * 1024;
pub const RACE_BUDGET: u64 = 8 * 1024 * 1024;
pub const RACE_MIN_LEN: usize = 64 * 1024 * 1024;
/// 计入得分的那一次正则。正确性测试还会跑隐藏模式。
pub const RACE_REGEX: &str = "Caught.*window";

#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub payload_limit: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FuseLine {
    pub raw_line: u64,
    pub kept_index: u64,
    pub content: Vec<u8>,
    pub level: Option<Level>,
}

#[derive(Debug)]
pub enum FuseError {
    Log(Error),
    Io(String),
    Shrunk { previous: u64, now: u64 },
    Regex(String),
}

impl std::fmt::Display for FuseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FuseError::Log(err) => write!(f, "{err}"),
            FuseError::Io(err) => write!(f, "{err}"),
            FuseError::Shrunk { previous, now } => {
                write!(f, "file shrunk from {previous} to {now}")
            }
            FuseError::Regex(err) => write!(f, "{err}"),
        }
    }
}

pub trait FusedStore: Sized {
    fn open(path: &Path, budget: Budget) -> Result<Self, FuseError>;
    fn poll(&mut self) -> Result<u64, FuseError>;
    fn raw_lines(&self) -> u64;
    fn resident_payload(&self) -> u64;
    fn index_bytes(&self) -> u64;
    fn threads(&self) -> u32 {
        1
    }
    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FuseError>;
    /// 替换当前的字面量条件。级别仍要过 `level`，正则打在整行内容上。
    fn set_regex(
        &mut self,
        pattern: &str,
        case_insensitive: bool,
        level: LevelFilter,
    ) -> Result<u64, FuseError>;
    fn kept(&self) -> u64;
    fn window(
        &mut self,
        kept_start: u64,
        count: u32,
        out: &mut Vec<FuseLine>,
    ) -> Result<(), FuseError>;
    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FuseError>;
    fn line_at_offset(&mut self, offset: ByteOffset) -> Result<u64, FuseError>;
}

/// 正则命中的原始行号。级别用 `line_kept` 的「无包含、无排除」。
pub fn regex_kept(
    bytes: &[u8],
    pattern: &str,
    case_insensitive: bool,
    level: LevelFilter,
) -> Result<Vec<u64>, String> {
    let mut spans = Vec::new();
    scan_scalar(0, bytes, ScanState::default(), true, &mut spans);
    let slices: Vec<&[u8]> = spans
        .iter()
        .map(|span| &bytes[span.content.start as usize..span.content.end as usize])
        .collect();
    let hits = regex_line_hits(&slices, pattern, case_insensitive)?;
    let mut hit_at = vec![false; spans.len()];
    for line in hits {
        hit_at[line as usize] = true;
    }
    let mut kept = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        let text = &bytes[span.content.start as usize..span.content.end as usize];
        let parsed = parse_baseline(span.content.start, text);
        if hit_at[i] && line_kept(parsed.level, true, false, false, level) {
            kept.push(i as u64);
        }
    }
    Ok(kept)
}

pub fn check_fuse<S: FusedStore>(dir: &Path) -> Result<(), String> {
    check_fuse_with::<S>(
        dir,
        Budget {
            payload_limit: CHECK_BUDGET,
        },
    )
}

pub fn check_fuse_with<S: FusedStore>(dir: &Path, budget: Budget) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let main = dir.join("input.log");
    let mut bytes = Vec::new();
    logbat_types::append_threadtime(
        &mut bytes,
        4_000,
        logbat_types::SEED_DIFF,
        11,
        logbat_types::Newline::Mixed,
    );
    fs::write(&main, &bytes).map_err(|e| e.to_string())?;
    let mut store = S::open(&main, budget).map_err(|e| e.to_string())?;
    budget_ok(&store, budget)?;
    match_lines(&mut store, &bytes)?;
    for spec in [hidden_filter(), bench_filters()[0]] {
        store.set_filter(&spec).map_err(|e| e.to_string())?;
        budget_ok(&store, budget)?;
        match_filter(&mut store, &bytes, &spec)?;
    }
    let previous = bench_filters()[0];
    for invalid in [
        FilterSpec { include: &[b""], ..previous },
        FilterSpec { exclude: &[b""], ..previous },
    ] {
        if !matches!(
            store.set_filter(&invalid),
            Err(FuseError::Log(Error::EmptyNeedle))
        ) {
            return Err("empty filter needle must return EmptyNeedle".into());
        }
        match_filter(&mut store, &bytes, &previous)?;
    }
    let extra = b"11-20 23:29:26.910  1  2 I tag     : Caught\n";
    append_file(&main, extra)?;
    store.poll().map_err(|e| e.to_string())?;
    budget_ok(&store, budget)?;
    bytes.extend_from_slice(extra);
    match_lines(&mut store, &bytes)?;
    match_filter(&mut store, &bytes, &bench_filters()[0])?;
    store
        .set_regex(RACE_REGEX, false, LevelFilter::all())
        .map_err(|e| e.to_string())?;
    budget_ok(&store, budget)?;
    match_regex(&mut store, &bytes, RACE_REGEX, false, LevelFilter::all())?;
    let (hidden, fold) = logbat_regex_hidden();
    store
        .set_regex(hidden, fold, LevelFilter::all())
        .map_err(|e| e.to_string())?;
    match_regex(&mut store, &bytes, hidden, fold, LevelFilter::all())?;
    match store.set_regex("(", false, LevelFilter::all()) {
        Err(FuseError::Regex(text)) if !text.is_empty() => {}
        other => return Err(format!("invalid regex must fail, got {other:?}")),
    }
    drop(store);
    check_cross_line::<S>(dir, budget)?;
    check_crlf::<S>(dir, budget)?;
    check_shrink::<S>(dir, budget)?;
    Ok(())
}

fn logbat_regex_hidden() -> (&'static str, bool) {
    ("alpha.{0,80}Caught", false)
}

fn check_cross_line<S: FusedStore>(dir: &Path, budget: Budget) -> Result<(), String> {
    let path = dir.join("cross.log");
    fs::write(&path, b"foo\nbar\n").map_err(|e| e.to_string())?;
    let mut store = S::open(&path, budget).map_err(|e| e.to_string())?;
    let n = store
        .set_regex("foo\nbar", false, LevelFilter::all())
        .map_err(|e| e.to_string())?;
    if n != 0 {
        return Err(format!("foo\\nbar crossed lines, kept {n}"));
    }
    let n = store
        .set_regex("^bar", false, LevelFilter::all())
        .map_err(|e| e.to_string())?;
    if n != 1 {
        return Err(format!("^bar kept {n}, want 1"));
    }
    Ok(())
}

fn check_crlf<S: FusedStore>(dir: &Path, budget: Budget) -> Result<(), String> {
    let path = dir.join("crlf.log");
    fs::write(&path, b"11-20 23:29:26.908  1  2 I tag     : foo\r").map_err(|e| e.to_string())?;
    let mut store = S::open(&path, budget).map_err(|e| e.to_string())?;
    store
        .set_filter(&FilterSpec {
            level: LevelFilter::all(),
            include: &[b"foo"],
            exclude: &[],
            ascii_case_fold: false,
        })
        .map_err(|e| e.to_string())?;
    append_file(&path, b"\n11-20 23:29:26.909  1  2 I tag     : bar\n")?;
    store.poll().map_err(|e| e.to_string())?;
    budget_ok(&store, budget)?;
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    let mut line = Vec::new();
    store.copy_line(0, &mut line).map_err(|e| e.to_string())?;
    if line.last() == Some(&b'\r') {
        return Err("CRLF split across poll was eaten into the line".into());
    }
    match_filter(
        &mut store,
        &bytes,
        &FilterSpec {
            level: LevelFilter::all(),
            include: &[b"foo"],
            exclude: &[],
            ascii_case_fold: false,
        },
    )?;
    Ok(())
}

fn check_shrink<S: FusedStore>(dir: &Path, budget: Budget) -> Result<(), String> {
    let path = dir.join("shrink.log");
    fs::write(&path, b"abc\ndef\n").map_err(|e| e.to_string())?;
    let mut store = S::open(&path, budget).map_err(|e| e.to_string())?;
    let file = OpenOptions::new()
        .write(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    file.set_len(len - 1).map_err(|e| e.to_string())?;
    match store.poll() {
        Err(FuseError::Shrunk { .. }) => Ok(()),
        Ok(n) => Err(format!("shrink must return Shrunk, got {n} lines")),
        Err(err) => Err(format!("shrink must return Shrunk, got {err}")),
    }
}

pub struct FuseScore {
    pub score_ns: u128,
    pub open_ns: u128,
    pub filter_ns: u128,
    pub regex_ns: u128,
    pub window_ns: u128,
    pub poll_ns: u128,
    pub index_bytes: u64,
    pub resident: u64,
    pub threads: u32,
    pub raw_lines: u64,
}

pub fn run_fuse_race<S: FusedStore>(name: &str, dir: &Path) -> Result<FuseScore, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join("input.log");
    let (initial, extra) = race_buffers(RACE_MIN_LEN);
    fs::write(&path, &initial).map_err(|e| e.to_string())?;
    let budget = Budget {
        payload_limit: RACE_BUDGET,
    };
    let started = Instant::now();
    let mut store = S::open(&path, budget).map_err(|e| e.to_string())?;
    let open_ns = started.elapsed().as_nanos();
    budget_ok(&store, budget)?;
    match_lines(&mut store, &initial)?;

    let filters = bench_filters();
    let mut filter_ns = 0u128;
    for spec in &filters {
        let t = Instant::now();
        store.set_filter(black_box(spec)).map_err(|e| e.to_string())?;
        filter_ns += t.elapsed().as_nanos();
        black_box(store.kept());
    }
    budget_ok(&store, budget)?;
    for spec in &filters {
        store.set_filter(spec).map_err(|e| e.to_string())?;
        match_filter(&mut store, &initial, spec)?;
    }

    let t = Instant::now();
    store
        .set_regex(black_box(RACE_REGEX), false, LevelFilter::all())
        .map_err(|e| e.to_string())?;
    let regex_ns = t.elapsed().as_nanos();
    budget_ok(&store, budget)?;
    match_regex(&mut store, &initial, RACE_REGEX, false, LevelFilter::all())?;

    let mut window_ns = 0u128;
    let mut out = Vec::new();
    let kept = store.kept();
    for start in [0u64, kept / 2, kept.saturating_sub(200)] {
        out.clear();
        let t = Instant::now();
        store
            .window(black_box(start), black_box(200), &mut out)
            .map_err(|e| e.to_string())?;
        window_ns += t.elapsed().as_nanos();
        black_box(out.len());
    }

    append_file(&path, &extra)?;
    let t = Instant::now();
    store.poll().map_err(|e| e.to_string())?;
    let poll_ns = t.elapsed().as_nanos();
    budget_ok(&store, budget)?;
    let grown = fs::read(&path).map_err(|e| e.to_string())?;
    match_lines(&mut store, &grown)?;
    match_regex(&mut store, &grown, RACE_REGEX, false, LevelFilter::all())?;

    let score = FuseScore {
        score_ns: open_ns + filter_ns + regex_ns + window_ns + poll_ns,
        open_ns,
        filter_ns,
        regex_ns,
        window_ns,
        poll_ns,
        index_bytes: store.index_bytes(),
        resident: store.resident_payload(),
        threads: store.threads(),
        raw_lines: store.raw_lines(),
    };
    let mut sample = sample_from_elapsed(
        "fuse",
        name,
        grown.len() as u64,
        score.raw_lines,
        1,
        score.score_ns,
        "fuse",
        &format!(
            "open={} filter={} regex={} window={} poll={} resident={} budget={} threads={}",
            score.open_ns,
            score.filter_ns,
            score.regex_ns,
            score.window_ns,
            score.poll_ns,
            score.resident,
            RACE_BUDGET,
            score.threads
        ),
    );
    sample.index_bytes = Some(score.index_bytes);
    write_report(&dir.join("results.json"), &Machine::current(), &[sample])
        .map_err(|e| e.to_string())?;
    Ok(score)
}

fn budget_ok<S: FusedStore>(store: &S, budget: Budget) -> Result<(), String> {
    let resident = store.resident_payload();
    if resident > budget.payload_limit {
        Err(format!(
            "resident {resident} exceeds budget {}",
            budget.payload_limit
        ))
    } else {
        Ok(())
    }
}

fn match_lines<S: FusedStore>(store: &mut S, bytes: &[u8]) -> Result<(), String> {
    let oracle = recompute(
        bytes,
        &FilterSpec {
            level: LevelFilter::all(),
            include: &[],
            exclude: &[],
            ascii_case_fold: false,
        },
    );
    if store.raw_lines() != oracle.raw.len() as u64 {
        return Err(format!(
            "raw_lines {} != {}",
            store.raw_lines(),
            oracle.raw.len()
        ));
    }
    if oracle.raw.is_empty() {
        return Ok(());
    }
    let n = oracle.raw.len();
    let mut buf = Vec::new();
    for idx in [0, n / 2, n - 1] {
        let span = oracle.raw[idx].span;
        store
            .copy_line(idx as u64, &mut buf)
            .map_err(|e| e.to_string())?;
        let expect = &bytes[span.content.start as usize..span.content.end as usize];
        if buf.as_slice() != expect {
            return Err(format!("line {idx} content mismatch"));
        }
        let at = store
            .line_at_offset(span.content.start)
            .map_err(|e| e.to_string())?;
        if at != idx as u64 {
            return Err(format!("line_at_offset {idx} -> {at}"));
        }
    }
    match store.line_at_offset(bytes.len() as u64) {
        Err(FuseError::Log(Error::OutOfRange { .. })) => Ok(()),
        other => Err(format!("eof offset must be OutOfRange, got {other:?}")),
    }
}

fn match_filter<S: FusedStore>(
    store: &mut S,
    bytes: &[u8],
    spec: &FilterSpec<'_>,
) -> Result<(), String> {
    let oracle = recompute(bytes, spec);
    if store.kept() != oracle.kept.len() as u64 {
        return Err(format!(
            "kept {} != oracle {}",
            store.kept(),
            oracle.kept.len()
        ));
    }
    match_window(store, bytes, &oracle.kept, &oracle.raw)
}

fn match_regex<S: FusedStore>(
    store: &mut S,
    bytes: &[u8],
    pattern: &str,
    fold: bool,
    level: LevelFilter,
) -> Result<(), String> {
    let kept = regex_kept(bytes, pattern, fold, level)?;
    if store.kept() != kept.len() as u64 {
        return Err(format!(
            "regex kept {} != oracle {}",
            store.kept(),
            kept.len()
        ));
    }
    let oracle = recompute(
        bytes,
        &FilterSpec {
            level: LevelFilter::all(),
            include: &[],
            exclude: &[],
            ascii_case_fold: false,
        },
    );
    match_window(store, bytes, &kept, &oracle.raw)
}

fn match_window<S: FusedStore>(
    store: &mut S,
    bytes: &[u8],
    kept: &[u64],
    raw: &[logbat_backend::RawLine],
) -> Result<(), String> {
    let mut out = Vec::new();
    let len = kept.len() as u64;
    store.window(len, 1, &mut out).map_err(|err| err.to_string())?;
    if !out.is_empty() {
        return Err("window at end must be empty".into());
    }
    if !matches!(
        store.window(len + 1, 1, &mut out),
        Err(FuseError::Log(Error::OutOfRange { requested, len: actual }))
            if requested == len + 1 && actual == len
    ) {
        return Err("window beyond end must return OutOfRange".into());
    }
    for start in [0u64, (kept.len() as u64).saturating_sub(20)] {
        out.clear();
        let count = 20u32.min((kept.len() as u64).saturating_sub(start) as u32);
        store
            .window(start, count, &mut out)
            .map_err(|e| e.to_string())?;
        if out.len() as u32 != count {
            return Err(format!("window {start} len {} != {count}", out.len()));
        }
        for (slot, line) in out.iter().enumerate() {
            let kept_index = start + slot as u64;
            let raw_line = kept[kept_index as usize];
            if line.raw_line != raw_line || line.kept_index != kept_index {
                return Err(format!("window identity mismatch at {kept_index}"));
            }
            let span = raw[raw_line as usize].span;
            let expect = &bytes[span.content.start as usize..span.content.end as usize];
            if line.content.as_slice() != expect || line.level != raw[raw_line as usize].level {
                return Err(format!("window content mismatch at {kept_index}"));
            }
        }
    }
    Ok(())
}

fn append_file(path: &Path, extra: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(extra).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}
