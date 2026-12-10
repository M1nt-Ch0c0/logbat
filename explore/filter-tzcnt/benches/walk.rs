//! universe = 1_000_000，选择率来自 `SEED_DIFF`。串行，`black_box` 包住输入和输出。
//! 延迟是把该选择率下全部命中用 `next_from` 走完的一次时间，不是单次命中。

use logbat_filter_tzcnt::{
    bits_bernoulli_pair, outline_count_ones, outline_count_scalar_word, outline_popcnt,
    outline_scalar, outline_trailing_zeros, outline_tzcnt, walk_next_scalar,
    walk_next_trailing_zeros, walk_next_tzcnt_asm, BitmapCandidates,
};
use logbat_types::{
    sample_from_elapsed, time_ns, write_report, CandidateSet, Machine, Sample, SEED_DIFF,
};
use std::hint::black_box;
use std::path::PathBuf;

const UNIVERSE: u32 = 1_000_000;
const SEGMENT: (u32, u32) = (250_000, 500_000);

fn main() {
    assert!(
        std::arch::is_x86_feature_detected!("bmi1"),
        "BMI1/tzcnt required"
    );
    assert!(
        std::arch::is_x86_feature_detected!("popcnt"),
        "POPCNT required"
    );
    let machine = Machine::current();
    let flags = machine.rustflags.to_ascii_lowercase();
    assert!(
        !flags.contains("avx512") && !flags.contains("avx-512"),
        "AVX-512 is forbidden, rustflags={}",
        machine.rustflags
    );
    assert_eq!(
        machine.opt_level, "3",
        "bench profile must be opt-level 3, got {}",
        machine.opt_level
    );

    // 让孤立的指令选择留在二进制里，方便 objdump。不计入下面的样本。
    let sink = outline_trailing_zeros(black_box(1u64 << 63))
        .wrapping_add(outline_scalar(black_box(0)))
        .wrapping_add(outline_tzcnt(black_box(0x8000_0000)))
        .wrapping_add(outline_count_ones(black_box(u64::MAX)))
        .wrapping_add(outline_popcnt(black_box(0x1111)))
        .wrapping_add(outline_count_scalar_word(black_box(0x0F0F)) as u32);
    black_box(sink);

    let rates = [
        (1u32, 1000u32, "0.1%"),
        (1, 100, "1%"),
        (1, 10, "10%"),
        (1, 2, "50%"),
        (9, 10, "90%"),
    ];
    let mut samples = Vec::new();
    for &(numer, denom, label) in &rates {
        let (bits_a, bits_b) = bits_bernoulli_pair(UNIVERSE, numer, denom, SEED_DIFF);
        let set_b = BitmapCandidates::from_bits(&bits_b);
        let build_iters = 40u64;
        let elapsed_build = time_ns(5, build_iters, || {
            black_box(BitmapCandidates::from_bits(black_box(&bits_a)));
        });
        let set = BitmapCandidates::from_bits(&bits_a);
        let hits = set.count();
        let index_bytes = set.index_bytes();
        let (h, _) = walk_next_trailing_zeros(&set);
        assert_eq!(h, hits, "{label} trailing_zeros walk hit count");
        assert_eq!(walk_next_scalar(&set).0, hits, "{label} scalar walk");
        assert_eq!(walk_next_tzcnt_asm(&set).0, hits, "{label} tzcnt walk");

        let note_build = format!(
            "selectivity={label}; hits={hits}; from_bits of Vec<bool>; SEED_DIFF; bernoulli {numer}/{denom}"
        );
        samples.push(finish(
            "build",
            "from_bits",
            index_bytes,
            build_iters,
            elapsed_build,
            "scalar",
            &note_build,
            Some(0),
        ));

        let iters = iters_for(label);
        let warmup = (iters / 20).clamp(5, 40);
        push_walk(
            &mut samples,
            "scalar",
            "scalar",
            label,
            hits,
            index_bytes,
            warmup,
            iters,
            &set,
            walk_next_scalar,
        );
        push_walk(
            &mut samples,
            "trailing_zeros",
            "trailing_zeros",
            label,
            hits,
            index_bytes,
            warmup,
            iters,
            &set,
            walk_next_trailing_zeros,
        );
        push_walk(
            &mut samples,
            "tzcnt_asm",
            "tzcnt-asm",
            label,
            hits,
            index_bytes,
            warmup,
            iters,
            &set,
            walk_next_tzcnt_asm,
        );

        let (start, end) = SEGMENT;
        let mut buf = Vec::with_capacity((end - start) as usize);
        let collect_once = time_ns(warmup, iters, || {
            buf.clear();
            set.collect_range(start, end, &mut buf).unwrap();
            black_box(buf.len());
        });
        let collected = {
            buf.clear();
            set.collect_range(start, end, &mut buf).unwrap();
            buf.len() as u64
        };
        samples.push(finish(
            "collect_range",
            "trailing_zeros",
            index_bytes,
            iters,
            collect_once,
            "trailing_zeros",
            &format!(
                "selectivity={label}; hits={hits}; segment={start}..{end}; collected={collected}; buffer reused"
            ),
            Some(0),
        ));

        let inter_iters = 2_000u64;
        let elapsed_inter = time_ns(20, inter_iters, || {
            black_box(set.intersect(black_box(&set_b)).count());
        });
        let inter = set.intersect(&set_b);
        samples.push(finish(
            "intersect",
            "bitmap",
            index_bytes,
            inter_iters,
            elapsed_inter,
            "scalar",
            &format!(
                "selectivity={label}; hits={hits}; other_hits={}; inter_hits={}; bitmap&bitmap",
                set_b.count(),
                inter.count()
            ),
            Some(inter.index_bytes()),
        ));

        let count_iters = if hits > 100_000 { 2_000 } else { 8_000 };
        let elapsed_scalar = time_ns(20, count_iters, || {
            black_box(inter.count_scalar());
        });
        let elapsed_pop = time_ns(20, count_iters, || {
            black_box(inter.count_popcnt());
        });
        let elapsed_api = time_ns(20, count_iters, || {
            black_box(set.next_popcnt_count(black_box(&set_b)));
        });
        assert_eq!(inter.count_scalar(), inter.count());
        assert_eq!(inter.count_popcnt(), inter.count());
        assert_eq!(set.next_popcnt_count(&set_b), inter.count());
        let count_note = format!(
            "selectivity={label}; inter_hits={}; counting not search",
            inter.count()
        );
        samples.push(finish(
            "count",
            "scalar",
            inter.index_bytes(),
            count_iters,
            elapsed_scalar,
            "scalar",
            &count_note,
            Some(0),
        ));
        samples.push(finish(
            "count",
            "popcnt_asm",
            inter.index_bytes(),
            count_iters,
            elapsed_pop,
            "popcnt",
            &count_note,
            Some(0),
        ));
        samples.push(finish(
            "count",
            "next_popcnt_count",
            index_bytes,
            count_iters,
            elapsed_api,
            "popcnt",
            &format!("{count_note}; intersect words then popcnt, no extra bitmap alloc"),
            Some(0),
        ));
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &machine, &samples).expect("write results.json");
    println!("wrote {}", path.display());
    for s in &samples {
        if s.operator == "next_from" {
            println!(
                "next_from {:<16} {:<22} latency_ns={:.3} iters={} notes={}",
                s.candidate, s.dispatch, s.latency_ns, s.iters, s.notes
            );
        }
    }
}

