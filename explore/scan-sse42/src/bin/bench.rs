//! 同一块 `SEED_BENCH` 数据上测 scalar、pcmpestri、AVX2。串行，不计线程池。

use std::hint::black_box;
use std::path::PathBuf;

use logbat_types::{
    append_threadtime, sample_from_elapsed, time_ns, write_report, ByteOffset, LineSpan, Machine,
    Newline, Sample, ScanState, SEED_BENCH,
};
use logbat_scan_sse42::{scan_avx2_intrin, scan_scalar, scan_sse42};

const MIB8: usize = 8 * 1024 * 1024;
const K4: usize = 4 * 1024;

fn main() {
    assert!(
        std::arch::is_x86_feature_detected!("sse4.2"),
        "本机应有 SSE4.2，否则测到的是标量回退"
    );
    assert!(
        std::arch::is_x86_feature_detected!("avx2"),
        "本机应有 AVX2，否则测到的是标量回退"
    );
    let data = bench_bytes();
    assert_eq!(data.len(), MIB8);
    verify_release(&data);

    let allowed = cpus_allowed();
    let mut samples = Vec::new();
    measure("scalar", "scalar", scan_scalar, &data, &allowed, &mut samples);
    measure(
        "sse42",
        "sse4.2",
        scan_sse42,
        &data,
        &allowed,
        &mut samples,
    );
    measure(
        "avx2-intrin",
        "avx2",
        scan_avx2_intrin,
        &data,
        &allowed,
        &mut samples,
    );

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).expect("write results.json");
    eprintln!("wrote {}", path.display());
    for s in &samples {
        if s.input_bytes == MIB8 as u64 {
            eprintln!(
                "8MiB {:<12} {:.1} MiB/s  latency {:.1} ns  lines {}",
                s.candidate,
                s.throughput_mib_s.unwrap_or(0.0),
                s.latency_ns,
                s.input_lines
            );
        }
    }
}

fn bench_bytes() -> Vec<u8> {
    let mut v = Vec::new();
    // 一次生成，保证字节流就是 SEED_BENCH 的 Mixed threadtime，而不是把同一段重复拼起来。
    append_threadtime(&mut v, 160_000, SEED_BENCH, 0, Newline::Mixed);
    assert!(
        v.len() >= MIB8,
        "generator produced {} bytes, need {MIB8}",
        v.len()
    );
    v.truncate(MIB8);
    v
}

fn verify_release(data: &[u8]) {
    let full_s = collect(scan_scalar, 0, data, ScanState::default(), true);
    let full_e = collect(scan_sse42, 0, data, ScanState::default(), true);
    let full_a = collect(scan_avx2_intrin, 0, data, ScanState::default(), true);
    assert_spans("full sse42", &full_s.0, &full_e.0);
    assert_spans("full avx2", &full_s.0, &full_a.0);
    assert_eq!(full_s.1, full_e.1);
    assert_eq!(full_s.1, full_a.1);
    for chunk in [1usize, 15, 16, 17, 31, 32, 33, 4096] {
        let limit = if chunk == 1 { 64 * 1024 } else { data.len() };
        let buf = &data[..limit];
        let expect = collect(scan_scalar, 0, buf, ScanState::default(), true);
        let got_e = collect_chunked(scan_sse42, buf, chunk);
        let got_a = collect_chunked(scan_avx2_intrin, buf, chunk);
        assert_spans(&format!("chunk {chunk} sse42"), &expect.0, &got_e.0);
        assert_spans(&format!("chunk {chunk} avx2"), &expect.0, &got_a.0);
        assert_eq!(expect.1, got_e.1, "chunk {chunk} sse42 state");
        assert_eq!(expect.1, got_a.1, "chunk {chunk} avx2 state");
    }
}

fn collect(
    f: fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState,
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
) -> (Vec<LineSpan>, ScanState) {
    let mut out = Vec::new();
    let st = f(base, buf, state, eof, &mut out);
    (out, st)
}

fn collect_chunked(
    f: fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState,
    buf: &[u8],
    chunk: usize,
) -> (Vec<LineSpan>, ScanState) {
    let mut out = Vec::new();
    let mut st = ScanState::default();
    let mut off = 0usize;
    while off < buf.len() {
        let n = (buf.len() - off).min(chunk);
        let eof = off + n == buf.len();
        st = f(off as u64, &buf[off..off + n], st, eof, &mut out);
        off += n;
    }
    (out, st)
}

