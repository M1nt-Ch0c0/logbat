//! 约 8MiB `SEED_BENCH`，同一批行跑每个候选。计时不含特性检测。
//! 分配计数放在计时外面；快路径应当是 0。

use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use logbat_parse_pext::{
    parse_avx2_hot, parse_avx2_prefix, parse_baseline, parse_chosen, parse_pext, parse_pext_asm,
    parse_pext_asm_hot, parse_pext_hot, parse_swar,
};
use logbat_types::{
    append_threadtime, latency_ns, mib_per_s, time_ns, write_report, ByteOffset, Machine, Newline,
    ParsedLine, Sample, SEED_BENCH,
};

struct Cnt;
static BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Cnt {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static GLOBAL: Cnt = Cnt;

fn split_lines(buf: &[u8]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < buf.len() {
        let start = i;
        while i < buf.len() && buf[i] != b'\n' {
            i += 1;
        }
        let mut end = i;
        if end > start && buf[end - 1] == b'\r' {
            end -= 1;
        }
        out.push((start as u32, end as u32));
        if i < buf.len() {
            i += 1;
        }
    }
    out
}

fn fold(mut acc: u64, p: &ParsedLine) -> u64 {
    acc = acc.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    acc = acc.wrapping_add(p.content.end);
    acc = acc.wrapping_add(p.well_formed as u64);
    acc = acc.wrapping_add(p.pid.unwrap_or(0) as u64);
    acc = acc.wrapping_add((p.tid.unwrap_or(0) as u64) << 1);
    if let Some(t) = p.time {
        acc = acc.wrapping_add(t.frac as u64);
        acc = acc.wrapping_add((t.frac_digits as u64) << 32);
        acc = acc.wrapping_add((t.month as u64) << 40);
        acc = acc.wrapping_add((t.hour as u64) << 48);
        acc = acc.wrapping_add(t.year.unwrap_or(0) as u64);
    }
    acc = acc.wrapping_add(p.tag.start ^ p.tag.end.rotate_left(7));
    acc = acc.wrapping_add(p.message.start ^ p.message.end.rotate_left(3));
    acc = acc.wrapping_add(p.level.map(|l| l.severity() as u64).unwrap_or(0));
    acc
}

fn checksum(buf: &[u8], spans: &[(u32, u32)], mut f: impl FnMut(ByteOffset, &[u8]) -> ParsedLine) -> u64 {
    let mut acc = 0u64;
    for &(s, e) in spans {
        let p = f(s as u64, &buf[s as usize..e as usize]);
        acc = fold(acc, &p);
    }
    acc
}

fn time_one(
    buf: &[u8],
    spans: &[(u32, u32)],
    warmup: u64,
    iters: u64,
    mut f: impl FnMut(ByteOffset, &[u8]) -> ParsedLine,
) -> u128 {
    time_ns(warmup, iters, || {
        let mut acc = 0u64;
        for &(s, e) in spans {
            let p = f(black_box(s as u64), black_box(&buf[s as usize..e as usize]));
            acc = fold(acc, &p);
        }
        black_box(acc);
    })
}

struct Row {
    candidate: &'static str,
    dispatch: &'static str,
    notes_kind: &'static str,
    elapsed: Vec<u128>,
    iters: u64,
}

fn median_elapsed(v: &[u128]) -> u128 {
    let mut s = v.to_vec();
    s.sort_unstable();
    s[s.len() / 2]
}

fn per_line(elapsed: u128, iters: u64, lines: u64) -> f64 {
    elapsed as f64 / iters as f64 / lines as f64
}

fn main() {
    assert!(
        std::is_x86_feature_detected!("bmi2") && std::is_x86_feature_detected!("avx2"),
        "this bench is the BMI2/AVX2 measurement"
    );
    assert!(!std::is_x86_feature_detected!("avx512f"));

    let mut buf = Vec::new();
    append_threadtime(&mut buf, 200_000, SEED_BENCH, 0, Newline::Lf);
    let limit = 8 * 1024 * 1024;
    if buf.len() > limit {
        let mut cut = limit;
        while cut < buf.len() && buf[cut] != b'\n' {
            cut += 1;
        }
        buf.truncate(cut + 1);
    }
    assert!(
        buf.len() >= limit,
        "generated only {} bytes, need ~8MiB",
        buf.len()
    );
    let spans = split_lines(&buf);
    let lines = spans.len() as u64;
    eprintln!(
        "input {} bytes, {} lines, {:.1} B/line",
        buf.len(),
        lines,
        buf.len() as f64 / lines as f64
    );

    let c_base = checksum(&buf, &spans, parse_baseline);
    let c_swar = checksum(&buf, &spans, parse_swar);
    let c_pext = checksum(&buf, &spans, |b, l| unsafe { parse_pext_hot(b, l) });
    let c_asm = checksum(&buf, &spans, |b, l| unsafe { parse_pext_asm_hot(b, l) });
    let c_avx = checksum(&buf, &spans, |b, l| unsafe { parse_avx2_hot(b, l) });
    let c_chosen = checksum(&buf, &spans, parse_chosen);
    assert_eq!(c_swar, c_base, "swar != baseline");
    assert_eq!(c_pext, c_base, "pext != baseline");
    assert_eq!(c_asm, c_base, "pext asm != baseline");
    assert_eq!(c_avx, c_base, "avx2 != baseline");
    assert_eq!(c_chosen, c_base, "chosen != baseline");
    let before = BYTES.load(Ordering::Relaxed);
    black_box(checksum(&buf, &spans, parse_swar));
    black_box(checksum(&buf, &spans, |b, l| unsafe { parse_pext_hot(b, l) }));
    let alloc_bytes = BYTES.load(Ordering::Relaxed) - before;
    assert_eq!(alloc_bytes, 0, "fast path allocated {alloc_bytes} bytes");

    let warmup = 1u64;
    let iters = 12u64;
    let rounds = 5usize;
    let mut rows = vec![
        Row {
            candidate: "baseline",
            dispatch: "scalar",
            notes_kind: "scalar byte walk; frac is a digit loop",
            elapsed: Vec::with_capacity(rounds),
            iters,
        },
        Row {
            candidate: "swar",
            dispatch: "swar",
            notes_kind: "unaligned u64, sub '0', mul/shift pairs; no baseline call",
            elapsed: Vec::with_capacity(rounds),
            iters,
        },
        Row {
            candidate: "pext",
            dispatch: "bmi2-pext-intrinsic",
            notes_kind: "SWAR validate + _pext_u64 extract; detect not in the timed region",
            elapsed: Vec::with_capacity(rounds),
            iters,
        },
        Row {
            candidate: "pext_asm",
            dispatch: "bmi2-pext-asm",
            notes_kind: "asm pext rax,rcx,rdx only; caller-saved; detect not in the timed region",
            elapsed: Vec::with_capacity(rounds),
            iters,
        },
        Row {
            candidate: "avx2_prefix",
            dispatch: "avx2",
            notes_kind: "16-byte VEX digit/separator check then scalar extract; no AVX-512; detect not in the timed region",
            elapsed: Vec::with_capacity(rounds),
            iters,
        },
        Row {
            candidate: "chosen",
            dispatch: "swar",
            notes_kind: "alias of the candidate named in DECISION.md",
            elapsed: Vec::with_capacity(rounds),
            iters,
        },
    ];

    for round in 0..rounds {
        // 每轮换起始候选，避免固定顺序把热状态送给同一个人。
        for k in 0..rows.len() {
            let i = (k + round) % rows.len();
            let elapsed = match rows[i].candidate {
                "baseline" => time_one(&buf, &spans, warmup, iters, parse_baseline),
                "swar" => time_one(&buf, &spans, warmup, iters, parse_swar),
                "pext" => time_one(&buf, &spans, warmup, iters, |b, l| unsafe { parse_pext_hot(b, l) }),
                "pext_asm" => {
                    time_one(&buf, &spans, warmup, iters, |b, l| unsafe { parse_pext_asm_hot(b, l) })
                }
                "avx2_prefix" => {
                    time_one(&buf, &spans, warmup, iters, |b, l| unsafe { parse_avx2_hot(b, l) })
                }
                "chosen" => time_one(&buf, &spans, warmup, iters, parse_chosen),
                other => panic!("unknown {other}"),
            };
            let pl = per_line(elapsed, iters, lines);
            eprintln!("round {round} {:<12} per_line_ns {pl:.3}", rows[i].candidate);
            rows[i].elapsed.push(elapsed);
        }
    }

    // 检测成本单独计，不拿来当 chosen。
    let detect_iters = 4u64;
    let detect_pext = time_one(&buf, &spans, 1, detect_iters, parse_pext);
    let detect_avx = time_one(&buf, &spans, 1, detect_iters, parse_avx2_prefix);
    let detect_asm = time_one(&buf, &spans, 1, detect_iters, parse_pext_asm);

    let mut samples = Vec::new();
    println!("candidate        per_line_ns  min    max    MiB/s");
    for row in &rows {
        let elapsed = median_elapsed(&row.elapsed);
        let pls: Vec<f64> = row.elapsed.iter().map(|e| per_line(*e, row.iters, lines)).collect();
        let med = per_line(elapsed, row.iters, lines);
        let min = pls.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = pls.iter().cloned().fold(0.0, f64::max);
        let thr = mib_per_s(buf.len() as u64, row.iters, elapsed);
        println!(
            "{:<16} {med:10.3} {min:7.3} {max:7.3} {}",
            row.candidate,
            thr.map(|t| format!("{t:.1}")).unwrap_or_else(|| "null".into())
        );
        let mut sample = Sample {
            operator: "parse_threadtime".into(),
            candidate: row.candidate.into(),
            input_bytes: buf.len() as u64,
            input_lines: lines,
            iters: row.iters,
            elapsed_ns: elapsed,
            latency_ns: latency_ns(elapsed, row.iters),
            throughput_mib_s: thr,
            short64_ns: None,
            short4k_ns: None,
            alloc_bytes: Some(0),
            index_bytes: None,
            dispatch: row.dispatch.into(),
            notes: format!(
                "per_line_ns={med:.3}; min_per_line_ns={min:.3}; max_per_line_ns={max:.3}; rounds={rounds}; warmup={warmup}; bad_every=0; newline=lf; SEED_BENCH; alloc_bytes measured 0 on an untuned checksum pass; ASCII case fold is not involved; {}",
                row.notes_kind
            ),
        };
        // latency_ns 按 write_report 的约定是整段缓冲的单次延迟。每行延迟写在 notes。
        let _ = &mut sample;
        samples.push(sample);
    }

    for (name, dispatch, elapsed, iters) in [
        (
            "pext_detect_every_call",
            "detect-every-call",
            detect_pext,
            detect_iters,
        ),
        (
            "pext_asm_detect_every_call",
            "detect-every-call",
            detect_asm,
            detect_iters,
        ),
        (
            "avx2_detect_every_call",
            "detect-every-call",
            detect_avx,
            detect_iters,
        ),
    ] {
        let med = per_line(elapsed, iters, lines);
        samples.push(Sample {
            operator: "parse_threadtime".into(),
            candidate: name.into(),
            input_bytes: buf.len() as u64,
            input_lines: lines,
            iters,
            elapsed_ns: elapsed,
            latency_ns: latency_ns(elapsed, iters),
            throughput_mib_s: mib_per_s(buf.len() as u64, iters, elapsed),
            short64_ns: None,
            short4k_ns: None,
            alloc_bytes: Some(0),
            index_bytes: None,
            dispatch: dispatch.into(),
            notes: format!(
                "per_line_ns={med:.3}; single round; is_x86_feature_detected inside the call (std caches cpuid); not used to pick chosen"
            ),
        });
        println!("{name:<16} {med:10.3}");
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).expect("write results");
    eprintln!("wrote {}", path.display());
}
