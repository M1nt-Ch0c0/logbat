//! 字面匹配基准。场景分开计时，不合成一个平均数。
//! ASCII fold 只折叠 A-Z/a-z，不是 Unicode。
//!
//! `LOGBAT_QUICK=1` 时跳过 64MiB，并且不写 results.json。正式数字不要设这个变量。

use std::hint::black_box;
use std::path::PathBuf;

use logbat_match::{find_baseline, find_chosen, find_memmem, find_specialized};
use logbat_types::{
    sample_from_elapsed, time_ns, write_report, ByteSpan, FindFn, Machine, XorShift64, SEED_BENCH,
};

struct Cand {
    name: &'static str,
    f: FindFn,
    dispatch: &'static str,
}

struct Scenario {
    name: &'static str,
    needle: &'static [u8],
    /// 精确种入的间隔。0 表示密集的全 `a`。
    every: usize,
    dense: bool,
}

fn main() {
    let quick = std::env::var_os("LOGBAT_QUICK").is_some();
    let sizes: Vec<usize> = if quick {
        vec![64, 4096, 8 * 1024 * 1024]
    } else {
        vec![64, 4096, 8 * 1024 * 1024, 64 * 1024 * 1024]
    };
    let scenarios = [
        Scenario {
            name: "short-word",
            needle: b"Alpha",
            every: 2048,
            dense: false,
        },
        Scenario {
            name: "long-word",
            needle: b"ActivityManager",
            every: 4096,
            dense: false,
        },
        Scenario {
            name: "phrase",
            needle: b"foo bar",
            every: 2048,
            dense: false,
        },
        Scenario {
            name: "sparse",
            needle: b"Qzx7#kLm",
            every: 4096,
            dense: false,
        },
        Scenario {
            name: "dense",
            needle: b"aa",
            every: 0,
            dense: true,
        },
    ];
    let cands = [
        Cand {
            name: "baseline",
            f: find_baseline,
            dispatch: "scalar",
        },
        Cand {
            name: "memmem",
            f: find_memmem,
            dispatch: "memchr",
        },
        Cand {
            name: "specialized",
            f: find_specialized,
            dispatch: specialized_dispatch(),
        },
        Cand {
            name: "chosen",
            f: find_chosen,
            dispatch: "memchr",
        },
    ];

    let mut samples = Vec::new();
    for sc in &scenarios {
        for fold in [false, true] {
            let hays: Vec<Vec<u8>> = sizes.iter().map(|&n| build(sc, n)).collect();
            for cand in &cands {
                let mut short64 = None;
                let mut short4k = None;
                let mut chunk = Vec::new();
                for (hay, &n) in hays.iter().zip(sizes.iter()) {
                    let mut out = Vec::new();
                    run(cand.f, 0, hay, sc.needle, fold, &mut out);
                    let hits = out.len() as u64;
                    let alloc_bytes = (out.capacity() * std::mem::size_of::<ByteSpan>()) as u64;
                    let got_digest = digest(&out);
                    // 同一输入上各候选必须同输出。
                    let mut check = Vec::new();
                    find_baseline(0, hay, sc.needle, fold, &mut check).unwrap();
                    assert_eq!(
                        got_digest,
                        digest(&check),
                        "{} {} fold={fold} bytes={n} digest",
                        sc.name,
                        cand.name
                    );
                    assert_eq!(out.len(), check.len());
                    if n <= 4096 {
                        assert_eq!(out, check);
                    }

                    let (warmup, iters) = plan(n);
                    let elapsed = time_ns(warmup, iters, || {
                        run(cand.f, 0, hay, sc.needle, fold, &mut out);
                    });
                    let dispatch = if cand.name == "chosen" {
                        chosen_dispatch(sc.needle, fold)
                    } else {
                        cand.dispatch
                    };
                    let mut sample = sample_from_elapsed(
                        &op_name(sc.name, fold),
                        cand.name,
                        n as u64,
                        0,
                        iters,
                        elapsed,
                        dispatch,
                        &note(sc, fold, hits),
                    );
                    sample.alloc_bytes = Some(alloc_bytes);
                    if n == 64 {
                        short64 = Some(sample.latency_ns);
                    } else if n == 4096 {
                        short4k = Some(sample.latency_ns);
                    }
                    let mib = sample.throughput_mib_s.unwrap_or(0.0);
                    eprintln!(
                        "{:16} {:12} {:>10}B  fold={}  {:8.1} MiB/s  lat={:.1} ns  hits={}",
                        sample.operator, cand.name, n, fold as u8, mib, sample.latency_ns, hits
                    );
                    chunk.push(sample);
                }
                let s64 = short64.expect("short64");
                let s4k = short4k.expect("short4k");
                for sample in &mut chunk {
                    sample.short64_ns = Some(s64);
                    sample.short4k_ns = Some(s4k);
                }
                samples.extend(chunk);
            }
        }
    }

    if quick {
        eprintln!("LOGBAT_QUICK: skipped 64MiB and did not write results.json");
        return;
    }
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).unwrap();
    eprintln!("wrote {}", path.display());
}