fn assert_spans(tag: &str, expect: &[LineSpan], got: &[LineSpan]) {
    assert_eq!(expect.len(), got.len(), "{tag} line count");
    for (i, (a, b)) in expect.iter().zip(got).enumerate() {
        assert_eq!(a, b, "{tag} line {i}");
    }
}

fn measure<F>(candidate: &str, dispatch: &str, f: F, data: &[u8], allowed: &str, out: &mut Vec<Sample>)
where
    F: Fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState,
{
    let buf64 = &data[..64];
    let buf4k = &data[..K4];
    let (lines8, iters8, elapsed8, alloc8) = time_scan(&f, data, 200_000_000);
    let (_, iters4, elapsed4, _) = time_scan(&f, buf4k, 80_000_000);
    let (_, iters64, elapsed64, _) = time_scan(&f, buf64, 50_000_000);
    let notes = format!(
        "SEED_BENCH Mixed threadtime, exact {MIB8} bytes, 4KiB and 64B are prefixes of that buffer. \
         pcmpestri Equal Any explicit length vs vpcmpeqb+vpmovmskb; no AVX-512; no skipped lines. \
         {allowed}"
    );
    let mut big = sample_from_elapsed(
        "scan",
        candidate,
        data.len() as u64,
        lines8,
        iters8,
        elapsed8,
        dispatch,
        &notes,
    );
    big.short64_ns = Some(elapsed64 as f64 / iters64 as f64);
    big.short4k_ns = Some(elapsed4 as f64 / iters4 as f64);
    big.alloc_bytes = Some(alloc8);
    let mut mid = sample_from_elapsed(
        "scan",
        candidate,
        buf4k.len() as u64,
        count_lines(&f, buf4k),
        iters4,
        elapsed4,
        dispatch,
        &notes,
    );
    mid.short64_ns = big.short64_ns;
    mid.short4k_ns = big.short4k_ns;
    mid.alloc_bytes = Some(0);
    out.push(big);
    out.push(mid);
}

fn count_lines<F>(f: &F, buf: &[u8]) -> u64
where
    F: Fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState,
{
    let mut lines = Vec::new();
    let st = f(0, buf, ScanState::default(), true, &mut lines);
    black_box(st);
    lines.len() as u64
}

/// 热身之后把迭代加倍，直到墙钟超过 `min_ns`。返回的是最后一轮的 iters 和 elapsed，不含热身。
fn time_scan<F>(f: &F, buf: &[u8], min_ns: u128) -> (u64, u64, u128, u64)
where
    F: Fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState,
{
    let mut out = Vec::new();
    let st = f(0, buf, ScanState::default(), true, &mut out);
    black_box(st);
    let lines = out.len() as u64;
    let cap = out.capacity();
    let mut iters = 1u64;
    loop {
        let elapsed = time_ns(0, iters, || {
            out.clear();
            let st = f(
                black_box(0),
                black_box(buf),
                ScanState::default(),
                black_box(true),
                black_box(&mut out),
            );
            black_box(st);
            if let Some(span) = out.first().copied() {
                black_box(span);
            }
        });
        if elapsed >= min_ns || iters >= 4_000_000 {
            break;
        }
        iters = iters.saturating_mul(2);
    }
    // 正式计时前再热身一轮同样的 iters，避免最后一次加倍刚好碰上冷路径。
    let elapsed = time_ns(1, iters, || {
        out.clear();
        let st = f(
            black_box(0),
            black_box(buf),
            ScanState::default(),
            black_box(true),
            black_box(&mut out),
        );
        black_box(st);
        if let Some(span) = out.first().copied() {
            black_box(span);
        }
    });
    let alloc = out.capacity().saturating_sub(cap) * std::mem::size_of::<LineSpan>();
    assert!(elapsed > 0, "timer returned 0");
    (lines, iters, elapsed, alloc as u64)
}

fn cpus_allowed() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Cpus_allowed_list"))
                .map(|l| l.to_string())
        })
        .unwrap_or_else(|| "Cpus_allowed_list: unknown".to_string())
}
