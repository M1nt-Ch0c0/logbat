use std::{hint::black_box, path::PathBuf};

use logbat_filter::{popcount_words, popcount_words_avx512, popcount_words_narrow};
use logbat_types::{sample_from_elapsed, time_ns, write_report, Machine, XorShift64, SEED_BENCH};

fn main() {
    let mut rng = XorShift64::new(SEED_BENCH);
    let words: Vec<u64> = (0..1 << 20).map(|_| rng.next_u64()).collect();
    let mut samples = Vec::new();
    let mut candidates: [(&str, fn(&[u64]) -> u64); 2] = [
        ("popcnt", popcount_words_narrow),
        ("avx512vpopcntdq", popcount_words_avx512),
    ];
    let order = std::env::var("LOGBAT_POPCOUNT_AB").unwrap_or_else(|_| "ab".into());
    match order.as_str() {
        "ab" => {}
        "ba" => candidates.reverse(),
        _ => panic!("expected ab or ba"),
    }
    for len in [1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 64, 65, 128, 512, 15625, words.len()] {
        let input = &words[..len];
        let expected = input.iter().map(|w| u64::from(w.count_ones())).sum::<u64>();
        assert_eq!(popcount_words(input), expected);
        let iters = ((1 << 22) / len).clamp(16, 200_000) as u64;
        for (name, count) in candidates {
            assert_eq!(count(input), expected);
            let elapsed = time_ns(4, iters, || {
                black_box(count(black_box(input)));
            });
            let mut sample = sample_from_elapsed(
                "bitmap-cardinality",
                name,
                8 * len as u64,
                0,
                iters,
                elapsed,
                "runtime",
                &format!("SEED_BENCH u64 words, order={order}, result checked against count_ones"),
            );
            sample.alloc_bytes = Some(0);
            samples.push(sample);
        }
    }
    let path = std::env::var_os("LOGBAT_POPCOUNT_REPORT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/popcount.json"));
    write_report(&path, &Machine::current(), &samples).expect("write popcount report");
}
