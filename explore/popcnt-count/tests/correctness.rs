//! 固定种子。三种计数必须相等，全 0 和全 1 也要相等。
//! 期望来自逐 bit 右移，不调用 `count_ones`。

use logbat_popcnt_count::{
    and_sum_count_ones, and_sum_popcnt_asm, and_sum_popcnt_intrinsic, outline_count_ones,
    outline_popcnt_asm, outline_popcnt_intrinsic, sum_count_ones, sum_popcnt_asm,
    sum_popcnt_intrinsic, words_bernoulli, words_bernoulli_pair, words_filled, NWORDS, UNIVERSE,
};
use logbat_types::SEED_DIFF;

fn oracle(words: &[u64]) -> u64 {
    let mut n = 0u64;
    for &mut_w in words {
        let mut w = mut_w;
        while w != 0 {
            n += w & 1;
            w >>= 1;
        }
    }
    n
}

fn assert_three(words: &[u64]) {
    let expect = oracle(words);
    assert_eq!(sum_count_ones(words), expect, "count_ones");
    assert_eq!(sum_popcnt_intrinsic(words), expect, "intrinsic");
    assert_eq!(sum_popcnt_asm(words), expect, "asm");
}

fn assert_and(a: &[u64], b: &[u64]) {
    let inter: Vec<u64> = a.iter().zip(b.iter()).map(|(x, y)| x & y).collect();
    let expect = oracle(&inter);
    assert_eq!(sum_count_ones(&inter), expect, "and then count_ones");
    assert_eq!(sum_popcnt_intrinsic(&inter), expect, "and then intrinsic");
    assert_eq!(sum_popcnt_asm(&inter), expect, "and then asm");
    assert_eq!(and_sum_count_ones(a, b), expect, "fused count_ones");
    assert_eq!(and_sum_popcnt_intrinsic(a, b), expect, "fused intrinsic");
    assert_eq!(and_sum_popcnt_asm(a, b), expect, "fused asm");
}

#[test]
fn universe_is_exact_words() {
    assert_eq!(UNIVERSE, 1_000_000);
    assert_eq!(NWORDS, 15_625);
    assert_eq!(UNIVERSE as usize, NWORDS * 64);
}

#[test]
fn cpu_has_popcnt_and_not_avx512() {
    assert!(
        std::arch::is_x86_feature_detected!("popcnt"),
        "this station requires POPCNT"
    );
    assert!(
        !std::arch::is_x86_feature_detected!("avx512f"),
        "this station must not be treated as AVX-512"
    );
}

#[test]
fn single_words_match() {
    let samples = [
        0u64,
        1,
        2,
        0x8000_0000_0000_0000,
        u64::MAX,
        0x5555_5555_5555_5555,
        0xAAAA_AAAA_AAAA_AAAA,
        0x0F0F_0F0F_0F0F_0F0F,
        0xFFFF_0000_FFFF_0000,
        0x0123_4567_89AB_CDEF,
    ];
    for w in samples {
        let expect = oracle(&[w]) as u32;
        assert_eq!(outline_count_ones(w), expect, "{w:#x} count_ones");
        assert_eq!(outline_popcnt_intrinsic(w), expect, "{w:#x} intrinsic");
        assert_eq!(outline_popcnt_asm(w), expect, "{w:#x} asm");
        assert_eq!(w.count_ones(), expect);
    }
}

#[test]
fn empty_slice_is_zero() {
    assert_three(&[]);
}

#[test]
fn all_zero_and_all_one() {
    let zero = words_filled(false);
    let ones = words_filled(true);
    assert_eq!(zero.len(), NWORDS);
    assert_eq!(ones.len(), NWORDS);
    assert_three(&zero);
    assert_three(&ones);
    assert_eq!(sum_count_ones(&zero), 0);
    assert_eq!(sum_count_ones(&ones), u64::from(UNIVERSE));
    assert_and(&zero, &zero);
    assert_and(&ones, &ones);
    assert_and(&ones, &zero);
    assert_eq!(and_sum_count_ones(&ones, &zero), 0);
    assert_eq!(and_sum_popcnt_asm(&ones, &ones), u64::from(UNIVERSE));
}

#[test]
fn seeded_rates_and_intersection() {
    // 0/1 是全 0。1/1 是全 1。其余是任务里的选择率。
    let rates = [
        (0u32, 1u32),
        (1, 1000),
        (1, 100),
        (1, 10),
        (1, 2),
        (1, 1),
    ];
    for (numer, denom) in rates {
        let words = words_bernoulli(numer, denom, SEED_DIFF);
        assert_eq!(words.len(), NWORDS);
        assert_three(&words);
        let (a, b) = words_bernoulli_pair(numer, denom, SEED_DIFF);
        assert_and(&a, &b);
        // 与自己相交等于自己的基数。
        assert_eq!(and_sum_popcnt_intrinsic(&a, &a), sum_count_ones(&a));
        assert_eq!(and_sum_popcnt_asm(&a, &a), sum_popcnt_asm(&a));
    }
}

#[test]
fn tail_pattern_is_just_words() {
    // 函数不认识 universe，尾部高位如果没清掉就会被算进去。这里锁住这个行为。
    let words = vec![1u64 << 63, 0x1];
    assert_three(&words);
    assert_eq!(sum_popcnt_asm(&words), 2);
}