fn iters_for(label: &str) -> u64 {
    match label {
        "0.1%" => 10_000,
        "1%" => 5_000,
        "10%" => 800,
        "50%" => 200,
        "90%" => 120,
        _ => 100,
    }
}

fn push_walk(
    samples: &mut Vec<Sample>,
    candidate: &str,
    dispatch: &str,
    label: &str,
    hits: u64,
    index_bytes: u64,
    warmup: u64,
    iters: u64,
    set: &BitmapCandidates,
    walk: fn(&BitmapCandidates) -> (u64, u64),
) {
    let elapsed = time_ns(warmup, iters, || {
        black_box(walk(black_box(set)));
    });
    let per_hit = if hits == 0 {
        "n/a".to_string()
    } else {
        format!("{:.3}", (elapsed as f64 / iters as f64) / hits as f64)
    };
    samples.push(finish(
        "next_from",
        candidate,
        index_bytes,
        iters,
        elapsed,
        dispatch,
        &format!(
            "selectivity={label}; hits={hits}; full walk of every hit; per_hit_ns={per_hit}; SEED_DIFF"
        ),
        Some(0),
    ));
}

fn finish(
    operator: &str,
    candidate: &str,
    input_bytes: u64,
    iters: u64,
    elapsed_ns: u128,
    dispatch: &str,
    notes: &str,
    alloc_bytes: Option<u64>,
) -> Sample {
    let mut sample = sample_from_elapsed(
        operator,
        candidate,
        input_bytes,
        u64::from(UNIVERSE),
        iters,
        elapsed_ns,
        dispatch,
        notes,
    );
    sample.index_bytes = Some(input_bytes);
    sample.alloc_bytes = alloc_bytes;
    sample
}
