//! 大文件怎么进内存，以及文件一边被追加时怎么跟。
//!
//! 正文的权威副本在磁盘上。方案可以缓存、映射、换出，但每个公开方法返回之后，
//! [`FollowStore::resident_payload`] 不能超过 [`Budget::payload_limit`]。
//! 这个数只计日志正文（自己的缓存或当前映射窗口），不计行索引、级别列和过滤结果。
//! 调用过程中可以临时分配一行，写进调用方的 `Vec` 之后要放下。
//!
//! 历史行不能丢。预算装不下整个文件时，从磁盘把需要的那段再读回来。
//! 文件只追加、不轮转。变短时 [`FollowStore::poll`] 返回 [`FollowError::Shrunk`]。
//! 测试只调用 `poll`，不发 inotify。半行和跨在两次 poll 之间的 CR+LF 与 `scan_scalar` 一致。
//! 过滤结果与 [`logbat_backend::recompute`] 一致。这次比的是正文怎么进出内存，不是另写一套解析。
//!
//! 正确性测试的预算是 [`CHECK_BUDGET`]（64KiB），文件比预算大，整文件读进 `Vec` 会出局。
//! 竞速文件约 64MiB，预算 [`RACE_BUDGET`]（8MiB）。得分是打开 + 五次过滤 + 三次窗口 +
//! 256 次随机读行 + 一次跟读追加，越低越好。超预算或结果不对都出局。

use std::fs::{self, OpenOptions};
use std::hint::black_box;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use logbat_backend::{bench_filters, hidden_filter, race_buffers, recompute, FilterSpec};
use logbat_types::{
    sample_from_elapsed, write_report, ByteOffset, Error, Level, Machine, XorShift64, SEED_BENCH,
    SEED_DIFF,
};

pub const CHECK_BUDGET: u64 = 64 * 1024;
pub const RACE_BUDGET: u64 = 8 * 1024 * 1024;
pub const RACE_MIN_LEN: usize = 64 * 1024 * 1024;
const RANDOM_READS: usize = 256;

#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub payload_limit: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FollowLine {
    pub raw_line: u64,
    pub kept_index: u64,
    pub content: Vec<u8>,
    pub level: Option<Level>,
}

#[derive(Debug)]
pub enum FollowError {
    Log(Error),
    Io(String),
    Shrunk { previous: u64, now: u64 },
}

impl std::fmt::Display for FollowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FollowError::Log(err) => write!(f, "{err}"),
            FollowError::Io(err) => write!(f, "{err}"),
            FollowError::Shrunk { previous, now } => {
                write!(f, "file shrunk from {previous} to {now}")
            }
        }
    }
}

impl std::error::Error for FollowError {}

pub trait FollowStore: Sized {
    fn open(path: &Path, budget: Budget) -> Result<Self, FollowError>;
    /// 把磁盘上的新长度接进来。返回接完之后的原始行数。没有新字节时行数不变。
    fn poll(&mut self) -> Result<u64, FollowError>;
    fn raw_lines(&self) -> u64;
    fn resident_payload(&self) -> u64;
    fn index_bytes(&self) -> u64;
    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FollowError>;
    fn kept(&self) -> u64;
    /// `out` 由调用方清空。往里追加，不要假设里面是空的以外的状态。
    fn window(
        &mut self,
        kept_start: u64,
        count: u32,
        out: &mut Vec<FollowLine>,
    ) -> Result<(), FollowError>;
    /// 清空 `out`，写入这一行不含终结符的内容。
    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FollowError>;
    fn line_at_offset(&mut self, offset: ByteOffset) -> Result<u64, FollowError>;
}

pub fn check_follow<S: FollowStore>(dir: &Path) -> Result<(), String> {
    check_follow_with::<S>(
        dir,
        Budget {
            payload_limit: CHECK_BUDGET,
        },
    )
}

