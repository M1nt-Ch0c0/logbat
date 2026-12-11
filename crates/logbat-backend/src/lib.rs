//! 日志后端竞速的共同接口。语义以 [`recompute`] 为准。
//!
//! 这是进程内的库，不是网络服务，也不是界面。

mod race;
mod reference;
mod report;

use logbat_types::{ByteOffset, ByteSpan, Error, Level, LevelFilter};

pub use race::{race_buffers, run_race, RaceSample, BENCH_APPEND_LINES};
pub use report::write_race;
pub use reference::{recompute, RawLine, Recomputed};

/// 一次过滤。包含项为空表示没有包含约束。排除项命中任意一个就丢弃。
///
/// 字面量是子串，不是单词边界。`ascii_case_fold` 只折叠 ASCII `A-Z`/`a-z`。
#[derive(Clone, Copy, Debug)]
pub struct FilterSpec<'a> {
    pub level: LevelFilter,
    pub include: &'a [&'a [u8]],
    pub exclude: &'a [&'a [u8]],
    pub ascii_case_fold: bool,
}

impl FilterSpec<'_> {
    /// Empty include/exclude lists are valid; individual needles must contain bytes.
    pub fn validate(&self) -> Result<(), Error> {
        if self.include.iter().chain(self.exclude).any(|needle| needle.is_empty()) {
            return Err(Error::EmptyNeedle);
        }
        Ok(())
    }
}

/// 过滤结果里的一行。`content` 不含终结符，偏移相对这块日志缓冲的开头。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowLine {
    pub raw_line: u64,
    pub kept_index: u64,
    pub content: ByteSpan,
    pub level: Option<Level>,
}

/// 拥有日志字节的后端。
///
/// `open` 之后还没调用 `set_filter` 时，窗口和 `kept` 可以是空的，不要假设已经过滤过。
/// `append` 把字节接在流尾：最后一行若没有换行，要和新增数据拼成同一行；
/// 跨在边界上的 CR+LF 是一个 CRLF。不要把每一行拷成 `String`。
pub trait LogStore: Sized {
    fn open(bytes: Vec<u8>) -> Result<Self, Error>;
    fn append(&mut self, extra: &[u8]) -> Result<(), Error>;
    fn raw_lines(&self) -> u64;
    /// 索引本身的字节数，不含那份日志缓冲。
    fn index_bytes(&self) -> u64;
    /// 实际用来建索引或过滤的线程数。单线程就是 1。
    fn threads(&self) -> u32 {
        1
    }
    /// 换成新过滤，返回保留行数。
    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, Error>;
    fn kept(&self) -> u64;
    /// `kept_start` 是保留序列里的下标，不是原始行号。不足 `count` 行就返回剩下的。
    fn window(&self, kept_start: u64, count: u32, out: &mut Vec<WindowLine>) -> Result<(), Error>;
    /// 原始行号。偏移落在 `[行起点, 下一行起点)`，含终结符。等于流末尾则越界。
    fn line_at_offset(&self, offset: ByteOffset) -> Result<u64, Error>;
}

/// 竞速用的五次过滤。测试还会再加 [`hidden_filter`]，不要对着这五条做特判。
pub fn bench_filters() -> [FilterSpec<'static>; 5] {
    [
        FilterSpec {
            level: LevelFilter::at_least(Level::Info),
            include: &[b"Caught"],
            exclude: &[b"alpha"],
            ascii_case_fold: false,
        },
        FilterSpec {
            level: LevelFilter::at_least(Level::Warn),
            include: &[],
            exclude: &[],
            ascii_case_fold: false,
        },
        FilterSpec {
            level: LevelFilter::all(),
            include: &[b"binder"],
            exclude: &[],
            ascii_case_fold: true,
        },
        FilterSpec {
            level: LevelFilter::at_least(Level::Error),
            include: &[b"permission"],
            exclude: &[b"Test"],
            ascii_case_fold: false,
        },
        FilterSpec {
            level: LevelFilter::at_least(Level::Debug),
            include: &[b"start"],
            exclude: &[],
            ascii_case_fold: false,
        },
    ]
}

pub fn hidden_filter() -> FilterSpec<'static> {
    FilterSpec {
        level: LevelFilter::exact(Level::Debug),
        include: &[b"window"],
        exclude: &[b"Caught"],
        ascii_case_fold: false,
    }
}

/// 检查过滤、窗口、偏移，以及追加之后这些仍然成立。
pub fn check_store<S: LogStore>(bytes: Vec<u8>, extra: &[u8]) -> Result<(), Error> {
    let mut all = bytes.clone();
    let mut store = S::open(bytes)?;
    check_filters(&mut store, &all)?;
    store.append(extra)?;
    all.extend_from_slice(extra);
    check_filters(&mut store, &all)?;
    let all_lines = FilterSpec {
        include: &[], exclude: &[], level: LevelFilter::all(), ascii_case_fold: false,
    };
    let count = store.set_filter(&all_lines)?;
    let invalid = FilterSpec { exclude: &[b""], level: LevelFilter::bits(0), ..all_lines };
    assert_eq!(store.set_filter(&invalid), Err(Error::EmptyNeedle));
    assert_eq!(store.kept(), count, "invalid filter changed the view");
    Ok(())
}

fn check_filters<S: LogStore>(store: &mut S, bytes: &[u8]) -> Result<(), Error> {
    let mut specs = bench_filters().to_vec();
    specs.push(hidden_filter());
    for spec in &specs {
        let expect = recompute(bytes, spec);
        assert_eq!(store.raw_lines(), expect.raw.len() as u64, "raw lines");
        let n = store.set_filter(spec)?;
        assert_eq!(n, expect.kept.len() as u64, "kept");
        assert_eq!(store.kept(), n);
        let take = n.min(50) as u32;
        for start in [0, n / 2, n.saturating_sub(u64::from(take)), n] {
            let mut out = Vec::new();
            store.window(start, take, &mut out)?;
            let end = n.min(start + u64::from(take));
            assert_eq!(out.len() as u64, end - start, "window at {start}");
            for (k, row) in (start..end).zip(&out) {
                let raw = expect.kept[k as usize];
                let line = &expect.raw[raw as usize];
                assert_eq!(row.kept_index, k);
                assert_eq!(row.raw_line, raw);
                assert_eq!(row.content, line.span.content);
                assert_eq!(row.level, line.level);
            }
        }
        for (i, line) in expect.raw.iter().enumerate() {
            let off = line.span.content.start;
            assert_eq!(store.line_at_offset(off)?, i as u64, "line start {i}");
            let end = line.span.next_start();
            if end > off {
                assert_eq!(store.line_at_offset(end - 1)?, i as u64, "line tail {i}");
            }
        }
        assert!(store.line_at_offset(bytes.len() as u64).is_err());
    }
    Ok(())
}
