//! 1_000_000 bit，选择率 0.1%、1%、10%、50%、100%。
//! 计「扫完全部 word 并求和」。特性检测在计时外面做一次，热循环里不再检测。
//! 用法：`bench <run>`，`run` 写进 notes，方便两次进程对照。

use std::hint::black_box;
use std::path::PathBuf;

use logbat_popcnt_count::{
    and_sum_count_ones, and_sum_popcnt_asm, and_sum_popcnt_intrinsic, outline_count_ones,
    outline_popcnt_asm, outline_popcnt_intrinsic, sum_count_ones, sum_popcnt_asm,
    sum_popcnt_intrinsic, words_bernoulli, words_bernoulli_pair, words_filled, NWORDS, UNIVERSE,
};
use logbat_types::{sample_from_elapsed, time_ns, write_report, Machine, Sample, SEED_DIFF};

const WARMUP: u64 = 200;
const ITERS: u64 = 20_000;

fn main() {
    let run = std::env::args().nth(1).unwrap_or_else(|| "1".to_string());
    assert!(
        std::arch::is_x86_feature_detected!("popcnt"),
        "POPCNT required"
    );
    assert!(
        !std::arch::is_x86_feature_detected!("avx512f"),
        "AVX-512 is forbidden on this station"
    );
    let machine = Machine::current();
    let flags = machine.rustflags.to_ascii_lowercase();
    assert!(
        !flags.contains("avx512") && !flags.contains("avx-512"),
        "AVX-512 is forbidden, rustflags={}",
        machine.rustflags
    );
    assert!(
        !flags.contains("popcnt") && !flags.contains("target-cpu"),
        "release must not enable +popcnt or target-cpu, rustflags={}",
        machine.rustflags
    );
    assert_eq!(
        machine.opt_level, "3",
        "bench profile must be opt-level 3, got {}",
        machine.opt_level
    );

    // 让孤立的指令选择留在二进制里。不计入下面的样本。
    let sink = outline_count_ones(black_box(u64::MAX))
        .wrapping_add(outline_popcnt_intrinsic(black_box(0x1111)))
        .wrapping_add(outline_popcnt_asm(black_box(0x0F0F)));
    black_box(sink);

    let rates = [
        (1u32, 1000u32, "0.1%", false),
        (1, 100, "1%", false),
        (1, 10, "10%", false),
        (1, 2, "50%", false),
        (1, 1, "100%", true),
    ];
    let bytes = (NWORDS * std::mem::size_of::<u64>()) as u64;
    let mut samples = Vec::new();

    for &(numer, denom, label, filled) in &rates {
        let words = if filled {
            words_filled(true)
        } else {
            words_bernoulli(numer, denom, SEED_DIFF)
        };
        let (a, b) = if filled {
            (words_filled(true), words_filled(true))
        } else {
            words_bernoulli_pair(numer, denom, SEED_DIFF)
        };
        assert_eq!(words.len(), NWORDS);
        let hits = sum_count_ones(&words);
        let inter = and_sum_count_ones(&a, &b);
        assert_eq!(sum_popcnt_intrinsic(&words), hits, "{label} intrinsic");
        assert_eq!(sum_popcnt_asm(&words), hits, "{label} asm");
        assert_eq!(and_sum_popcnt_intrinsic(&a, &b), inter, "{label} and intrinsic");
        assert_eq!(and_sum_popcnt_asm(&a, &b), inter, "{label} and asm");
        if filled {
            assert_eq!(hits, u64::from(UNIVERSE));
            assert_eq!(inter, u64::from(UNIVERSE));
        }

        let how = if filled {
            "all-ones fill"
        } else {
            "SEED_DIFF bernoulli"
        };
        let note = format!(
            "selectivity={label}; hits={hits}; words={NWORDS}; run={run}; {how}; scan every word then add"
        );
        push(
            &mut samples,
            "count",
            "count_ones",
            "scalar",
            bytes,
            &note,
            || {
                black_box(sum_count_ones(black_box(words.as_slice())));
            },
        );
        push(
            &mut samples,
            "count",
            "popcnt_intrinsic",
            "popcnt",
            bytes,
            &note,
            || {
                black_box(sum_popcnt_intrinsic(black_box(words.as_slice())));
            },
        );
        push(
            &mut samples,
            "count",
            "popcnt_asm",
            "popcnt-asm",
            bytes,
            &note,
            || {
                black_box(sum_popcnt_asm(black_box(words.as_slice())));
            },
        );

        let and_note = format!(
            "selectivity={label}; inter_hits={inter}; words={NWORDS}; run={run}; {how}; word AND then scan"
        );
        let and_bytes = bytes * 2;
        push(
            &mut samples,
            "and_count",
            "count_ones",
            "scalar",
            and_bytes,
            &and_note,
            || {
                black_box(and_sum_count_ones(
                    black_box(a.as_slice()),
                    black_box(b.as_slice()),
                ));
            },
        );
        push(
            &mut samples,
            "and_count",
            "popcnt_intrinsic",
            "popcnt",
            and_bytes,
            &and_note,
            || {
                black_box(and_sum_popcnt_intrinsic(
                    black_box(a.as_slice()),
                    black_box(b.as_slice()),
                ));
            },
        );
        push(
            &mut samples,
            "and_count",
            "popcnt_asm",
            "popcnt-asm",
            and_bytes,
            &and_note,
            || {
                black_box(and_sum_popcnt_asm(
                    black_box(a.as_slice()),
                    black_box(b.as_slice()),
                ));
            },
        );
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &machine, &samples).expect("write results.json");
    println!("wrote {} run={run}", path.display());
    for s in &samples {
        if s.operator == "count" {
            println!(
                "count {:<18} latency_ns={:.3} iters={} {}",
                s.candidate, s.latency_ns, s.iters, s.notes
            );
        }
    }
}

fn push(
    samples: &mut Vec<Sample>,
    operator: &str,
    candidate: &str,
    dispatch: &str,
    input_bytes: u64,
    notes: &str,
    mut body: impl FnMut(),
) {
    let elapsed = time_ns(WARMUP, ITERS, &mut body);
    let mut sample = sample_from_elapsed(
        operator,
        candidate,
        input_bytes,
        u64::from(UNIVERSE),
        ITERS,
        elapsed,
        dispatch,
        notes,
    );
    sample.alloc_bytes = Some(0);
    sample.index_bytes = Some((NWORDS * std::mem::size_of::<u64>()) as u64);
    samples.push(sample);
}
