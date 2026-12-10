//! 三种候选集合的 release 基准，外加一条正则对照。
//!
//! 串行，`std::hint::black_box` 包住输入和输出。不使用线程池。

use std::hint::black_box;
use std::path::PathBuf;

use logbat_types::{
    append_threadtime, sample_from_elapsed, write_report, CandidateSet, Machine, Newline, Sample,
    XorShift64, SEED_BENCH,
};
use logbat_filter::{regex_line_hits, BitmapCandidates, ScanCandidates, SortedCandidates};

const RATES: &[(u32, &str)] = &[
    (1_000, "0.1%"),
    (10_000, "1%"),
    (100_000, "10%"),
    (500_000, "50%"),
    (900_000, "90%"),
];

const UNIVERSES: &[u32] = &[10_000, 1_000_000];

trait Rep: CandidateSet + Sized {
    fn build(bits: &[bool]) -> Self;
    fn intersect(&self, other: &Self) -> Self;
    fn index_bytes(&self) -> u64;
    fn name() -> &'static str;
}

impl Rep for ScanCandidates {
    fn build(bits: &[bool]) -> Self {
        ScanCandidates::from_bits(bits)
    }
    fn intersect(&self, other: &Self) -> Self {
        ScanCandidates::intersect(self, other)
    }
    fn index_bytes(&self) -> u64 {
        ScanCandidates::index_bytes(self)
    }
    fn name() -> &'static str {
        "scan"
    }
}

impl Rep for SortedCandidates {
    fn build(bits: &[bool]) -> Self {
        SortedCandidates::from_bits(bits)
    }
    fn intersect(&self, other: &Self) -> Self {
        SortedCandidates::intersect(self, other)
    }
    fn index_bytes(&self) -> u64 {
        SortedCandidates::index_bytes(self)
    }
    fn name() -> &'static str {
        "sorted"
    }
}

impl Rep for BitmapCandidates {
    fn build(bits: &[bool]) -> Self {
        BitmapCandidates::from_bits(bits)
    }
    fn intersect(&self, other: &Self) -> Self {
        BitmapCandidates::intersect(self, other)
    }
    fn index_bytes(&self) -> u64 {
        BitmapCandidates::index_bytes(self)
    }
    fn name() -> &'static str {
        "bitmap"
    }
}

fn make_bits(universe: u32, ppm: u32, seed: u64) -> Vec<bool> {
    let n = universe as usize;
    let mut bits = vec![false; n];
    if n == 0 || ppm == 0 {
        return bits;
    }
    if ppm >= 1_000_000 {
        bits.fill(true);
        return bits;
    }
    let k = (u64::from(universe) * u64::from(ppm) / 1_000_000) as usize;
    if k == 0 {
        return bits;
    }
    let mut rng = XorShift64::new(seed);
    let mut idx: Vec<u32> = (0..universe).collect();
    for i in 0..k {
        let span = (n - i) as u32;
        let j = i + rng.gen(span) as usize;
        idx.swap(i, j);
        bits[idx[i] as usize] = true;
    }
    bits
}

fn bench_seed(universe: u32, ppm: u32, salt: u64) -> u64 {
    SEED_BENCH
        ^ salt.wrapping_mul(0xD1B5_4A32_D192_ED03)
        ^ (u64::from(universe) << 21)
        ^ u64::from(ppm).wrapping_mul(0x9E37)
}

/// 热身 2 次之后加倍迭代，直到累计时间达到 `target_ns` 或迭代数达到 `max_iters`。
fn measure(min_iters: u64, max_iters: u64, target_ns: u128, mut f: impl FnMut()) -> (u128, u64) {
    f();
    f();
    let mut iters = min_iters.max(1);
    loop {
        let elapsed = logbat_types::time_ns(0, iters, &mut f);
        if elapsed >= target_ns || iters >= max_iters {
            return (elapsed, iters);
        }
        let grown = iters.saturating_mul(2);
        if grown >= max_iters {
            if iters >= max_iters {
                return (elapsed, iters);
            }
            iters = max_iters;
        } else {
            iters = grown;
        }
    }
}

