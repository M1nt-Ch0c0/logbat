use std::hint::black_box;
use std::path::PathBuf;

use logbat_types::{
    append_threadtime, sample_from_elapsed, time_ns, write_report, Machine, Newline, Sample,
    ScanFn, ScanState, SEED_BENCH,
};
use logbat_scan::{
    scan_avx2, scan_dispatch, scan_dispatch_detect_every_call, scan_memchr, scan_scalar,
};

struct Cand {
    name: &'static str,
    dispatch: &'static str,
    f: ScanFn,
}

fn generate(min_len: usize) -> Vec<u8> {
    let mut probe = Vec::new();
    append_threadtime(&mut probe, 1000, SEED_BENCH, 0, Newline::Mixed);
    let avg = (probe.len() / 1000).max(1);
    let lines = (min_len / avg + 2) as u32;
    let mut data = Vec::new();
    append_threadtime(&mut data, lines, SEED_BENCH, 0, Newline::Mixed);
    assert!(
        data.len() >= min_len,
        "generated {} bytes, need {min_len}",
        data.len()
    );
    data
}

fn count_lines(buf: &[u8]) -> u64 {
    let mut out = Vec::new();
    scan_scalar(0, buf, ScanState::default(), true, &mut out);
    out.len() as u64
}

fn check_agree(buf: &[u8], cands: &[Cand]) {
    let mut expect = Vec::new();
    let st = scan_scalar(0, buf, ScanState::default(), true, &mut expect);
    for c in cands.iter().skip(1) {
        let mut got = Vec::new();
        let gst = (c.f)(0, buf, ScanState::default(), true, &mut got);
        assert_eq!(got, expect, "{}", c.name);
        assert_eq!(gst, st, "{}", c.name);
    }
}

struct Timed {
    elapsed_ns: u128,
    lines: u64,
    alloc_bytes: u64,
}

fn time_scan(f: ScanFn, buf: &[u8], warmup: u64, iters: u64) -> Timed {
    let mut out = Vec::new();
    let st = f(0, buf, ScanState::default(), true, &mut out);
    let lines = out.len() as u64;
    let alloc_bytes = (out.capacity() * std::mem::size_of::<logbat_types::LineSpan>()) as u64;
    black_box(st);
    out.clear();
    let elapsed_ns = time_ns(warmup, iters, || {
        out.clear();
        let st = f(0, black_box(buf), ScanState::default(), true, &mut out);
        black_box(st);
        black_box(out.as_ptr());
        black_box(out.len());
    });
    Timed {
        elapsed_ns,
        lines,
        alloc_bytes,
    }
}