/// 与 `find_chosen` 的分支保持一致。
fn chosen_dispatch(needle: &[u8], fold: bool) -> &'static str {
    if fold && needle.iter().any(|b| b.is_ascii_alphabetic()) {
        specialized_dispatch()
    } else {
        "memchr"
    }
}

fn specialized_dispatch() -> &'static str {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        return "avx2";
    }
    "scalar"
}

fn op_name(name: &str, fold: bool) -> String {
    if fold {
        format!("{name}-fold")
    } else {
        name.to_string()
    }
}

fn note(sc: &Scenario, fold: bool, hits: u64) -> String {
    format!(
        "needle={}; hits={hits}; fold={}; ascii fold is A-Z/a-z only, bytes >= 0x80 unchanged, not Unicode; word=no 0x20, phrase=has 0x20; specialized checks avx2 inside every call (detect-every-call, std caches an atomic load), detection stays inside the timer; steady-state output Vec is reused, alloc_bytes is the cold Vec capacity",
        lossy(sc.needle),
        if fold { "on" } else { "off" }
    )
}

fn lossy(n: &[u8]) -> String {
    n.iter()
        .map(|b| {
            if b.is_ascii_graphic() || *b == b' ' {
                (*b as char).to_string()
            } else {
                format!("\\x{b:02x}")
            }
        })
        .collect()
}

fn plan(n: usize) -> (u64, u64) {
    if n <= 64 {
        (400, 4000)
    } else if n <= 4096 {
        (50, 400)
    } else if n <= 8 * 1024 * 1024 {
        (2, 5)
    } else {
        // 64MiB：热身 1，计时 3。
        (1, 3)
    }
}

fn run(f: FindFn, base: u64, hay: &[u8], needle: &[u8], fold: bool, out: &mut Vec<ByteSpan>) {
    out.clear();
    f(
        black_box(base),
        black_box(hay),
        black_box(needle),
        black_box(fold),
        out,
    )
    .unwrap();
    black_box(out.len());
    black_box(out.as_ptr());
}

fn digest(spans: &[ByteSpan]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    h ^= spans.len() as u64;
    h = h.wrapping_mul(0x100_0000_01b3);
    for s in spans {
        h ^= s.start;
        h = h.wrapping_mul(0x100_0000_01b3);
        h ^= s.end;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn build(sc: &Scenario, len: usize) -> Vec<u8> {
    if sc.dense {
        return vec![b'a'; len];
    }
    let seed = SEED_BENCH
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(len as u64)
        .wrapping_add(match sc.name {
            "short-word" => 1,
            "long-word" => 2,
            "phrase" => 3,
            "sparse" => 4,
            _ => 5,
        });
    let mut rng = XorShift64::new(seed);
    let mut hay = vec![0u8; len];
    for b in &mut hay {
        let r = rng.gen(64) as u8;
        *b = match r {
            0..=25 => b'a' + r,
            26..=51 => b'A' + (r - 26),
            52..=61 => b'0' + (r - 52),
            _ => b' ',
        };
    }
    plant(&mut hay, sc.needle, sc.every, 0);
    if sc.name != "sparse" {
        let upper: Vec<u8> = sc.needle.iter().map(|b| b.to_ascii_uppercase()).collect();
        if upper.as_slice() != sc.needle {
            plant(&mut hay, &upper, sc.every, sc.every / 2);
        }
    }
    hay
}

fn plant(hay: &mut [u8], needle: &[u8], every: usize, phase: usize) {
    if needle.is_empty() || every == 0 || hay.len() < needle.len() || phase > hay.len() {
        return;
    }
    let mut i = phase;
    while i + needle.len() <= hay.len() {
        hay[i..i + needle.len()].copy_from_slice(needle);
        i += every;
    }
}