fn limits(universe: u32, op: &str) -> (u64, u64, u128) {
    if universe <= 10_000 {
        (8, 20_000, 30_000_000)
    } else if op == "next_from" {
        (3, 12, 40_000_000)
    } else {
        (3, 40, 40_000_000)
    }
}

fn push_sample(
    samples: &mut Vec<Sample>,
    operator: &str,
    candidate: &str,
    universe: u32,
    iters: u64,
    elapsed_ns: u128,
    index_bytes: u64,
    alloc_bytes: u64,
    notes: &str,
) {
    let mut sample = sample_from_elapsed(
        operator,
        candidate,
        0,
        u64::from(universe),
        iters,
        elapsed_ns,
        "scalar",
        notes,
    );
    sample.index_bytes = Some(index_bytes);
    sample.alloc_bytes = Some(alloc_bytes);
    samples.push(sample);
}

fn walk_next<T: CandidateSet>(set: &T) -> u64 {
    let mut pos = 0u32;
    let mut seen = 0u64;
    loop {
        match set.next_from(black_box(pos)) {
            Some(line) => {
                seen += 1;
                let next = line.saturating_add(1);
                if next <= pos {
                    break;
                }
                pos = next;
            }
            None => break,
        }
    }
    black_box(seen)
}

fn bench_rep<T: Rep>(
    samples: &mut Vec<Sample>,
    bits_a: &[bool],
    bits_b: &[bool],
    universe: u32,
    rate: &str,
) {
    let set_a = T::build(bits_a);
    let set_b = T::build(bits_b);
    let index_bytes = set_a.index_bytes();
    let notes = format!(
        "rate={rate}; index_bytes is occupied data bytes, not allocator slack"
    );
    let (min_iters, max_iters, target) = limits(universe, "build");

    let (elapsed, iters) = measure(min_iters, max_iters, target, || {
        let built = T::build(black_box(bits_a));
        black_box(built.count());
    });
    push_sample(
        samples,
        "build",
        T::name(),
        universe,
        iters,
        elapsed,
        index_bytes,
        index_bytes,
        &notes,
    );
    eprintln!(
        "build {universe} {rate} {} {elapsed}ns/{iters}",
        T::name()
    );

    let (min_iters, max_iters, target) = limits(universe, "next_from");
    let (elapsed, iters) = measure(min_iters, max_iters, target, || {
        let seen = walk_next(black_box(&set_a));
        black_box(seen);
    });
    push_sample(
        samples,
        "next_from",
        T::name(),
        universe,
        iters,
        elapsed,
        index_bytes,
        0,
        &notes,
    );
    eprintln!(
        "next_from {universe} {rate} {} {elapsed}ns/{iters}",
        T::name()
    );

    let span = universe / 10;
    let start = universe / 2 - span / 2;
    let end = start + span;
    let mut out = Vec::with_capacity(span as usize);
    set_a.collect_range(start, end, &mut out).unwrap();
    let collected_bytes = (out.len() * std::mem::size_of::<u32>()) as u64;
    let (min_iters, max_iters, target) = limits(universe, "collect_range");
    let (elapsed, iters) = measure(min_iters, max_iters, target, || {
        out.clear();
        set_a
            .collect_range(black_box(start), black_box(end), black_box(&mut out))
            .unwrap();
        black_box(out.len());
    });
    push_sample(
        samples,
        "collect_range",
        T::name(),
        universe,
        iters,
        elapsed,
        index_bytes,
        collected_bytes,
        &format!("{notes}; range={start}..{end}"),
    );
    eprintln!(
        "collect_range {universe} {rate} {} {elapsed}ns/{iters}",
        T::name()
    );

    let result_bytes = set_a.intersect(&set_b).index_bytes();
    let (min_iters, max_iters, target) = limits(universe, "intersect");
    let (elapsed, iters) = measure(min_iters, max_iters, target, || {
        let got = black_box(&set_a).intersect(black_box(&set_b));
        black_box(got.count());
    });
    push_sample(
        samples,
        "intersect",
        T::name(),
        universe,
        iters,
        elapsed,
        index_bytes,
        result_bytes,
        &format!("{notes}; result_index_bytes={result_bytes}"),
    );
    eprintln!(
        "intersect {universe} {rate} {} {elapsed}ns/{iters}",
        T::name()
    );
}

