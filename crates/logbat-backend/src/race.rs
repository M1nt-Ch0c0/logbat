//! 同一套交互脚本。各方案都调用 [`run_race`]，不要自己换过滤条件或少做追加。

use std::hint::black_box;
use std::time::Instant;

use logbat_types::{append_threadtime, Newline, XorShift64, SEED_BENCH};

use crate::{bench_filters, LogStore};

pub const BENCH_APPEND_LINES: u32 = 800;

#[derive(Clone, Debug)]
pub struct RaceSample {
    pub name: String,
    pub bytes: u64,
    pub raw_lines: u64,
    pub kept_after_first: u64,
    pub index_bytes: u64,
    pub build_ns: u128,
    pub filter_ns: u128,
    pub window_ns: u128,
    pub lookup_ns: u128,
    pub append_ns: u128,
    pub threads: u32,
    /// 建索引、五次过滤、三次窗口、一次追加的总和。查找不计入，避免随机访问盖过交互。
    pub score_ns: u128,
}

/// 生成约 `min_len` 字节的初始日志，以及固定的 800 行追加。
pub fn race_buffers(min_len: usize) -> (Vec<u8>, Vec<u8>) {
    let mut probe = Vec::new();
    append_threadtime(&mut probe, 1000, SEED_BENCH, 0, Newline::Mixed);
    let avg = (probe.len() / 1000).max(1);
    let lines = (min_len / avg + 2) as u32;
    let mut initial = Vec::new();
    append_threadtime(&mut initial, lines, SEED_BENCH, 0, Newline::Mixed);
    if initial.len() > min_len {
        // 截断到行边界，避免半行。
        if let Some(cut) = initial[..min_len].iter().rposition(|b| *b == b'\n') {
            initial.truncate(cut + 1);
        }
    }
    let mut extra = Vec::new();
    append_threadtime(&mut extra, BENCH_APPEND_LINES, SEED_BENCH ^ 0xA11, 0, Newline::Lf);
    (initial, extra)
}

pub fn run_race<S: LogStore>(name: &str, initial: Vec<u8>, extra: &[u8]) -> RaceSample {
    let len = initial.len() as u64;
    let started = Instant::now();
    let mut store = S::open(black_box(initial)).expect("open");
    let build_ns = started.elapsed().as_nanos();
    let raw_lines = store.raw_lines();
    let index_after_open = store.index_bytes();

    let filters = bench_filters();
    let mut filter_ns = 0u128;
    let mut kept_after_first = 0u64;
    for (i, spec) in filters.iter().enumerate() {
        let t = Instant::now();
        let n = store.set_filter(black_box(spec)).expect("filter");
        filter_ns += t.elapsed().as_nanos();
        if i == 0 {
            kept_after_first = n;
        }
        black_box(n);
    }

    let mut window_ns = 0u128;
    let mut out = Vec::new();
    let kept = store.kept();
    for start in [0u64, kept / 2, kept.saturating_sub(200)] {
        out.clear();
        let t = Instant::now();
        store
            .window(black_box(start), black_box(200), &mut out)
            .expect("window");
        window_ns += t.elapsed().as_nanos();
        black_box(out.len());
    }

    let mut rng = XorShift64::new(SEED_BENCH);
    let mut queries = Vec::with_capacity(100_000);
    if len > 0 {
        for _ in 0..100_000 {
            queries.push(rng.next_u64() % len);
        }
    }
    let t = Instant::now();
    let mut acc = 0u64;
    for off in &queries {
        let line = store.line_at_offset(black_box(*off)).expect("in-range offset");
        acc = acc.wrapping_add(line);
    }
    let lookup_ns = t.elapsed().as_nanos();
    black_box(acc);

    let t = Instant::now();
    store.append(black_box(extra)).expect("append");
    let append_ns = t.elapsed().as_nanos();
    // 追加后索引可能变大，报追加后的体积。
    let index_bytes = store.index_bytes().max(index_after_open);
    let threads = store.threads();
    let score_ns = build_ns + filter_ns + window_ns + append_ns;
    RaceSample {
        name: name.to_string(),
        bytes: len,
        raw_lines,
        kept_after_first,
        index_bytes,
        build_ns,
        filter_ns,
        window_ns,
        lookup_ns,
        append_ns,
        threads,
        score_ns,
    }
}