fn main() {
    let cands = [
        Cand {
            name: "scalar",
            dispatch: "scalar",
            f: scan_scalar,
        },
        Cand {
            name: "memchr",
            dispatch: "memchr",
            f: scan_memchr,
        },
        Cand {
            name: "avx2",
            dispatch: "avx2",
            f: scan_avx2,
        },
        Cand {
            name: "dispatch",
            dispatch: "detect-once",
            f: scan_dispatch,
        },
        Cand {
            name: "detect-every-call",
            dispatch: "detect-every-call",
            f: scan_dispatch_detect_every_call,
        },
    ];

    let mib = 1024 * 1024;
    eprintln!("generating SEED_BENCH input...");
    let data = generate(64 * mib);
    let s64 = &data[..64];
    let s4k = &data[..4096];
    let s8 = &data[..8 * mib];
    let s64m = &data[..64 * mib];
    let avg = s8.len() as f64 / count_lines(s8) as f64;
    eprintln!(
        "input {} bytes, 8MiB avg line {avg:.1} B, avx2 detected check lives inside scan_avx2",
        data.len()
    );

    eprintln!("checking candidates agree on 64MiB...");
    check_agree(s64m, &cands);

    let mut samples: Vec<Sample> = Vec::new();
    let mut short64 = Vec::new();
    let mut short4k = Vec::new();
    for c in &cands {
        let t64 = time_scan(c.f, s64, 1_000, 200_000);
        let t4k = time_scan(c.f, s4k, 200, 20_000);
        let lat64 = t64.elapsed_ns as f64 / 200_000.0;
        let lat4k = t4k.elapsed_ns as f64 / 20_000.0;
        eprintln!(
            "{:<20} short64 {lat64:.1} ns   short4k {lat4k:.1} ns",
            c.name
        );
        short64.push((lat64, t64));
        short4k.push((lat4k, t4k));
    }

    let notes = format!(
        "SEED_BENCH Newline::Mixed；8MiB 平均行长 {avg:.1} B。alloc_bytes 是该规模从空 Vec 调用一次后的容量字节，计时复用该容量。8MiB 取 3 轮（每轮热身 3 次、计时 20 次）的中位耗时。64MiB 热身 1 次、计时 3 次。detect-every-call 的计时包含 is_x86_feature_detected(avx2)。"
    );

    for (i, c) in cands.iter().enumerate() {
        for (bytes, buf, warmup, iters, short_pair) in [
            (64u64, s64, 1_000u64, 200_000u64, Some(&short64[i])),
            (4096, s4k, 200, 20_000, Some(&short4k[i])),
        ] {
            let (lat, timed) = short_pair.unwrap();
            let _ = lat;
            let mut s = sample_from_elapsed(
                "scan",
                c.name,
                bytes,
                timed.lines,
                iters,
                timed.elapsed_ns,
                c.dispatch,
                &notes,
            );
            s.short64_ns = Some(short64[i].0);
            s.short4k_ns = Some(short4k[i].0);
            s.alloc_bytes = Some(timed.alloc_bytes);
            let _ = (buf, warmup);
            samples.push(s);
        }
    }

    for (i, c) in cands.iter().enumerate() {
        eprintln!("timing {:>20} 8MiB...", c.name);
        let mut rounds = [0u128; 3];
        let mut t = time_scan(c.f, s8, 3, 20);
        rounds[0] = t.elapsed_ns;
        for round in 1..3 {
            t = time_scan(c.f, s8, 3, 20);
            rounds[round] = t.elapsed_ns;
        }
        rounds.sort_unstable();
        let elapsed = rounds[1];
        eprintln!(
            "  8MiB elapsed min/median/max {} / {} / {} ns",
            rounds[0], rounds[1], rounds[2]
        );
        let mut s = sample_from_elapsed(
            "scan",
            c.name,
            s8.len() as u64,
            t.lines,
            20,
            elapsed,
            c.dispatch,
            &notes,
        );
        s.short64_ns = Some(short64[i].0);
        s.short4k_ns = Some(short4k[i].0);
        s.alloc_bytes = Some(t.alloc_bytes);
        if let Some(tp) = s.throughput_mib_s {
            eprintln!("  8MiB {tp:.1} MiB/s");
        }
        samples.push(s);
    }

    for (i, c) in cands.iter().enumerate() {
        eprintln!("timing {:>20} 64MiB (warmup 1, iters 3)...", c.name);
        let t = time_scan(c.f, s64m, 1, 3);
        let mut s = sample_from_elapsed(
            "scan",
            c.name,
            s64m.len() as u64,
            t.lines,
            3,
            t.elapsed_ns,
            c.dispatch,
            &notes,
        );
        s.short64_ns = Some(short64[i].0);
        s.short4k_ns = Some(short4k[i].0);
        s.alloc_bytes = Some(t.alloc_bytes);
        if let Some(tp) = s.throughput_mib_s {
            eprintln!("  64MiB {tp:.1} MiB/s");
        }
        samples.push(s);
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    let machine = Machine::current();
    write_report(&path, &machine, &samples).expect("write results.json");
    eprintln!("wrote {}", path.display());
}
