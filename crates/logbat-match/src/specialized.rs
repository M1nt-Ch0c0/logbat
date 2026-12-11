//! 不调用 memmem 的 AVX2 锚点过滤。
//!
//! 单词（不含 `0x20`）和多词（含 `0x20`）选锚不同，扫描核相同：
//! - 短单词（< 16）：首字节和末字节
//! - 长单词（>= 16）：两个最稀有字节
//! - 多词：两个最稀有且尽量不是空格的字节
//!
//! 锚点命中后再做整段比较。`n == 2` 时两个锚点就是整个 needle。
//! ASCII 折叠只比较 `A-Z`/`a-z` 的两种写法，`>= 0x80` 不折叠。这不是 Unicode。

#[cfg(target_arch = "x86_64")]
use std::arch::x86_64::{
    __m256i, _mm256_and_si256, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8,
    _mm256_or_si256, _mm256_set1_epi8,
};

use logbat_types::{ByteOffset, ByteSpan, Error};

use crate::util::{check_input, byte_eq, eq_at, push_hit, rarity};

pub fn find_specialized(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    check_input(base, hay, needle)?;
    if hay.len() < needle.len() {
        return Ok(());
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") {
            // 安全：上面已经确认本机有 AVX2，入口函数带 target_feature。
            unsafe { avx2_entry(base, hay, needle, ascii_case_fold, out) };
            return Ok(());
        }
    }
    search_scalar(base, hay, needle, ascii_case_fold, out);
    Ok(())
}

pub(crate) fn search_scalar(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    out: &mut Vec<ByteSpan>,
) {
    let n = needle.len();
    if n == 0 || hay.len() < n {
        return;
    }
    if n == 1 {
        for (i, &b) in hay.iter().enumerate() {
            if byte_eq(b, needle[0], fold) {
                push_hit(out, base, i, 1);
            }
        }
        return;
    }
    let (i0, i1) = choose_anchors(needle);
    debug_assert!(i0 < i1);
    let last = hay.len() - n;
    for start in 0..=last {
        if byte_eq(hay[start + i0], needle[i0], fold)
            && byte_eq(hay[start + i1], needle[i1], fold)
            && (n == 2 || eq_at(hay, start, needle, fold))
        {
            push_hit(out, base, start, n);
        }
    }
}

fn choose_anchors(needle: &[u8]) -> (usize, usize) {
    let n = needle.len();
    debug_assert!(n >= 2);
    if needle.contains(&b' ') {
        two_rarest(needle, true)
    } else if n >= 16 {
        two_rarest(needle, false)
    } else {
        (0, n - 1)
    }
}

