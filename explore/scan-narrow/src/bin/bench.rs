//! 8MiB，3 轮。每轮热身 2 次、计时 10 次。只比 `scan_narrow` 和主线 `scan_avx2`（经 `scan_wide`）。

use std::hint::black_box;
use std::path::PathBuf;

use logbat_scan_narrow::{scan_narrow, scan_wide};
use logbat_types::{
    append_threadtime, sample_from_elapsed, time_ns, write_report, ByteOffset, LineSpan, Machine,
    Newline, ScanState, SEED_BENCH,
};

const MIB8: usize = 8 * 1024 * 1024;
const ROUNDS: usize = 3;
const WARMUP: u64 = 2;
const ITERS: u64 = 10;

type Scan = fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState;

fn main() {
    assert!(
        std::arch::is_x86_feature_detected!("avx2"),
        "本机应有 AVX2，否则测到的是标量回退"
    );
    let data = bench_bytes();
    assert_eq!(data.len(), MIB8);
    let lines = verify(&data);

    let allowed = cpus_allowed();
    // 页面、输出容量、紧凑表都先准备好。这不计入 3 轮的热身。
    let mut out = Vec::new();
    let _ = scan_wide(0, &data, ScanState::default(), true, &mut out);
    out.clear();
    let _ = scan_narrow(0, &data, ScanState::default(), true, &mut out);
    assert_eq!(out.len() as u64, lines);
    out.reserve(lines as usize);

    let mut samples = Vec::new();
    let mut wide_mib = Vec::new();
    let mut narrow_mib = Vec::new();

    for round in 0..ROUNDS {
        // 轮换谁先跑，避免 narrow 总吃到 wide 刚暖好的缓存。
        let order: [(&str, Scan); 2] = match round % 2 {
            0 => [
                ("wide", scan_wide as Scan),
                ("narrow", scan_narrow as Scan),
            ],
            _ => [
                ("narrow", scan_narrow as Scan),
                ("wide", scan_wide as Scan),
            ],
        };
        for (name, f) in order {
            let elapsed = time_one(f, &data, &mut out);
            let notes = format!(
                "round {round} of {ROUNDS}; warmup {WARMUP}; iters {ITERS}; order {name} in this round; \
                 SEED_BENCH Mixed threadtime truncated to {MIB8} bytes; \
                 empty lines kept; no AVX-512; {allowed}"
            );
            let sample = sample_from_elapsed(
                "scan",
                name,
                MIB8 as u64,
                lines,
                ITERS,
                elapsed,
                "avx2",
                &notes,
            );
            let mib = sample.throughput_mib_s.unwrap();
            match name {
                "wide" => wide_mib.push(mib),
                "narrow" => narrow_mib.push(mib),
                _ => unreachable!(),
            }
            eprintln!("round {round} {name:<8} {mib:.1} MiB/s  elapsed {elapsed} ns");
            samples.push(sample);
        }
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).expect("write results.json");
    eprintln!("wrote {}", path.display());
    summarize(&wide_mib, &narrow_mib);
}

fn bench_bytes() -> Vec<u8> {
    let mut v = Vec::new();
    append_threadtime(&mut v, 160_000, SEED_BENCH, 0, Newline::Mixed);
    assert!(
        v.len() >= MIB8,
        "generator produced {} bytes, need {MIB8}",
        v.len()
    );
    v.truncate(MIB8);
    v
}

fn verify(data: &[u8]) -> u64 {
    let (expect, st) = collect(logbat_scan::scan_scalar, 0, data, ScanState::default(), true);
    let (wide, st_w) = collect(scan_wide, 0, data, ScanState::default(), true);
    let (narrow, st_n) = collect(scan_narrow, 0, data, ScanState::default(), true);
    assert_eq!(wide, expect, "wide != scalar on 8MiB");
    assert_eq!(narrow, expect, "narrow != scalar on 8MiB");
    assert_eq!(st_w, st);
    assert_eq!(st_n, st);
    let empties = |lines: &[LineSpan]| lines.iter().filter(|l| l.content.is_empty()).count();
    assert_eq!(empties(&narrow), empties(&expect), "narrow dropped empty lines");
    eprintln!(
        "verify lines {} empty {}",
        expect.len(),
        empties(&expect)
    );
    let chunked = collect_chunked(scan_narrow, data, 100);
    assert_eq!(chunked.0, expect, "narrow chunked != scalar");
    assert_eq!(chunked.1, st, "narrow chunked state");
    expect.len() as u64
}

fn collect(
    f: Scan,
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
) -> (Vec<LineSpan>, ScanState) {
    let mut out = Vec::new();
    let st = f(base, buf, state, eof, &mut out);
    (out, st)
}

fn collect_chunked(f: Scan, buf: &[u8], chunk: usize) -> (Vec<LineSpan>, ScanState) {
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

fn time_one(f: Scan, buf: &[u8], out: &mut Vec<LineSpan>) -> u128 {
    time_ns(WARMUP, ITERS, || {
        out.clear();
        let st = f(
            black_box(0),
            black_box(buf),
            ScanState::default(),
            black_box(true),
            black_box(&mut *out),
        );
        black_box(st);
        black_box(out.len());
        if let Some(span) = out.first().copied() {
            black_box(span);
        }
        if let Some(span) = out.last().copied() {
            black_box(span);
        }
    })
}

fn median(xs: &[f64]) -> f64 {
    let mut v = xs.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn summarize(wide: &[f64], narrow: &[f64]) {
    let med_w = median(wide);
    let med_n = median(narrow);
    let all_faster = narrow.iter().zip(wide).all(|(n, w)| n > w);
    let pct = (med_n - med_w) / med_w * 100.0;
    eprintln!(
        "median wide {med_w:.1}  narrow {med_n:.1}  narrow vs wide {pct:+.2}%"
    );
    eprintln!("all 3 rounds narrow faster than wide: {all_faster}");
    if all_faster && med_n >= med_w * 1.03 {
        eprintln!("decision: narrow clears the 3% bar");
    } else {
        eprintln!("decision: 不改主线");
    }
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
