//! 同一批 `Vec<u64>` 上的三种置位计数。
//!
//! 100 万 bit 是 15625 个 word，没有不满的尾字。三种都扫完全部 word 再求和，不跳过零 word：
//!
//! - [`sum_count_ones`]：[`u64::count_ones`]。本包不打开 `+popcnt`，默认 release 应把它降成 SWAR。
//! - [`sum_popcnt_intrinsic`]：运行时确认 POPCNT 之后调用 [`core::arch::x86_64::_popcnt64`]。
//! - [`sum_popcnt_asm`]：`popcnt rcx, rcx`，只写 caller-saved 的 rcx。
//!
//! 求交基数是按 word 做 AND 再走同一条计数。不使用 AVX-512，也不把 `target-cpu` 设成 native。

use logbat_types::XorShift64;

/// 基准和正确性用的行号空间。能被 64 整除，所以 word 数正好是 15625。
pub const UNIVERSE: u32 = 1_000_000;
pub const NWORDS: usize = (UNIVERSE as usize) / 64;

#[cfg(not(target_arch = "x86_64"))]
compile_error!("popcnt-count is an x86_64 explore");

/// `numer/denom` 的伯努利位图，打包成 word。`rng` 从 `seed` 重新开始。
pub fn words_bernoulli(numer: u32, denom: u32, seed: u64) -> Vec<u64> {
    assert!(denom > 0 && numer <= denom);
    let (words, _) = fill_bernoulli(numer, denom, &mut XorShift64::new(seed));
    words
}

/// 同一种子上连续抽两张位图。第二张接着第一张的 rng。
pub fn words_bernoulli_pair(numer: u32, denom: u32, seed: u64) -> (Vec<u64>, Vec<u64>) {
    assert!(denom > 0 && numer <= denom);
    let mut rng = XorShift64::new(seed);
    let (a, _) = fill_bernoulli(numer, denom, &mut rng);
    let (b, _) = fill_bernoulli(numer, denom, &mut rng);
    (a, b)
}

fn fill_bernoulli(numer: u32, denom: u32, rng: &mut XorShift64) -> (Vec<u64>, u64) {
    let mut words = vec![0u64; NWORDS];
    let mut hits = 0u64;
    for i in 0..UNIVERSE {
        if rng.gen(denom) < numer {
            let i = i as usize;
            words[i / 64] |= 1u64 << (i % 64);
            hits += 1;
        }
    }
    (words, hits)
}

/// 全 0 或全 1。全 1 时每个 word 都是 `u64::MAX`，基数是 [`UNIVERSE`]。
pub fn words_filled(all_ones: bool) -> Vec<u64> {
    vec![if all_ones { u64::MAX } else { 0 }; NWORDS]
}

/// 可移植计数。调用方不要给本 crate 加 `+popcnt`，否则这里也会变成 `popcnt` 指令。
#[inline(never)]
pub fn sum_count_ones(words: &[u64]) -> u64 {
    let mut n = 0u64;
    for &w in words {
        n += u64::from(w.count_ones());
    }
    n
}

/// 运行时确认 POPCNT 之后的 intrinsic。检测不在 [`sum_popcnt_intrinsic_hot`] 的循环里。
#[inline(never)]
pub fn sum_popcnt_intrinsic(words: &[u64]) -> u64 {
    if !std::arch::is_x86_feature_detected!("popcnt") {
        return sum_count_ones(words);
    }
    // SAFETY: 上面确认了 POPCNT。hot 函数只执行 popcnt 和整数加法。
    unsafe { sum_popcnt_intrinsic_hot(words) }
}

/// 每个 word 一条 `_popcnt64`。必须在已经确认 POPCNT 的进程里调用。
#[target_feature(enable = "popcnt")]
#[inline(never)]
pub unsafe fn sum_popcnt_intrinsic_hot(words: &[u64]) -> u64 {
    let mut n = 0u64;
    for &w in words {
        // SAFETY: 调用方保证 POPCNT。`_popcnt64` 的计数域是 0..=64。
        n += core::arch::x86_64::_popcnt64(w as i64) as u64;
    }
    n
}

