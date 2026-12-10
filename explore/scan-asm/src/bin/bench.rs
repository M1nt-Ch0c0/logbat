//! 同一进程、同一缓冲，比较 scalar / intrin / asm / memchr。
//! 热路径不含 CPUID。检测成本单独一条 `detect-every-call`。

use logbat_types::{
    append_threadtime, sample_from_elapsed, time_ns, write_report, LineSpan, Machine, Newline,
    Sample, ScanState, SEED_BENCH,
};
use scan_asm::{
    avx2_detected_uncached, scan_avx2_asm_hot, scan_avx2_intrin_hot, scan_memchr, scan_scalar,
    simd_available,
};
use std::hint::black_box;
use std::path::PathBuf;

const MIB: usize = 1024 * 1024;

fn main() {
    assert!(
        simd_available(),
        "本机没有 AVX2+BMI1，热路径基准没有意义"
    );
    let mut full = Vec::new();
    append_threadtime(&mut full, 1_200_000, SEED_BENCH, 32, Newline::Mixed);
    assert!(
        full.len() >= 64 * MIB,
        "generator produced only {} bytes",
        full.len()
    );
    let buf64 = &full[..64 * MIB];
    let buf8 = &full[..8 * MIB];
    let buf4k = &full[..4 * 1024];
    let buf64b = &full[..64];

    let lines8 = count_lines(buf8);
    for (name, n) in [
        ("scalar", count_with_scalar(buf8)),
        ("intrin", count_hot_intrin(buf8)),
        ("asm", count_hot_asm(buf8)),
        ("memchr", count_memchr(buf8)),
    ] {
        assert_eq!(n, lines8, "{name} line count on 8MiB");
    }

    let mut samples = Vec::new();

    let s64 = median_runs("scalar 64B", 5, || time_scalar(buf64b, 2_000, 2_000_000));
    let s4k = median_runs("scalar 4KiB", 5, || time_scalar(buf4k, 500, 200_000));
    let s8 = median_runs("scalar 8MiB", 5, || time_scalar(buf8, 2, 80));
    push_scan(
        &mut samples,
        "scan_scalar",
        "scalar",
        buf8,
        lines8,
        80,
        s8,
        s64,
        s4k,
        "SEED_BENCH threadtime Mixed, bad_every=32. 8MiB is median of 5 rounds.",
    );
    push_sized(
        &mut samples,
        "scan_scalar",
        "scalar",
        4 * 1024,
        count_lines(buf4k),
        200_000,
        s4k,
        s64,
        s4k,
    );
    let elapsed64 = time_scalar(buf64, 1, 3);
    push_sized(
        &mut samples,
        "scan_scalar",
        "scalar",
        64 * MIB as u64,
        count_lines(buf64),
        3,
        elapsed64,
        s64,
        s4k,
    );

    let a64 = median_runs("intrin 64B", 5, || time_intrin(buf64b, 2_000, 2_000_000));
    let a4k = median_runs("intrin 4KiB", 5, || time_intrin(buf4k, 500, 200_000));
    let a8 = median_runs("intrin 8MiB", 5, || time_intrin(buf8, 2, 80));
    push_scan(
        &mut samples,
        "scan_avx2_intrin",
        "avx2-intrin",
        buf8,
        lines8,
        80,
        a8,
        a64,
        a4k,
        "vmovdqu+vpcmpeqb+vpmovmskb+tzcnt. CPUID outside the timed region. 8MiB median of 5.",
    );
    push_sized(
        &mut samples,
        "scan_avx2_intrin",
        "avx2-intrin",
        4 * 1024,
        count_lines(buf4k),
        200_000,
        a4k,
        a64,
        a4k,
    );
    let elapsed64 = time_intrin(buf64, 1, 3);
    push_sized(
        &mut samples,
        "scan_avx2_intrin",
        "avx2-intrin",
        64 * MIB as u64,
        count_lines(buf64),
        3,
        elapsed64,
        a64,
        a4k,
    );

    let m64 = median_runs("asm 64B", 5, || time_asm(buf64b, 2_000, 2_000_000));
    let m4k = median_runs("asm 4KiB", 5, || time_asm(buf4k, 500, 200_000));
    let m8 = median_runs("asm 8MiB", 5, || time_asm(buf8, 2, 80));
    push_scan(
        &mut samples,
        "scan_avx2_asm",
        "avx2-asm",
        buf8,
        lines8,
        80,
        m8,
        m64,
        m4k,
        "hand asm, Intel syntax. Hot loop uses rax/rcx/rdx/rsi/rdi/r8-r11 and ymm0-ymm1 only; rsi/rdi/r8 declared clobbered so Windows x64 saves them outside the block. CPUID outside timer. 8MiB median of 5.",
    );
    push_sized(
        &mut samples,
        "scan_avx2_asm",
        "avx2-asm",
        4 * 1024,
        count_lines(buf4k),
        200_000,
        m4k,
        m64,
        m4k,
    );
    let elapsed64 = time_asm(buf64, 1, 3);
    push_sized(
        &mut samples,
        "scan_avx2_asm",
        "avx2-asm",
        64 * MIB as u64,
        count_lines(buf64),
        3,
        elapsed64,
        m64,
        m4k,
    );

    let c64 = median_runs("memchr 64B", 5, || time_memchr(buf64b, 2_000, 2_000_000));
    let c4k = median_runs("memchr 4KiB", 5, || time_memchr(buf4k, 500, 200_000));
    let c8 = median_runs("memchr 8MiB", 5, || time_memchr(buf8, 2, 80));
    push_scan(
        &mut samples,
        "scan_memchr",
        "memchr",
        buf8,
        lines8,
        80,
        c8,
        c64,
        c4k,
        "memchr::memchr_iter for LF, CRLF still checked per contract. 8MiB median of 5.",
    );
    push_sized(
        &mut samples,
        "scan_memchr",
        "memchr",
        4 * 1024,
        count_lines(buf4k),
        200_000,
        c4k,
        c64,
        c4k,
    );
    let elapsed64 = time_memchr(buf64, 1, 3);
    push_sized(
        &mut samples,
        "scan_memchr",
        "memchr",
        64 * MIB as u64,
        count_lines(buf64),
        3,
        elapsed64,
        c64,
        c4k,
    );

    let detect_iters = 100_000u64;
    let detect_ns = time_ns(1_000, detect_iters, || {
        black_box(avx2_detected_uncached());
    });
    let mut detect = sample_from_elapsed(
        "scan",
        "detect-every-call",
        0,
        0,
        detect_iters,
        detect_ns,
        "detect-every-call",
        "uncached CPUID.1 + XGETBV + CPUID.7 every call. Not included in scan timings.",
    );
    detect.short64_ns = None;
    detect.short4k_ns = None;
    samples.push(detect);

    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("data");
    path.push("results.json");
    let machine = Machine::current();
    write_report(&path, &machine, &samples).expect("write results");

    println!("machine: {}", machine.cpu_brand);
    println!("8MiB lines: {lines8}");
    println!("wrote {}", path.display());
    for s in &samples {
        println!(
            "{:20} {:18} bytes={:>10} iters={:>8} thr={:>12} lat_ns={:.1}",
            s.candidate,
            s.dispatch,
            s.input_bytes,
            s.iters,
            s.throughput_mib_s
                .map(|v| format!("{v:.1}"))
                .unwrap_or_else(|| "null".into()),
            s.latency_ns,
        );
    }
}

