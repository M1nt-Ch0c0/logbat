//! 串行基准。4 KiB 与 8 MiB。短词、长词、短语、稀疏、密集，fold 开/关。
//! ASCII fold 不是 Unicode。短语是含 0x20 的原始子串。

use std::hint::black_box;
use std::path::PathBuf;

use logbat_types::{
    append_threadtime, sample_from_elapsed, time_ns, write_report, ByteSpan, Machine, Newline,
    Sample, XorShift64, SEED_BENCH,
};
use match_pcmpestri::{
    find_baseline, find_chosen, find_fold_alloc, find_memmem, find_pcmpestri, time_pcmpestri_op,
    PCMPESTRI_EQUAL_ORDERED_IMM8,
};

const MIB: usize = 8 * 1024 * 1024;
const KIB4: usize = 4096;

const WORD3: &[u8] = b"win";
const WORD16: &[u8] = b"RuntimeException";
const PHRASE: &[u8] = b"window Caught";
const SP3: &[u8] = b"xyz";
const SP16: &[u8] = b"xyzxyzxyzxyzxyzy";
const SPP: &[u8] = b"xyz xyz";
const DENSE: &[u8] = b"aa";

type Find = fn(u64, &[u8], &[u8], bool, &mut Vec<ByteSpan>) -> Result<(), logbat_types::Error>;

struct Hay {
    bytes: Vec<u8>,
}

struct Spec {
    name: &'static str,
    needle: &'static [u8],
    hay: usize,
    dense: bool,
    /// `word` 或 `phrase`。短语的 needle 含 0x20。
    kind: &'static str,
}

