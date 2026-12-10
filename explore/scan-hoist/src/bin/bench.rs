//! 8MiB，3 轮。每轮热身 2 次、计时 10 次。只比 inside、hoisted 和主线 `scan_avx2`。

use std::hint::black_box;
use std::path::PathBuf;

use logbat_scan::scan_avx2;
use logbat_scan_hoist::{scan_broadcast_hoisted, scan_broadcast_inside};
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
    // 页面和输出容量先准备好。这不计入 3 轮的热身。
    let mut out = Vec::new();
    let _ = scan_avx2(0, &data, ScanState::default(), true, &mut out);
    assert_eq!(out.len() as u64, lines);
    out.reserve(lines as usize);

    let mut samples = Vec::new();
    let mut inside_mib = Vec::new();
    let mut hoist_mib = Vec::new();
    let mut main_mib = Vec::new();

    for round in 0..ROUNDS {
        // 轮换谁先跑，避免 hoisted 总吃到 inside 刚暖好的缓存。
        let order: [(&str, Scan); 3] = match round {
            0 => [
                ("broadcast-inside", scan_broadcast_inside as Scan),
                ("broadcast-hoisted", scan_broadcast_hoisted as Scan),
                ("mainline-avx2", scan_avx2 as Scan),
            ],
            1 => [
                ("broadcast-hoisted", scan_broadcast_hoisted as Scan),
                ("broadcast-inside", scan_broadcast_inside as Scan),
                ("mainline-avx2", scan_avx2 as Scan),
            ],
            _ => [
                ("mainline-avx2", scan_avx2 as Scan),
                ("broadcast-inside", scan_broadcast_inside as Scan),
                ("broadcast-hoisted", scan_broadcast_hoisted as Scan),
            ],
        };
        for (name, f) in order {
            let elapsed = time_one(f, &data, &mut out);
            let notes = format!(
                "round {round} of {ROUNDS}; warmup {WARMUP}; iters {ITERS}; \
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
                "broadcast-inside" => inside_mib.push(mib),
                "broadcast-hoisted" => hoist_mib.push(mib),
                "mainline-avx2" => main_mib.push(mib),
                _ => unreachable!(),
            }
            eprintln!(
                "round {round} {name:<20} {mib:.1} MiB/s  elapsed {elapsed} ns"
            );
            samples.push(sample);
        }
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).expect("write results.json");
    eprintln!("wrote {}", path.display());
    summarize(&inside_mib, &hoist_mib, &main_mib);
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
    let (expect, st) = collect(scan_avx2, 0, data, ScanState::default(), true);
    let (inside, st_i) = collect(scan_broadcast_inside, 0, data, ScanState::default(), true);
    let (hoist, st_h) = collect(scan_broadcast_hoisted, 0, data, ScanState::default(), true);
    assert_eq!(inside, expect, "inside != mainline on 8MiB");
    assert_eq!(hoist, expect, "hoisted != mainline on 8MiB");
    assert_eq!(st_i, st);
    assert_eq!(st_h, st);
    let scalar = collect(logbat_scan::scan_scalar, 0, data, ScanState::default(), true);
    assert_eq!(scalar.0, expect, "mainline != scalar on 8MiB");
    // 分块再对一次，块长不是 128 的倍数，空行不能被吃掉。
    let chunked = collect_chunked(scan_broadcast_hoisted, data, 100);
    assert_eq!(chunked.0, expect, "hoisted chunked != mainline");
    let chunked_i = collect_chunked(scan_broadcast_inside, data, 100);
    assert_eq!(chunked_i.0, expect, "inside chunked != mainline");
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

fn summarize(inside: &[f64], hoist: &[f64], mainline: &[f64]) {
    let med_i = median(inside);
    let med_h = median(hoist);
    let med_m = median(mainline);
    let all_faster = hoist.iter().zip(inside).all(|(h, i)| h > i);
    let pct = (med_h - med_i) / med_i * 100.0;
    eprintln!(
        "median inside {med_i:.1}  hoisted {med_h:.1}  mainline {med_m:.1}  hoist vs inside {pct:+.2}%"
    );
    eprintln!("all 3 rounds hoisted faster than inside: {all_faster}");
    if all_faster && med_h >= med_i * 1.03 {
        eprintln!("decision: hoist clears the 3% bar");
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