fn count_lines(buf: &[u8]) -> u64 {
    let mut out = Vec::new();
    let _ = scan_scalar(0, buf, ScanState::default(), true, &mut out);
    out.len() as u64
}

fn count_with_scalar(buf: &[u8]) -> u64 {
    count_lines(buf)
}

fn count_hot_intrin(buf: &[u8]) -> u64 {
    let mut out = Vec::new();
    unsafe { scan_avx2_intrin_hot(0, buf, ScanState::default(), true, &mut out) };
    out.len() as u64
}

fn count_hot_asm(buf: &[u8]) -> u64 {
    let mut out = Vec::new();
    unsafe { scan_avx2_asm_hot(0, buf, ScanState::default(), true, &mut out) };
    out.len() as u64
}

fn count_memchr(buf: &[u8]) -> u64 {
    let mut out = Vec::new();
    let _ = scan_memchr(0, buf, ScanState::default(), true, &mut out);
    out.len() as u64
}

fn time_scalar(buf: &[u8], warmup: u64, iters: u64) -> u128 {
    let mut out = Vec::new();
    time_ns(warmup, iters, || {
        out.clear();
        let st = scan_scalar(
            black_box(0),
            black_box(buf),
            black_box(ScanState::default()),
            black_box(true),
            black_box(&mut out),
        );
        black_box(st);
        black_box(out.len());
    })
}