fn bench_regex(samples: &mut Vec<Sample>) {
    let mut buf = Vec::new();
    append_threadtime(&mut buf, 100_000, SEED_BENCH, 0, Newline::Lf);
    let mut lines: Vec<&[u8]> = Vec::with_capacity(100_000);
    let mut start = 0usize;
    for (i, &byte) in buf.iter().enumerate() {
        if byte == b'\n' {
            lines.push(&buf[start..i]);
            start = i + 1;
        }
    }
    if start < buf.len() {
        lines.push(&buf[start..]);
    }
    assert_eq!(lines.len(), 100_000);
    let total: u64 = lines.iter().map(|line| line.len() as u64).sum();
    let mean = total as f64 / lines.len() as f64;

    for (pattern, candidate) in [("Caught", "literal"), ("error|fatal", "alternation")] {
        let hits = regex_line_hits(&lines, pattern, false).unwrap();
        let (elapsed, iters) = measure(2, 8, 50_000_000, || {
            let got = regex_line_hits(
                black_box(lines.as_slice()),
                black_box(pattern),
                black_box(false),
            );
            black_box(got.unwrap().len());
        });
        let mut sample = sample_from_elapsed(
            "regex",
            candidate,
            total,
            lines.len() as u64,
            iters,
            elapsed,
            "regex-bytes",
            &format!(
                "pattern={pattern}; hits={}; mean_line_bytes={mean:.1}; \
                 Rust regex::bytes unicode(false), not java.util.regex; \
                 no backreferences or lookaround; timing includes RegexBuilder::build",
                hits.len()
            ),
        );
        sample.alloc_bytes = Some((hits.len() * std::mem::size_of::<u32>()) as u64);
        samples.push(sample);
        eprintln!("regex {candidate} hits={} {elapsed}ns/{iters}", hits.len());
    }
}

fn print_fastest(samples: &[Sample]) {
    let ops = ["build", "next_from", "collect_range", "intersect"];
    for &universe in UNIVERSES {
        for &(_, rate) in RATES {
            for op in ops {
                let mut best: Option<&Sample> = None;
                for sample in samples {
                    if sample.operator != op || sample.input_lines != u64::from(universe) {
                        continue;
                    }
                    if !sample.notes.contains(&format!("rate={rate}")) {
                        continue;
                    }
                    // "rate=1%" is a prefix of nothing else we emit; still require a boundary.
                    let marker = format!("rate={rate};");
                    if !sample.notes.contains(&marker) {
                        continue;
                    }
                    match best {
                        None => best = Some(sample),
                        Some(prev) if sample.latency_ns < prev.latency_ns => best = Some(sample),
                        _ => {}
                    }
                }
                if let Some(sample) = best {
                    eprintln!(
                        "FASTEST universe={universe} op={op} rate={rate} -> {} latency_ns={:.1} index_bytes={}",
                        sample.candidate,
                        sample.latency_ns,
                        sample.index_bytes.unwrap_or(0)
                    );
                }
            }
        }
    }
}

fn main() {
    let mut samples = Vec::new();
    for &universe in UNIVERSES {
        for &(ppm, rate) in RATES {
            eprintln!("prepare universe={universe} rate={rate}");
            let bits_a = make_bits(universe, ppm, bench_seed(universe, ppm, 1));
            let bits_b = make_bits(universe, ppm, bench_seed(universe, ppm, 2));
            bench_rep::<ScanCandidates>(&mut samples, &bits_a, &bits_b, universe, rate);
            bench_rep::<SortedCandidates>(&mut samples, &bits_a, &bits_b, universe, rate);
            bench_rep::<BitmapCandidates>(&mut samples, &bits_a, &bits_b, universe, rate);
        }
    }
    bench_regex(&mut samples);
    print_fastest(&samples);

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).expect("write results.json");
    eprintln!("wrote {}", path.display());
}