fn two_rarest(needle: &[u8], phrase: bool) -> (usize, usize) {
    let n = needle.len();
    let score = |b: u8| -> i16 {
        if phrase && b == b' ' {
            -1
        } else {
            rarity(b)
        }
    };
    let mut best_i = 0usize;
    let mut best_s = i16::MIN;
    let mut second_i = 0usize;
    let mut second_s = i16::MIN;
    for i in 0..n {
        let s = score(needle[i]);
        if s > best_s {
            second_s = best_s;
            second_i = best_i;
            best_s = s;
            best_i = i;
        } else if i != best_i && s > second_s {
            second_s = s;
            second_i = i;
        }
    }
    if best_i == second_i {
        (0, n - 1)
    } else if best_i < second_i {
        (best_i, second_i)
    } else {
        (second_i, best_i)
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn avx2_entry(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    out: &mut Vec<ByteSpan>,
) {
    let n = needle.len();
    if n == 0 || hay.len() < n {
        return;
    }
    if n == 1 {
        if fold && needle[0].is_ascii_alphabetic() {
            avx2_one::<true>(base, hay, needle[0], fold, out);
        } else {
            avx2_one::<false>(base, hay, needle[0], fold, out);
        }
        return;
    }
    let (i0, i1) = choose_anchors(needle);
    debug_assert!(i0 < i1 && i1 < n);
    let d0 = fold && needle[i0].is_ascii_alphabetic();
    let d1 = fold && needle[i1].is_ascii_alphabetic();
    match (d0, d1) {
        (false, false) => avx2_two::<false, false>(base, hay, needle, fold, i0, i1, out),
        (true, false) => avx2_two::<true, false>(base, hay, needle, fold, i0, i1, out),
        (false, true) => avx2_two::<false, true>(base, hay, needle, fold, i0, i1, out),
        (true, true) => avx2_two::<true, true>(base, hay, needle, fold, i0, i1, out),
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn avx2_one<const DUAL: bool>(
    base: ByteOffset,
    hay: &[u8],
    byte: u8,
    fold: bool,
    out: &mut Vec<ByteSpan>,
) {
    let (a, b) = if DUAL {
        (byte.to_ascii_lowercase(), byte.to_ascii_uppercase())
    } else {
        (byte, byte)
    };
    let va = _mm256_set1_epi8(a as i8);
    let vb = _mm256_set1_epi8(b as i8);
    let ptr = hay.as_ptr();
    let mut i = 0usize;
    let chunks = hay.len() / 32 * 32;
    while i < chunks {
        let v = _mm256_loadu_si256(ptr.add(i) as *const __m256i);
        let mask = if DUAL {
            _mm256_movemask_epi8(_mm256_or_si256(
                _mm256_cmpeq_epi8(v, va),
                _mm256_cmpeq_epi8(v, vb),
            ))
        } else {
            _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, va))
        } as u32;
        if mask != 0 {
            emit_bits_cold(mask, i, 0, 1, hay, needle_empty(), false, base, out);
        }
        i += 32;
    }
    while i < hay.len() {
        if byte_eq(hay[i], byte, fold) {
            push_hit(out, base, i, 1);
        }
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn avx2_two<const D0: bool, const D1: bool>(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    i0: usize,
    i1: usize,
    out: &mut Vec<ByteSpan>,
) {
    let n = needle.len();
    let dist = i1 - i0;
    let b0 = needle[i0];
    let b1 = needle[i1];
    let (a0, c0) = if D0 {
        (b0.to_ascii_lowercase(), b0.to_ascii_uppercase())
    } else {
        (b0, b0)
    };
    let (a1, c1) = if D1 {
        (b1.to_ascii_lowercase(), b1.to_ascii_uppercase())
    } else {
        (b1, b1)
    };
    let va0 = _mm256_set1_epi8(a0 as i8);
    let vc0 = _mm256_set1_epi8(c0 as i8);
    let va1 = _mm256_set1_epi8(a1 as i8);
    let vc1 = _mm256_set1_epi8(c1 as i8);

    // `j` 是锚点 i0 在 hay 里的下标。合法起点是 `j - i0`。
    let j_last = hay.len() - n + i0;
    let mut j = i0;
    if j_last >= 31 {
        // n==2 时两个锚点就是整段 needle，命中很密，内联写出。
        // 更长的 needle 命中稀，把写出标成 cold，避免广播寄存器被挤到栈上。
        j = if n == 2 {
            scan_full::<D0, D1>(hay, base, out, j, j_last, dist, i0, va0, vc0, va1, vc1)
        } else {
            scan_chunks::<D0, D1>(
                hay, needle, fold, base, out, j, j_last, dist, i0, n, va0, vc0, va1, vc1,
            )
        };
    }
    while j <= j_last {
        let start = j - i0;
        if byte_eq(hay[j], b0, fold)
            && byte_eq(hay[j + dist], b1, fold)
            && (n == 2 || eq_at(hay, start, needle, fold))
        {
            push_hit(out, base, start, n);
        }
        j += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn scan_full<const D0: bool, const D1: bool>(
    hay: &[u8],
    base: ByteOffset,
    out: &mut Vec<ByteSpan>,
    mut j: usize,
    j_last: usize,
    dist: usize,
    i0: usize,
    va0: __m256i,
    vc0: __m256i,
    va1: __m256i,
    vc1: __m256i,
) -> usize {
    let ptr = hay.as_ptr();
    while j <= j_last - 31 {
        debug_assert!(j + dist + 31 < hay.len());
        let v0 = _mm256_loadu_si256(ptr.add(j) as *const __m256i);
        let v1 = _mm256_loadu_si256(ptr.add(j + dist) as *const __m256i);
        let m0 = if D0 {
            _mm256_or_si256(_mm256_cmpeq_epi8(v0, va0), _mm256_cmpeq_epi8(v0, vc0))
        } else {
            _mm256_cmpeq_epi8(v0, va0)
        };
        let m1 = if D1 {
            _mm256_or_si256(_mm256_cmpeq_epi8(v1, va1), _mm256_cmpeq_epi8(v1, vc1))
        } else {
            _mm256_cmpeq_epi8(v1, va1)
        };
        let mut mask = _mm256_movemask_epi8(_mm256_and_si256(m0, m1)) as u32;
        while mask != 0 {
            let bit = mask.trailing_zeros() as usize;
            push_hit(out, base, j + bit - i0, 2);
            mask &= mask - 1;
        }
        j += 32;
    }
    j
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn scan_chunks<const D0: bool, const D1: bool>(
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    base: ByteOffset,
    out: &mut Vec<ByteSpan>,
    mut j: usize,
    j_last: usize,
    dist: usize,
    i0: usize,
    n: usize,
    va0: __m256i,
    vc0: __m256i,
    va1: __m256i,
    vc1: __m256i,
) -> usize {
    let ptr = hay.as_ptr();
    while j <= j_last - 31 {
        // j+31 <= j_last，且 dist <= n-1-i0，故 j+dist+31 <= hay.len()-1。
        debug_assert!(j + dist + 31 < hay.len());
        let v0 = _mm256_loadu_si256(ptr.add(j) as *const __m256i);
        let v1 = _mm256_loadu_si256(ptr.add(j + dist) as *const __m256i);
        let m0 = if D0 {
            _mm256_or_si256(_mm256_cmpeq_epi8(v0, va0), _mm256_cmpeq_epi8(v0, vc0))
        } else {
            _mm256_cmpeq_epi8(v0, va0)
        };
        let m1 = if D1 {
            _mm256_or_si256(_mm256_cmpeq_epi8(v1, va1), _mm256_cmpeq_epi8(v1, vc1))
        } else {
            _mm256_cmpeq_epi8(v1, va1)
        };
        let mask = _mm256_movemask_epi8(_mm256_and_si256(m0, m1)) as u32;
        if mask != 0 {
            emit_bits_cold(mask, j, i0, n, hay, needle, fold, base, out);
        }
        j += 32;
    }
    j
}

#[cfg(target_arch = "x86_64")]
fn needle_empty() -> &'static [u8] {
    &[]
}

#[cfg(target_arch = "x86_64")]
#[cold]
#[inline(never)]
fn emit_bits_cold(
    mask: u32,
    j: usize,
    i0: usize,
    n: usize,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    base: ByteOffset,
    out: &mut Vec<ByteSpan>,
) {
    emit_bits(mask, j, i0, n, hay, needle, fold, base, out);
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn emit_bits(
    mut mask: u32,
    j: usize,
    i0: usize,
    n: usize,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    base: ByteOffset,
    out: &mut Vec<ByteSpan>,
) {
    while mask != 0 {
        let bit = mask.trailing_zeros() as usize;
        let start = j + bit - i0;
        if n <= 2 || eq_at(hay, start, needle, fold) {
            push_hit(out, base, start, n);
        }
        mask &= mask - 1;
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use logbat_types::{XorShift64, SEED_DIFF};

    #[test]
    fn scalar_matches_avx2_on_seeded_inputs() {
        if !std::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut rng = XorShift64::new(SEED_DIFF);
        let mut raw = vec![0u8; 400];
        for b in &mut raw {
            *b = (rng.next_u64() & 0xFF) as u8;
        }
        let needles: [&[u8]; 6] = [
            b"a",
            b"aa",
            b"Ab",
            b"foo bar",
            b"ActivityManager",
            b"Qzx7#kLmQzx7#kLm",
        ];
        for off in [0usize, 1, 7, 31, 63] {
            for len in [0usize, 1, 2, 3, 15, 16, 31, 32, 64, 200] {
                if off + len > raw.len() {
                    continue;
                }
                let hay = &raw[off..off + len];
                for needle in needles {
                    for fold in [false, true] {
                        let mut a = Vec::new();
                        let mut b = Vec::new();
                        search_scalar(10, hay, needle, fold, &mut a);
                        find_specialized(10, hay, needle, fold, &mut b).unwrap();
                        assert_eq!(a, b, "off={off} len={len} fold={fold} needle={needle:?}");
                    }
                }
            }
        }
    }
}
