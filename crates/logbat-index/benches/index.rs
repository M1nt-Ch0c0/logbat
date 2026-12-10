//! 三种行索引的 release 基准。串行，`black_box` 包住输入和输出。

use std::hint::black_box;

use logbat_index::{AosIndex, ChunkedIndex, SoaIndex};
use logbat_types::{
    latency_ns, sample_from_elapsed, time_ns, write_report, LineIndex, LineSpan, Machine, Sample,
    XorShift64, SEED_BENCH,
};

const LINES: usize = 1_000_000;
const LOOKUPS: u64 = 1_000_000;
const BULK: u64 = 4096;
const BULK_ITERS: u64 = 1_000;
const SHORT_LINES: usize = 64;

fn next_len(rng: &mut XorShift64) -> u64 {
    match rng.gen(100) {
        0..=59 => 1 + u64::from(rng.gen(40)),
        60..=84 => 41 + u64::from(rng.gen(200)),
        85..=96 => 241 + u64::from(rng.gen(2_000)),
        _ => 2_241 + u64::from(rng.gen(12_000)),
    }
}

fn synth(n: usize, seed: u64) -> (Vec<LineSpan>, u64) {
    let mut rng = XorShift64::new(seed);
    let mut pos = 0u64;
    let mut lines = Vec::with_capacity(n);
    for i in 0..n {
        let content_len = next_len(&mut rng);
        let term = if i + 1 == n {
            0
        } else if rng.gen(5) == 0 {
            2
        } else {
            1
        };
        lines.push(LineSpan::new(pos, pos + content_len, term));
        pos += content_len + u64::from(term);
    }
    (lines, pos)
}

struct Queries {
    lines: Vec<u64>,
    offsets: Vec<u64>,
    windows: Vec<u64>,
}

fn queries(lines: &[LineSpan], seed: u64) -> Queries {
    let mut rng = XorShift64::new(seed);
    let n = lines.len() as u32;
    let stream_end = lines.last().unwrap().next_start();
    let mut line_q = Vec::with_capacity(LOOKUPS as usize);
    let mut offsets = Vec::with_capacity(LOOKUPS as usize);
    for _ in 0..LOOKUPS {
        line_q.push(u64::from(rng.gen(n)));
        offsets.push(rng.next_u64() % stream_end);
    }
    let windows_n = BULK_ITERS as usize;
    let mut windows = Vec::with_capacity(windows_n);
    let limit = (lines.len() as u64) - BULK;
    for _ in 0..windows_n {
        windows.push(u64::from(rng.gen((limit as u32) + 1)));
    }
    Queries {
        lines: line_q,
        offsets,
        windows,
    }
}

fn smoke(lines: &[LineSpan], idx: &impl LineIndex) {
    assert_eq!(idx.line_count(), lines.len() as u64);
    let mut rng = XorShift64::new(SEED_BENCH);
    for _ in 0..2_000 {
        let i = u64::from(rng.gen(lines.len() as u32));
        let got = idx.line_span(i).unwrap();
        assert_eq!(got, lines[i as usize]);
        let width = got.next_start() - got.content.start;
        let off = got.content.start + rng.next_u64() % width;
        assert_eq!(idx.line_at_offset(off).unwrap(), i);
    }
}

/// 计时区间里按下标走完 `values`，不做除法取模。热身只碰前面几项。
fn time_over(values: &[u64], mut body: impl FnMut(u64)) -> u128 {
    let warmup = (values.len() / 20).clamp(1, 10_000);
    for &v in values.iter().take(warmup) {
        body(black_box(v));
    }
    let mut i = 0usize;
    time_ns(0, values.len() as u64, || {
        body(values[i]);
        i += 1;
    })
}

fn notes(bytes_per_million: u64) -> String {
    format!(
        "每百万行 {bytes_per_million} 字节。short64_ns 是 64 行小索引上单次 line_span，不是 64 字节扫描。short4k_ns 是 4096 行 spans 摊到每行的纳秒：行索引没有自然的 4KiB 字节输入，按任务书这样填。line_at_offset 用二分（Chunked 先二分块基址再二分块内前缀），不是按平均行长做线性估算。未做汇编。"
    )
}

fn push_sample(
    out: &mut Vec<Sample>,
    operator: &str,
    candidate: &str,
    input_bytes: u64,
    input_lines: u64,
    iters: u64,
    elapsed_ns: u128,
    index_bytes: u64,
    alloc_bytes: u64,
    short64_ns: f64,
    short4k_ns: f64,
    note: &str,
) {
    let mut sample = sample_from_elapsed(
        operator,
        candidate,
        input_bytes,
        input_lines,
        iters,
        elapsed_ns,
        "scalar",
        note,
    );
    sample.index_bytes = Some(index_bytes);
    sample.alloc_bytes = Some(alloc_bytes);
    sample.short64_ns = Some(short64_ns);
    sample.short4k_ns = Some(short4k_ns);
    out.push(sample);
}