/// 每个 word 一条 `popcnt rcx, rcx`。只写 caller-saved 的 rcx。
#[inline(never)]
pub fn sum_popcnt_asm(words: &[u64]) -> u64 {
    if !std::arch::is_x86_feature_detected!("popcnt") {
        return sum_count_ones(words);
    }
    let mut n = 0u64;
    for &w in words {
        n += popcnt_asm_u64(w);
    }
    n
}

/// 两个位图按 word 做 AND，再用 [`u64::count_ones`] 求交基数。长度必须相同。
#[inline(never)]
pub fn and_sum_count_ones(a: &[u64], b: &[u64]) -> u64 {
    assert_eq!(a.len(), b.len());
    let mut n = 0u64;
    for i in 0..a.len() {
        n += u64::from((a[i] & b[i]).count_ones());
    }
    n
}

/// 按 word 做 AND，再用 `_popcnt64` 求和。检测在循环外。
#[inline(never)]
pub fn and_sum_popcnt_intrinsic(a: &[u64], b: &[u64]) -> u64 {
    assert_eq!(a.len(), b.len());
    if !std::arch::is_x86_feature_detected!("popcnt") {
        return and_sum_count_ones(a, b);
    }
    // SAFETY: 已确认 POPCNT。
    unsafe { and_sum_popcnt_intrinsic_hot(a, b) }
}

#[target_feature(enable = "popcnt")]
#[inline(never)]
unsafe fn and_sum_popcnt_intrinsic_hot(a: &[u64], b: &[u64]) -> u64 {
    let mut n = 0u64;
    for i in 0..a.len() {
        let w = a[i] & b[i];
        // SAFETY: 调用方保证 POPCNT。
        n += core::arch::x86_64::_popcnt64(w as i64) as u64;
    }
    n
}

/// 按 word 做 AND，再用 `popcnt rcx, rcx` 求和。
#[inline(never)]
pub fn and_sum_popcnt_asm(a: &[u64], b: &[u64]) -> u64 {
    if !std::arch::is_x86_feature_detected!("popcnt") {
        return and_sum_count_ones(a, b);
    }
    assert_eq!(a.len(), b.len());
    let mut n = 0u64;
    for i in 0..a.len() {
        n += popcnt_asm_u64(a[i] & b[i]);
    }
    n
}

/// `popcnt reg, reg`。rcx 是 caller-saved，不碰 rbx/rbp/r12–r15，也不碰栈。
#[inline(always)]
fn popcnt_asm_u64(x: u64) -> u64 {
    let mut out = x;
    // SAFETY: POPCNT 的寄存器形式只读写 rcx，并写标志位（默认 clobber）。
    unsafe {
        core::arch::asm!(
            "popcnt rcx, rcx",
            inout("rcx") out,
            options(pure, nomem, nostack),
        );
    }
    out
}

/// 孤立的 `count_ones`，方便 objdump 看单条降级，不参与计时。
#[inline(never)]
pub fn outline_count_ones(w: u64) -> u32 {
    w.count_ones()
}

/// 孤立的 `_popcnt64`，缺少 POPCNT 时使用可移植计数。
#[inline(never)]
pub fn outline_popcnt_intrinsic(w: u64) -> u32 {
    if !std::arch::is_x86_feature_detected!("popcnt") {
        return w.count_ones();
    }
    // SAFETY: 已确认 POPCNT。
    unsafe { outline_popcnt_intrinsic_hot(w) }
}

#[target_feature(enable = "popcnt")]
#[inline(never)]
unsafe fn outline_popcnt_intrinsic_hot(w: u64) -> u32 {
    // SAFETY: 调用方保证 POPCNT。
    core::arch::x86_64::_popcnt64(w as i64) as u32
}

/// 孤立的 `popcnt rcx, rcx`。
#[inline(never)]
pub fn outline_popcnt_asm(w: u64) -> u32 {
    if !std::arch::is_x86_feature_detected!("popcnt") {
        return w.count_ones();
    }
    popcnt_asm_u64(w) as u32
}