pub fn check_follow_with<S: FollowStore>(dir: &Path, budget: Budget) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let main = dir.join("input.log");
    write_lines(&main, 4_000, SEED_DIFF, logbat_types::Newline::Mixed)?;
    {
        let mut store = S::open(&main, budget).map_err(|e| e.to_string())?;
        budget_ok(&store, budget)?;
        let bytes = fs::read(&main).map_err(|e| e.to_string())?;
        match_lines(&mut store, &bytes)?;
        for spec in [hidden_filter(), bench_filters()[0]] {
            store.set_filter(&spec).map_err(|e| e.to_string())?;
            budget_ok(&store, budget)?;
            match_filter(&mut store, &bytes, &spec)?;
            let invalid = FilterSpec { include: &[b""], level: logbat_types::LevelFilter::bits(0), ..spec };
            let count = store.kept();
            if !matches!(store.set_filter(&invalid), Err(FollowError::Log(Error::EmptyNeedle))) {
                return Err("empty filter needle was not rejected".into());
            }
            if store.kept() != count {
                return Err("invalid filter changed the view".into());
            }
        }
        let mut extra = Vec::new();
        logbat_types::append_threadtime(
            &mut extra,
            40,
            SEED_DIFF ^ 3,
            0,
            logbat_types::Newline::Lf,
        );
        append_file(&main, &extra)?;
        store.poll().map_err(|e| e.to_string())?;
        budget_ok(&store, budget)?;
        let bytes = fs::read(&main).map_err(|e| e.to_string())?;
        match_lines(&mut store, &bytes)?;
        store
            .set_filter(&bench_filters()[0])
            .map_err(|e| e.to_string())?;
        match_filter(&mut store, &bytes, &bench_filters()[0])?;
    }
    check_crlf::<S>(dir, budget)?;
    check_shrink::<S>(dir, budget)?;
    Ok(())
}

fn check_crlf<S: FollowStore>(dir: &Path, budget: Budget) -> Result<(), String> {
    let path = dir.join("crlf.log");
    fs::write(&path, b"11-20 23:29:26.908  1  2 I tag     : foo\r").map_err(|e| e.to_string())?;
    let mut store = S::open(&path, budget).map_err(|e| e.to_string())?;
    append_file(&path, b"\n11-20 23:29:26.909  1  2 I tag     : bar\n")?;
    store.poll().map_err(|e| e.to_string())?;
    budget_ok(&store, budget)?;
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    match_lines(&mut store, &bytes)?;
    let mut line = Vec::new();
    store.copy_line(0, &mut line).map_err(|e| e.to_string())?;
    if line.last() == Some(&b'\r') {
        return Err("CRLF split across poll was eaten into the line".into());
    }
    Ok(())
}

