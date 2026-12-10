//! threadtime 解析基准。计时区间只包解析调用；输入缓冲在计时前生成。

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use logbat_parse::{parse_baseline, parse_chosen, parse_swar, parse_table};
use logbat_types::{
    append_threadtime, sample_from_elapsed, time_ns, write_report, ByteOffset, Machine, Newline,
    ParsedLine, Sample, SEED_BENCH,
};

static ALLOCATED: AtomicU64 = AtomicU64::new(0);

struct Counter;

unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            ALLOCATED.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc_zeroed(layout);
        if !ptr.is_null() {
            ALLOCATED.fetch_add(layout.size() as u64, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = System.realloc(ptr, layout, new_size);
        if !new_ptr.is_null() {
            ALLOCATED.fetch_add(new_size as u64, Ordering::Relaxed);
        }
        new_ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static GLOBAL: Counter = Counter;

fn main() {
    let (buf, lines) = generate(64 * 1024 * 1024);
    let one = take(&lines, 1);
    let four_k = take(&lines, 4 * 1024);
    let eight = take(&lines, 8 * 1024 * 1024);
    let sixty = take(&lines, 64 * 1024 * 1024);
    eprintln!(
        "lines: one={}B n={} | 4k={}B n={} | 8MiB={}B n={} | 64MiB={}B n={}",
        one.1, one.0, four_k.1, four_k.0, eight.1, eight.0, sixty.1, sixty.0
    );

    agree(&buf, &lines, eight.0);

    let mut samples = Vec::new();
    bench_candidate(
        &mut samples,
        &buf,
        &lines,
        one,
        four_k,
        eight,
        sixty,
        "baseline",
        "scalar",
        parse_baseline,
    );
    bench_candidate(
        &mut samples,
        &buf,
        &lines,
        one,
        four_k,
        eight,
        sixty,
        "table",
        "class-table",
        parse_table,
    );
    bench_candidate(
        &mut samples,
        &buf,
        &lines,
        one,
        four_k,
        eight,
        sixty,
        "swar",
        "swar",
        parse_swar,
    );
    bench_candidate(
        &mut samples,
        &buf,
        &lines,
        one,
        four_k,
        eight,
        sixty,
        "chosen",
        "swar",
        parse_chosen,
    );

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).expect("write results");
    eprintln!("wrote {}", path.display());
}

fn row(
    candidate: &str,
    dispatch: &str,
    bytes: usize,
    nlines: usize,
    iters: u64,
    elapsed: u128,
    short64_ns: f64,
    short4k_ns: f64,
    alloc: u64,
    note: &str,
) -> Sample {
    let mut s = sample_from_elapsed(
        "parse",
        candidate,
        bytes as u64,
        nlines as u64,
        iters,
        elapsed,
        dispatch,
        "",
    );
    let per_line = if nlines == 0 {
        0.0
    } else {
        s.latency_ns / nlines as f64
    };
    s.short64_ns = Some(short64_ns);
    s.short4k_ns = Some(short4k_ns);
    s.alloc_bytes = Some(alloc);
    s.notes = format!(
        "per_line_ns={per_line:.3}; {note}; SEED_BENCH bad_every=0，已去掉 LF；input_bytes 只计行内容；alloc 只计解析调用新分配的字节，不含输入 Vec；行尾 CR 判坏行；消息按原始字节，不做 Unicode 处理"
    );
    s
}

fn per_call(elapsed: u128, iters: u64) -> f64 {
    elapsed as f64 / iters as f64
}

fn mib(bytes: usize, iters: u64, elapsed: u128) -> f64 {
    logbat_types::mib_per_s(bytes as u64, iters, elapsed).unwrap_or(0.0)
}

fn bench_candidate<F>(
    samples: &mut Vec<Sample>,
    buf: &[u8],
    lines: &[(usize, usize)],
    one: (usize, usize),
    four_k: (usize, usize),
    eight: (usize, usize),
    sixty: (usize, usize),
    name: &str,
    dispatch: &str,
    f: F,
) where
    F: Fn(ByteOffset, &[u8]) -> ParsedLine + Copy,
{
    let short64 = time_parse(buf, lines, one.0, 10_000, 1_000_000, f);
    let short4k = time_parse(buf, lines, four_k.0, 200, 20_000, f);
    let t8 = time_parse(buf, lines, eight.0, 3, 15, f);
    let t64 = time_parse(buf, lines, sixty.0, 1, 3, f);
    let alloc = alloc_of_parse(buf, lines, f);
    let short64_ns = per_call(short64, 1_000_000);
    let short4k_ns = per_call(short4k, 20_000);
    samples.push(row(
        name,
        dispatch,
        one.1,
        one.0,
        1_000_000,
        short64,
        short64_ns,
        short4k_ns,
        alloc,
        "约 64B 的单行",
    ));
    samples.push(row(
        name,
        dispatch,
        four_k.1,
        four_k.0,
        20_000,
        short4k,
        short64_ns,
        short4k_ns,
        alloc,
        "约 4KiB 行块",
    ));
    samples.push(row(
        name,
        dispatch,
        eight.1,
        eight.0,
        15,
        t8,
        short64_ns,
        short4k_ns,
        alloc,
        "约 8MiB，超过本机 L2",
    ));
    samples.push(row(
        name,
        dispatch,
        sixty.1,
        sixty.0,
        3,
        t64,
        short64_ns,
        short4k_ns,
        alloc,
        "约 64MiB，超过 L3；热身 1 次、计时 3 次",
    ));
    let per8 = per_call(t8, 15) / eight.0 as f64;
    eprintln!(
        "{name:8} 8MiB {:>8.1} MiB/s  per_line {per8:.2} ns  alloc {alloc}  short64 {short64_ns:.1} ns",
        mib(eight.1, 15, t8)
    );
}

fn time_parse<F>(
    buf: &[u8],
    lines: &[(usize, usize)],
    n: usize,
    warmup: u64,
    iters: u64,
    mut f: F,
) -> u128
where
    F: FnMut(ByteOffset, &[u8]) -> ParsedLine,
{
    time_ns(warmup, iters, || {
        let mut acc = 0u64;
        for &(s, e) in &lines[..n] {
            let parsed = f(black_box(s as u64), black_box(&buf[s..e]));
            acc = acc.wrapping_add(parsed.content.end);
            acc ^= parsed.tag.start;
            acc = acc.wrapping_add(parsed.pid.unwrap_or(0) as u64);
            black_box(parsed);
        }
        black_box(acc);
    })
}

fn alloc_of_parse<F>(buf: &[u8], lines: &[(usize, usize)], mut f: F) -> u64
where
    F: FnMut(ByteOffset, &[u8]) -> ParsedLine,
{
    let n = lines.len().min(4096);
    let before = ALLOCATED.load(Ordering::Relaxed);
    let mut acc = 0u64;
    for &(s, e) in &lines[..n] {
        let parsed = f(s as u64, &buf[s..e]);
        acc = acc.wrapping_add(parsed.content.end);
    }
    black_box(acc);
    ALLOCATED.load(Ordering::Relaxed).saturating_sub(before)
}

fn agree(buf: &[u8], lines: &[(usize, usize)], n: usize) {
    for (i, &(s, e)) in lines[..n].iter().enumerate() {
        let line = &buf[s..e];
        let base = s as u64;
        let a = parse_baseline(base, line);
        let b = parse_table(base, line);
        let c = parse_swar(base, line);
        let d = parse_chosen(base, line);
        assert_eq!(a, b, "table line {i}");
        assert_eq!(a, c, "swar line {i}");
        assert_eq!(a, d, "chosen line {i}");
    }
}

/// 返回 (行数, 内容字节数)，内容不含换行。
fn take(lines: &[(usize, usize)], target: usize) -> (usize, usize) {
    let mut n = 0usize;
    let mut bytes = 0usize;
    for &(s, e) in lines {
        bytes += e - s;
        n += 1;
        if bytes >= target {
            break;
        }
    }
    (n, bytes)
}

fn generate(target_content: usize) -> (Vec<u8>, Vec<(usize, usize)>) {
    let mut buf = Vec::new();
    let mut n = 1024u32;
    loop {
        buf.clear();
        append_threadtime(&mut buf, n, SEED_BENCH, 0, Newline::Lf);
        let lines = split(&buf);
        let content: usize = lines.iter().map(|(s, e)| e - s).sum();
        if content >= target_content {
            return (buf, lines);
        }
        n = n.saturating_mul(2);
    }
}

fn split(buf: &[u8]) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (i, &b) in buf.iter().enumerate() {
        if b == b'\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    assert_eq!(start, buf.len());
    lines
}
