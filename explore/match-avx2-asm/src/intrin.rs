//! AVX2 intrinsic 首字节过滤。
//!
//! 广播 needle[0]，`vpcmpeqb` + `vpmovmskb`，对每个候选位核对完整 needle。
//! 重叠从下一字节继续，不按 needle 长度跳。fold 时对 32 字节块做 `A-Z` 范围判断，
//! 再 `vpor` 0x20。`>= 0x80` 不动。没有 AVX-512。

use std::arch::x86_64::{
    __m256i, _mm256_and_si256, _mm256_andnot_si256, _mm256_cmpeq_epi8, _mm256_cmpgt_epi8,
    _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_or_si256, _mm256_set1_epi8,
};

use logbat_types::{ByteOffset, ByteSpan, Error};

use crate::{eq_at, fold_ascii, push_hit};

#[inline(never)]
pub fn find_avx2_intrin(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    if hay.len() < needle.len() {
        return Ok(());
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("bmi1") {
            // SAFETY: 运行时已确认 AVX2 和 BMI1。内核只用 AVX2 + tzcnt，不用 AVX-512。
            unsafe { intrin_kernel(base, hay, needle, ascii_case_fold, out) };
            return Ok(());
        }
    }
    crate::find_baseline(base, hay, needle, ascii_case_fold, out)
}

/// 首字节过滤主循环。`trailing_zeros` 在 BMI1 下是 `tzcnt`。
///
/// # Safety
///
/// 调用方必须在支持 AVX2 和 BMI1 的 CPU 上调用。
#[target_feature(enable = "avx2,bmi1")]
#[inline(never)]
pub(crate) unsafe fn intrin_kernel(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    out: &mut Vec<ByteSpan>,
) {
    let n = needle.len();
    let limit = hay.len() + 1 - n;
    let first_b = if fold { fold_ascii(needle[0]) } else { needle[0] };
    let first = _mm256_set1_epi8(first_b as i8);
    let spl_at = _mm256_set1_epi8(0x40_u8 as i8);
    let spl_z = _mm256_set1_epi8(0x5A_u8 as i8);
    let spl_20 = _mm256_set1_epi8(0x20_u8 as i8);
    let simd_bound = hay.len() & !31;
    let mut i = 0usize;
    while i < simd_bound && i < limit {
        let ptr = hay.as_ptr().add(i) as *const __m256i;
        // SAFETY: i + 32 <= simd_bound <= hay.len()，不会越界读。
        let mut v = unsafe { _mm256_loadu_si256(ptr) };
        if fold {
            v = fold_az(v, spl_at, spl_z, spl_20);
        }
        let eq = _mm256_cmpeq_epi8(v, first);
        let mut mask = _mm256_movemask_epi8(eq) as u32;
        let valid = limit - i;
        if valid < 32 {
            mask &= (1u32 << valid) - 1;
        }
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            let pos = i + bit;
            if n == 1 || eq_at(hay, pos, needle, fold) {
                push_hit(out, base, pos, n);
            }
            mask &= mask - 1;
        }
        i += 32;
    }
    for pos in i..limit {
        if eq_at(hay, pos, needle, fold) {
            push_hit(out, base, pos, n);
        }
    }
}

/// `(x > '@') & !(x > 'Z')` 的字节 OR 上 0x20。有符号比较下 `>= 0x80` 不大于 `'@'`。
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn fold_az(v: __m256i, spl_at: __m256i, spl_z: __m256i, spl_20: __m256i) -> __m256i {
    let gt_at = _mm256_cmpgt_epi8(v, spl_at);
    let gt_z = _mm256_cmpgt_epi8(v, spl_z);
    let is_az = _mm256_andnot_si256(gt_z, gt_at);
    let add = _mm256_and_si256(is_az, spl_20);
    _mm256_or_si256(v, add)
}