fn time_intrin(buf: &[u8], warmup: u64, iters: u64) -> u128 {
    let mut out = Vec::new();
    time_ns(warmup, iters, || {
        out.clear();
        let st = unsafe {
            scan_avx2_intrin_hot(
                black_box(0),
                black_box(buf),
                black_box(ScanState::default()),
                black_box(true),
                black_box(&mut out),
            )
        };
        black_box(st);
        black_box(out.len());
    })
}

fn time_asm(buf: &[u8], warmup: u64, iters: u64) -> u128 {
    let mut out = Vec::new();
    time_ns(warmup, iters, || {
        out.clear();
        let st = unsafe {
            scan_avx2_asm_hot(
                black_box(0),
                black_box(buf),
                black_box(ScanState::default()),
                black_box(true),
                black_box(&mut out),
            )
        };
        black_box(st);
        black_box(out.len());
    })
}

fn time_memchr(buf: &[u8], warmup: u64, iters: u64) -> u128 {
    let mut out = Vec::new();
    time_ns(warmup, iters, || {
        out.clear();
        let st = scan_memchr(
            black_box(0),
            black_box(buf),
            black_box(ScanState::default()),
            black_box(true),
            black_box(&mut out),
        );
        black_box(st);
        black_box(out.len());
    })
}

fn median_runs(label: &str, rounds: usize, mut f: impl FnMut() -> u128) -> u128 {
    let mut v = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        v.push(f());
    }
    println!("{label} ns {v:?}");
    v.sort_unstable();
    v[rounds / 2]
}

fn alloc_of(scan: impl FnOnce(&mut Vec<LineSpan>)) -> u64 {
    let mut out = Vec::new();
    scan(&mut out);
    (out.capacity() * std::mem::size_of::<LineSpan>()) as u64
}

fn push_scan(
    samples: &mut Vec<Sample>,
    candidate: &str,
    dispatch: &str,
    buf: &[u8],
    lines: u64,
    iters: u64,
    elapsed: u128,
    short64: u128,
    short4k: u128,
    notes: &str,
) {
    let short64_iters = 2_000_000u64;
    let short4k_iters = 200_000u64;
    let mut s = sample_from_elapsed(
        "scan",
        candidate,
        buf.len() as u64,
        lines,
        iters,
        elapsed,
        dispatch,
        notes,
    );
    s.short64_ns = Some(short64 as f64 / short64_iters as f64);
    s.short4k_ns = Some(short4k as f64 / short4k_iters as f64);
    s.alloc_bytes = Some(alloc_of(|out| match dispatch {
        "scalar" => {
            scan_scalar(0, buf, ScanState::default(), true, out);
        }
        "avx2-intrin" => unsafe {
            scan_avx2_intrin_hot(0, buf, ScanState::default(), true, out);
        },
        "avx2-asm" => unsafe {
            scan_avx2_asm_hot(0, buf, ScanState::default(), true, out);
        },
        "memchr" => {
            scan_memchr(0, buf, ScanState::default(), true, out);
        }
        _ => {}
    }));
    samples.push(s);
}

fn push_sized(
    samples: &mut Vec<Sample>,
    candidate: &str,
    dispatch: &str,
    bytes: u64,
    lines: u64,
    iters: u64,
    elapsed: u128,
    short64: u128,
    short4k: u128,
) {
    let short64_iters = 2_000_000u64;
    let short4k_iters = 200_000u64;
    let mut s = sample_from_elapsed(
        "scan",
        candidate,
        bytes,
        lines,
        iters,
        elapsed,
        dispatch,
        "same prefix of the 64MiB SEED_BENCH buffer",
    );
    s.short64_ns = Some(short64 as f64 / short64_iters as f64);
    s.short4k_ns = Some(short4k as f64 / short4k_iters as f64);
    samples.push(s);
}