fn check_shrink<S: FollowStore>(dir: &Path, budget: Budget) -> Result<(), String> {
    let path = dir.join("shrink.log");
    fs::write(&path, b"abc\ndef\n").map_err(|e| e.to_string())?;
    let mut store = S::open(&path, budget).map_err(|e| e.to_string())?;
    let file = OpenOptions::new()
        .write(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    file.set_len(file.metadata().map_err(|e| e.to_string())?.len() - 1)
        .map_err(|e| e.to_string())?;
    match store.poll() {
        Err(FollowError::Shrunk { .. }) => Ok(()),
        Ok(n) => Err(format!("shrink must return Shrunk, got {n} lines")),
        Err(err) => Err(format!("shrink must return Shrunk, got {err}")),
    }
}

pub struct FollowScore {
    pub score_ns: u128,
    pub open_ns: u128,
    pub filter_ns: u128,
    pub window_ns: u128,
    pub random_ns: u128,
    pub poll_ns: u128,
    pub index_bytes: u64,
    pub resident: u64,
    pub raw_lines: u64,
}

/// 写出约 64MiB 的文件并跑完计分。结果不对或超预算时返回错误，不要把这次写成获胜。
pub fn run_follow_race<S: FollowStore>(name: &str, dir: &Path) -> Result<FollowScore, String> {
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

    let placed = recompute(
        &initial,
        &FilterSpec {
            level: logbat_types::LevelFilter::all(),
            include: &[],
            exclude: &[],
            ascii_case_fold: false,
        },
    );
    let mut random_ns = 0u128;
    let mut rng = XorShift64::new(SEED_BENCH);
    let mut line = Vec::new();
    let file_len = initial.len() as u64;
    for _ in 0..RANDOM_READS {
        let offset = rng.next_u64() % file_len.max(1);
        let t = Instant::now();
        let raw = store
            .line_at_offset(black_box(offset))
            .map_err(|e| e.to_string())?;
        store
            .copy_line(black_box(raw), &mut line)
            .map_err(|e| e.to_string())?;
        random_ns += t.elapsed().as_nanos();
        let expected_raw = placed.raw.partition_point(|row| row.span.next_start() <= offset);
        if raw != expected_raw as u64 {
            return Err(format!("offset {offset} maps to {raw}, want {expected_raw}"));
        }
        let span = placed.raw[expected_raw].span;
        let expect = &initial[span.content.start as usize..span.content.end as usize];
        if line.as_slice() != expect {
            return Err(format!("random read of line {raw} mismatch"));
        }
    }
    budget_ok(&store, budget)?;

    append_file(&path, &extra)?;
    let t = Instant::now();
    store.poll().map_err(|e| e.to_string())?;
    let poll_ns = t.elapsed().as_nanos();
    budget_ok(&store, budget)?;
    let grown = fs::read(&path).map_err(|e| e.to_string())?;
    match_lines(&mut store, &grown)?;
    store
        .set_filter(&filters[0])
        .map_err(|e| e.to_string())?;
    match_filter(&mut store, &grown, &filters[0])?;

    let score = FollowScore {
        score_ns: open_ns + filter_ns + window_ns + random_ns + poll_ns,
        open_ns,
        filter_ns,
        window_ns,
        random_ns,
        poll_ns,
        index_bytes: store.index_bytes(),
        resident: store.resident_payload(),
        raw_lines: store.raw_lines(),
    };
    let mut sample = sample_from_elapsed(
        "follow",
        name,
        grown.len() as u64,
        score.raw_lines,
        1,
        score.score_ns,
        "follow",
        &format!(
            "open={} filter={} window={} random={} poll={} resident={} budget={}",
            score.open_ns,
            score.filter_ns,
            score.window_ns,
            score.random_ns,
            score.poll_ns,
            score.resident,
            RACE_BUDGET
        ),
    );
    sample.index_bytes = Some(score.index_bytes);
    let report = dir.join("results.json");
    write_report(&report, &Machine::current(), &[sample]).map_err(|e| e.to_string())?;
    Ok(score)
}

fn budget_ok<S: FollowStore>(store: &S, budget: Budget) -> Result<(), String> {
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

fn match_lines<S: FollowStore>(store: &mut S, bytes: &[u8]) -> Result<(), String> {
    let oracle = recompute(
        bytes,
        &FilterSpec {
            level: logbat_types::LevelFilter::all(),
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
    let n = oracle.raw.len();
    if n == 0 {
        return Ok(());
    }
    let mut picks = vec![0usize, n / 2, n - 1];
    let step = (n / 32).max(1);
    let mut i = 0;
    while i < n {
        picks.push(i);
        i += step;
    }
    picks.sort_unstable();
    picks.dedup();
    let mut buf = Vec::new();
    for idx in picks {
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
            return Err(format!("line_at_offset start of {idx} -> {at}"));
        }
    }
    let end = store
        .line_at_offset(bytes.len() as u64 - 1)
        .map_err(|e| e.to_string())?;
    if end != (n as u64 - 1) {
        return Err(format!("last byte maps to {end}, want {}", n - 1));
    }
    match store.line_at_offset(bytes.len() as u64) {
        Err(FollowError::Log(Error::OutOfRange { .. })) => {}
        other => return Err(format!("eof offset must be OutOfRange, got {other:?}")),
    }
    Ok(())
}

fn match_filter<S: FollowStore>(
    store: &mut S,
    bytes: &[u8],
    spec: &FilterSpec<'_>,
) -> Result<(), String> {
    let oracle = recompute(bytes, spec);
    if store.kept() != oracle.kept.len() as u64 {
        return Err(format!(
            "kept {} != {}",
            store.kept(),
            oracle.kept.len()
        ));
    }
    let mut out = Vec::new();
    for start in [0u64, store.kept() / 2, store.kept().saturating_sub(20)] {
        out.clear();
        let count = store.kept().saturating_sub(start).min(20) as u32;
        store
            .window(start, count, &mut out)
            .map_err(|e| e.to_string())?;
        if out.len() as u32 != count {
            return Err(format!("window {start} len {} != {count}", out.len()));
        }
        for (slot, line) in out.iter().enumerate() {
            let kept_index = start + slot as u64;
            let raw = oracle.kept[kept_index as usize];
            if line.raw_line != raw || line.kept_index != kept_index {
                return Err(format!("window identity mismatch at {kept_index}"));
            }
            let span = oracle.raw[raw as usize].span;
            let expect = &bytes[span.content.start as usize..span.content.end as usize];
            if line.content.as_slice() != expect || line.level != oracle.raw[raw as usize].level {
                return Err(format!("window content mismatch at {kept_index}"));
            }
        }
    }
    Ok(())
}

fn write_lines(
    path: &Path,
    lines: u32,
    seed: u64,
    nl: logbat_types::Newline,
) -> Result<(), String> {
    let mut bytes = Vec::new();
    logbat_types::append_threadtime(&mut bytes, lines, seed, 11, nl);
    fs::write(path, bytes).map_err(|e| e.to_string())
}

fn append_file(path: &Path, extra: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(extra).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}