fn main() {
    assert_eq!(WORD3.len(), 3);
    assert_eq!(WORD16.len(), 16);
    assert!(PHRASE.contains(&b' '));
    assert!(!WORD3.contains(&b' ') && !WORD16.contains(&b' '));
    assert_eq!(SP3.len(), 3);
    assert_eq!(SP16.len(), 16);
    assert!(SPP.contains(&b' '));
    assert!(std::is_x86_feature_detected!("sse4.2"), "SSE4.2 required for this benchmark");
    assert_eq!(PCMPESTRI_EQUAL_ORDERED_IMM8, 0x0C);

    let hays = build_hays();
    let specs = specs();
    check_agree(&hays, &specs);
    let mut samples = Vec::new();

    let probe_iters = 2_000_000u64;
    if let Some(p) = time_pcmpestri_op(probe_iters) {
        let note = format!(
            "imm8=0x{PCMPESTRI_EQUAL_ORDERED_IMM8:02X} Equal Ordered unsigned-byte；依赖链含 xor/movd；TSC {:.3} GHz，不一定等于睿频核心周期。不是 pcmpistri，不是 AVX-512。",
            p.tsc_hz / 1e9
        );
        let mut dep = sample_from_elapsed(
            "pcmpestri-op",
            "dependent",
            16,
            0,
            probe_iters,
            (p.dependent_ns * probe_iters as f64) as u128,
            "pcmpestri",
            &note,
        );
        dep.notes = format!(
            "{note} dependent_ns={:.3} independent_ns={:.3} dep_tsc_cycles={:.2} indep_tsc_cycles={:.2}",
            p.dependent_ns, p.independent_ns, p.dependent_tsc_cycles, p.independent_tsc_cycles
        );
        // sample_from_elapsed 用 input_bytes*iters 算吞吐，会把 16 字节窗口当成输入。
        // 延迟字段改成每次指令的纳秒，避免和搜索延迟混在一起。
        dep.latency_ns = p.dependent_ns;
        samples.push(dep);
        let mut indep = sample_from_elapsed(
            "pcmpestri-op",
            "independent",
            16,
            0,
            probe_iters,
            (p.independent_ns * probe_iters as f64) as u128,
            "pcmpestri",
            &note,
        );
        indep.latency_ns = p.independent_ns;
        indep.notes = format!(
            "独立发射。independent_ns={:.3} indep_tsc_cycles={:.2} tsc_hz={:.0}",
            p.independent_ns, p.independent_tsc_cycles, p.tsc_hz
        );
        samples.push(indep);
        eprintln!(
            "pcmpestri op  dependent {:.2} ns  {:.2} tsc-cyc    independent {:.2} ns  {:.2} tsc-cyc",
            p.dependent_ns,
            p.dependent_tsc_cycles,
            p.independent_ns,
            p.independent_tsc_cycles
        );
    } else {
        eprintln!("no sse4.2, skip op probe");
    }

    for spec in &specs {
        let hay = &hays[spec.hay];
        for &fold in &[false, true] {
            let finders = finder_list(fold);
            for (cand, f, dispatch, alloc_each) in finders {
                let pair = bench_one(spec, hay, fold, cand, f, dispatch, alloc_each);
                for sample in &pair {
                    eprintln!(
                        "{:<16} fold={:<5} {:<14} {:>8} B  {:>8.1} MiB/s  {}",
                        spec.name,
                        fold,
                        cand,
                        sample.input_bytes,
                        sample.throughput_mib_s.unwrap_or(0.0),
                        sample.notes.split("hits=").nth(1).unwrap_or("?").split(' ').next().unwrap_or("?")
                    );
                }
                samples.extend(pair);
            }
        }
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    let machine = Machine::current();
    write_report(&path, &machine, &samples).expect("write results");
    eprintln!("wrote {}", path.display());
}

fn finder_list(fold: bool) -> Vec<(&'static str, Find, &'static str, bool)> {
    let mut v = vec![
        ("find_baseline", find_baseline as Find, "scalar", false),
        (
            "find_memmem",
            find_memmem as Find,
            if fold { "memchr-fold" } else { "memchr" },
            false,
        ),
        (
            "find_pcmpestri",
            find_pcmpestri as Find,
            if fold { "scalar-fold" } else { "pcmpestri" },
            false,
        ),
    ];
    if fold {
        v.push((
            "find_fold_alloc",
            find_fold_alloc as Find,
            "memchr-alloc-fold",
            true,
        ));
    }
    v.push((
        "find_chosen",
        find_chosen as Find,
        if fold { "chosen-fold" } else { "chosen-sensitive" },
        false,
    ));
    v
}

fn bench_one(
    spec: &Spec,
    hay: &Hay,
    fold: bool,
    cand: &str,
    f: Find,
    dispatch: &str,
    alloc_each: bool,
) -> [Sample; 2] {
    let needle = spec.needle;
    let full = &hay.bytes[..MIB.min(hay.bytes.len())];
    assert_eq!(full.len(), MIB);
    let k4 = &full[..KIB4];
    let s64 = &full[..64];

    let (hits8, out_cap) = count(f, full, needle, fold);
    let (hits4, _) = count(f, k4, needle, fold);
    let (w64, i64) = plan(64, false, needle.len());
    let (w4, i4) = plan(KIB4, spec.dense, needle.len());

    let mut out = Vec::with_capacity(out_cap);
    let elapsed64 = time_call_ns(f, s64, needle, fold, &mut out, w64, i64);
    out.clear();
    let elapsed4 = time_call_ns(f, k4, needle, fold, &mut out, w4, i4);
    out.clear();
    // 非密集的 8MiB 把计时拉到大约 80ms，避免几毫秒的样本被 WSL2 调度噪声打穿。
    let (elapsed8, i8) = if spec.dense {
        let (w8, n8) = plan(MIB, true, needle.len());
        (
            time_call_ns(f, full, needle, fold, &mut out, w8, n8),
            n8,
        )
    } else {
        time_until(f, full, needle, fold, &mut out, 80_000_000, 200)
    };
    let short64 = elapsed64 as f64 / i64 as f64;
    let short4k = elapsed4 as f64 / i4 as f64;

    let fold_note = if fold {
        "fold 只折 A-Z/a-z，不是 Unicode；pcmpestri 不参与 fold"
    } else {
        "fold 关"
    };
    let algo = match dispatch {
        "pcmpestri" => "pcmpestri imm8=0x0C，EAX=needle 长，EDX=窗口长；命中后 +1",
        "scalar-fold" => "fold 走标量 OR 0x20 且仅 A-Z，不用 pcmpestri",
        "memchr" => "memchr::memmem，重叠从 at+1 继续",
        "memchr-fold" => "memchr/memchr2 找首字节再逐字节 fold，不分配整块 hay",
        "memchr-alloc-fold" => "分配折叠后的 hay 与 needle 再 memmem；alloc_bytes 是这两块",
        "chosen-sensitive" => "chosen 敏感路径，见 docs/archive/README.md",
        "chosen-fold" => "chosen fold 路径，见 docs/archive/README.md",
        _ => "标量窗口",
    };
    let mut name = format!("{cand}:{}", spec.name);
    if fold {
        name = format!("{cand}:{}:fold", spec.name);
    }
    let note = |hits: usize| {
        format!(
            "{kind} needle_len={nlen} hits={hits} {fold_note}。{algo}。hay 含 0x00。短语不是语法，只是含 0x20 的子串。",
            kind = spec.kind,
            nlen = needle.len(),
        )
    };
    let mut big = sample_from_elapsed(
        "match",
        &name,
        MIB as u64,
        count_nl(full),
        i8,
        elapsed8,
        dispatch,
        &note(hits8),
    );
    big.short64_ns = Some(short64);
    big.short4k_ns = Some(short4k);
    big.alloc_bytes = Some(if alloc_each {
        (full.len() + needle.len()) as u64
    } else {
        0
    });
    let mut small = sample_from_elapsed(
        "match",
        &name,
        KIB4 as u64,
        count_nl(k4),
        i4,
        elapsed4,
        dispatch,
        &note(hits4),
    );
    small.short64_ns = Some(short64);
    small.short4k_ns = Some(short4k);
    small.alloc_bytes = Some(if alloc_each {
        (k4.len() + needle.len()) as u64
    } else {
        0
    });
    [big, small]
}

fn count(f: Find, hay: &[u8], needle: &[u8], fold: bool) -> (usize, usize) {
    let mut out = Vec::new();
    f(0, hay, needle, fold, &mut out).unwrap();
    let n = out.len();
    (n, n)
}

fn time_until(
    f: Find,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    out: &mut Vec<ByteSpan>,
    min_ns: u128,
    cap: u64,
) -> (u128, u64) {
    let probe = time_call_ns(f, hay, needle, fold, out, 0, 1);
    out.clear();
    let per = probe.max(1);
    let iters = (min_ns / per).clamp(4, cap as u128) as u64;
    let elapsed = time_call_ns(f, hay, needle, fold, out, 1, iters);
    (elapsed, iters)
}

fn time_call_ns(
    f: Find,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    out: &mut Vec<ByteSpan>,
    warmup: u64,
    iters: u64,
) -> u128 {
    time_ns(warmup, iters, || {
        out.clear();
        let r = f(
            black_box(0),
            black_box(hay),
            black_box(needle),
            black_box(fold),
            black_box(&mut *out),
        );
        black_box(r).unwrap();
        black_box(out.len());
    })
}

fn plan(bytes: usize, dense: bool, needle_len: usize) -> (u64, u64) {
    if bytes >= MIB {
        if dense {
            (1, 3)
        } else if needle_len >= 16 {
            (1, 10)
        } else {
            (2, 24)
        }
    } else if bytes >= KIB4 {
        (20, 4_000)
    } else {
        (50, 80_000)
    }
}

fn check_agree(hays: &[Hay], specs: &[Spec]) {
    for spec in specs {
        let hay = &hays[spec.hay].bytes[..64 * 1024];
        for &fold in &[false, true] {
            let mut a = Vec::new();
            let mut b = Vec::new();
            let mut c = Vec::new();
            find_baseline(0, hay, spec.needle, fold, &mut a).unwrap();
            find_memmem(0, hay, spec.needle, fold, &mut b).unwrap();
            find_pcmpestri(0, hay, spec.needle, fold, &mut c).unwrap();
            assert_eq!(a, b, "{} fold {fold} baseline vs memmem", spec.name);
            assert_eq!(a, c, "{} fold {fold} baseline vs pcmpestri", spec.name);
            if fold {
                let mut d = Vec::new();
                find_fold_alloc(0, hay, spec.needle, true, &mut d).unwrap();
                assert_eq!(a, d, "{} fold alloc", spec.name);
            }
        }
    }
}

fn specs() -> Vec<Spec> {
    vec![
        Spec { name: "word3", needle: WORD3, hay: 0, dense: false, kind: "word" },
        Spec { name: "word16", needle: WORD16, hay: 0, dense: false, kind: "word" },
        Spec { name: "phrase", needle: PHRASE, hay: 0, dense: false, kind: "phrase" },
        Spec { name: "sparse-word3", needle: SP3, hay: 1, dense: false, kind: "word" },
        Spec { name: "sparse-word16", needle: SP16, hay: 2, dense: false, kind: "word" },
        Spec { name: "sparse-phrase", needle: SPP, hay: 3, dense: false, kind: "phrase" },
        Spec { name: "dense-aa", needle: DENSE, hay: 4, dense: true, kind: "word" },
    ]
}

fn build_hays() -> Vec<Hay> {
    let log = build_log();
    let sp3 = build_sparse(SEED_BENCH, SP3, b"XYZ", b"XyZ");
    let sp16 = build_sparse(SEED_BENCH ^ 0x1111, SP16, b"XYZXYZXYZXYZXYZY", b"XYZXYZXYZXYZXYzy");
    let spp = build_sparse(SEED_BENCH ^ 0x2222, SPP, b"XYZ XYZ", b"XyZ XyZ");
    let dense = Hay {
        bytes: vec![b'a'; MIB],
    };
    // 密集缓冲也放一个 NUL，防止有人用隐式长度。全 'a' 的搜索不受这个字节影响太多。
    let mut dense = dense;
    dense.bytes[0] = 0;
    dense.bytes[4096] = 0;
    vec![log, sp3, sp16, spp, dense]
}

fn build_log() -> Hay {
    let mut bytes = Vec::new();
    append_threadtime(&mut bytes, 200_000, SEED_BENCH, 0, Newline::Lf);
    assert!(
        bytes.len() >= MIB,
        "log generator produced {} bytes",
        bytes.len()
    );
    bytes.truncate(MIB);
    // 保证三种 needle 至少各有一处，且短语含空格。
    plant(&mut bytes, WORD3, &[128, 50_000, MIB - 64]);
    plant(&mut bytes, WORD16, &[256, 80_000, MIB - 80]);
    plant(&mut bytes, PHRASE, &[512, 90_000, MIB - 96]);
    bytes[0] = 0;
    Hay { bytes }
}

fn build_sparse(seed: u64, exact: &[u8], fold_a: &[u8], fold_b: &[u8]) -> Hay {
    assert_eq!(fold_a.len(), exact.len());
    assert_eq!(fold_b.len(), exact.len());
    let mut rng = XorShift64::new(seed);
    // 背景没有 x/y/z，精确 needle 不会自己长出来。
    let alpha = b"abcdefghijklmnoprstuvw \n";
    let mut bytes = vec![0u8; MIB];
    for b in &mut bytes {
        *b = alpha[rng.gen(alpha.len() as u32) as usize];
    }
    bytes[0] = 0;
    let mut i = 3usize;
    while i < bytes.len() {
        bytes[i] = 0;
        i += 4096;
    }
    let n = exact.len();
    let mut ats = vec![10usize, 80, 1000, 3000, 1_000_003, MIB - n - 2];
    // 4 KiB 和 64 B 前缀里也要有命中。
    ats.retain(|&at| at + n <= MIB);
    plant(&mut bytes, exact, &ats);
    let fold_ats = [200usize, 3500, 2_000_000];
    for (k, &at) in fold_ats.iter().enumerate() {
        if at + n <= MIB {
            let src = if k % 2 == 0 { fold_a } else { fold_b };
            bytes[at..at + n].copy_from_slice(src);
        }
    }
    Hay { bytes }
}

fn plant(hay: &mut [u8], needle: &[u8], ats: &[usize]) {
    for &at in ats {
        assert!(at + needle.len() <= hay.len(), "plant {at} n={}", needle.len());
        hay[at..at + needle.len()].copy_from_slice(needle);
    }
}

fn count_nl(hay: &[u8]) -> u64 {
    hay.iter().filter(|&&b| b == b'\n').count() as u64
}