fn measure<T, F>(
    out: &mut Vec<Sample>,
    candidate: &str,
    lines: &[LineSpan],
    stream_end: u64,
    idx: &T,
    queries: &Queries,
    short_lines: &[LineSpan],
    mut rebuild: F,
) where
    T: LineIndex,
    F: FnMut(&[LineSpan]) -> T,
{
    let index_bytes = idx.index_bytes();
    let per_million = index_bytes.saturating_mul(1_000_000) / lines.len() as u64;
    let note = notes(per_million);

    let mut acc = 0u64;
    let build_elapsed = time_ns(1, 3, || {
        let built = rebuild(black_box(lines));
        acc = acc.wrapping_add(black_box(built.index_bytes()));
        acc = acc.wrapping_add(black_box(built.line_count()));
        let probe = built
            .line_span(black_box(lines.len() as u64 / 2))
            .unwrap();
        acc = acc.wrapping_add(black_box(probe.content.start));
        black_box(built);
    });
    black_box(acc);

    let mut acc = 0u64;
    let span_elapsed = time_over(&queries.lines, |q| {
        let span = idx.line_span(black_box(q)).unwrap();
        acc = acc.wrapping_add(black_box(span.content.start));
        acc = acc.wrapping_add(black_box(u64::from(span.terminator_len)));
    });
    black_box(acc);

    let mut acc = 0u64;
    let at_elapsed = time_over(&queries.offsets, |off| {
        let line = idx.line_at_offset(black_box(off)).unwrap();
        acc = acc.wrapping_add(black_box(line));
    });
    black_box(acc);

    let mut out_buf = Vec::with_capacity(BULK as usize);
    let mut acc = 0u64;
    let bulk_elapsed = time_over(&queries.windows, |start| {
        out_buf.clear();
        idx.spans(black_box(start), black_box(start + BULK), &mut out_buf)
            .unwrap();
        acc = acc.wrapping_add(black_box(out_buf.last().unwrap().content.end));
    });
    black_box(acc);

    let short = rebuild(short_lines);
    let mut short_q = Vec::with_capacity(65_536);
    let mut rng = XorShift64::new(SEED_BENCH ^ 0x51);
    for _ in 0..65_536 {
        short_q.push(u64::from(rng.gen(SHORT_LINES as u32)));
    }
    let mut acc = 0u64;
    let short_iters = short_q.len() as u64;
    let short_elapsed = time_over(&short_q, |q| {
        let span = short.line_span(black_box(q)).unwrap();
        acc = acc.wrapping_add(black_box(span.content.end));
    });
    black_box(acc);
    let short64_ns = latency_ns(short_elapsed, short_iters);
    let short4k_ns = latency_ns(bulk_elapsed, BULK_ITERS) / BULK as f64;

    push_sample(
        out,
        "index_build",
        candidate,
        stream_end,
        lines.len() as u64,
        3,
        build_elapsed,
        index_bytes,
        index_bytes,
        short64_ns,
        short4k_ns,
        &note,
    );
    push_sample(
        out,
        "index_line_span",
        candidate,
        0,
        lines.len() as u64,
        LOOKUPS,
        span_elapsed,
        index_bytes,
        0,
        short64_ns,
        short4k_ns,
        &note,
    );
    push_sample(
        out,
        "index_line_at_offset",
        candidate,
        0,
        lines.len() as u64,
        LOOKUPS,
        at_elapsed,
        index_bytes,
        0,
        short64_ns,
        short4k_ns,
        &note,
    );
    push_sample(
        out,
        "index_spans_4096",
        candidate,
        0,
        BULK,
        BULK_ITERS,
        bulk_elapsed,
        index_bytes,
        0,
        short64_ns,
        short4k_ns,
        &note,
    );

    eprintln!(
        "{candidate}: bytes/M={per_million} build_ns={:.1} line_span_ns={:.1} line_at_offset_ns={:.1} spans4096_ns={:.1} short64_ns={short64_ns:.1} short4k_ns={short4k_ns:.3}",
        latency_ns(build_elapsed, 3),
        latency_ns(span_elapsed, LOOKUPS),
        latency_ns(at_elapsed, LOOKUPS),
        latency_ns(bulk_elapsed, BULK_ITERS),
    );
}

fn main() {
    let (lines, stream_end) = synth(LINES, SEED_BENCH);
    let (short_lines, _) = synth(SHORT_LINES, SEED_BENCH);
    let aos = AosIndex::build(&lines).unwrap();
    let soa = SoaIndex::build(&lines).unwrap();
    let chunked = ChunkedIndex::build(&lines).unwrap();
    smoke(&lines, &aos);
    smoke(&lines, &soa);
    smoke(&lines, &chunked);
    let queries = queries(&lines, SEED_BENCH);

    let mut samples = Vec::new();
    measure(
        &mut samples,
        "aos",
        &lines,
        stream_end,
        &aos,
        &queries,
        &short_lines,
        |src| AosIndex::build(src).unwrap(),
    );
    measure(
        &mut samples,
        "soa",
        &lines,
        stream_end,
        &soa,
        &queries,
        &short_lines,
        |src| SoaIndex::build(src).unwrap(),
    );
    measure(
        &mut samples,
        "chunked",
        &lines,
        stream_end,
        &chunked,
        &queries,
        &short_lines,
        |src| ChunkedIndex::build(src).unwrap(),
    );

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).unwrap();
    eprintln!("wrote {}", path.display());
}
