//! 只用 AVX2（VEX，16 字节，不读到 pid）检查日月时间是不是数字和分隔符。
//! 模式不符就走标量。变长 pid / 标签不做定宽 SIMD。

use logbat_types::{ByteOffset, ParsedLine, TimeOfDay};

use crate::scalar::parse_baseline;
use crate::tail::{finish, parse_frac, ranges_ok};

#[inline(always)]
fn u2(line: &[u8], i: usize) -> u8 {
    (line[i] - b'0') * 10 + (line[i + 1] - b'0')
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn mask16(p: *const u8, digit_mask: &[i8; 16], expect: &[i8; 16]) -> bool {
    use core::arch::x86_64::*;
    unsafe {
        let v = _mm_loadu_si128(p as *const __m128i);
        let gt_digit = _mm_cmpgt_epi8(v, _mm_set1_epi8(b'/' as i8));
        let le_digit = _mm_cmpgt_epi8(_mm_set1_epi8(b':' as i8), v);
        let is_digit = _mm_and_si128(gt_digit, le_digit);
        let dmask = _mm_loadu_si128(digit_mask.as_ptr() as *const __m128i);
        let digit_ok = _mm_cmpeq_epi8(_mm_and_si128(is_digit, dmask), dmask);
        let exp = _mm_loadu_si128(expect.as_ptr() as *const __m128i);
        // 数字位的期望是 0，比较时把数字位清掉，只对分隔符要求相等。
        let sep_ok = _mm_cmpeq_epi8(_mm_andnot_si128(dmask, v), exp);
        let both = _mm_and_si128(digit_ok, sep_ok);
        _mm_movemask_epi8(both) == 0xFFFF
    }
}

// 1 = 数字位，0 = 分隔符。期望向量里数字位填 0。
#[cfg(target_arch = "x86_64")]
const NOYEAR_DIGIT: [i8; 16] = [
    -1, -1, 0, -1, -1, 0, -1, -1, 0, -1, -1, 0, -1, -1, 0, -1,
];
#[cfg(target_arch = "x86_64")]
const NOYEAR_EXPECT: [i8; 16] = [
    0,
    0,
    b'-' as i8,
    0,
    0,
    b' ' as i8,
    0,
    0,
    b':' as i8,
    0,
    0,
    b':' as i8,
    0,
    0,
    b'.' as i8,
    0,
];

#[cfg(target_arch = "x86_64")]
const YEAR_DIGIT: [i8; 16] = [
    -1, -1, -1, -1, 0, -1, -1, 0, -1, -1, 0, -1, -1, 0, -1, -1,
];
#[cfg(target_arch = "x86_64")]
const YEAR_EXPECT: [i8; 16] = [
    0,
    0,
    0,
    0,
    b'-' as i8,
    0,
    0,
    b'-' as i8,
    0,
    0,
    b' ' as i8,
    0,
    0,
    b':' as i8,
    0,
    0,
];

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn try_noyear(line: &[u8]) -> Option<(TimeOfDay, usize)> {
    if line.len() < 16 || !mask16(line.as_ptr(), &NOYEAR_DIGIT, &NOYEAR_EXPECT) {
        return None;
    }
    let month = u2(line, 0);
    let day = u2(line, 3);
    let hour = u2(line, 6);
    let minute = u2(line, 9);
    let second = u2(line, 12);
    if !ranges_ok(month, day, hour, minute, second) {
        return None;
    }
    let (frac, frac_digits, i) = parse_frac(line, 15)?;
    Some((
        TimeOfDay {
            year: None,
            month,
            day,
            hour,
            minute,
            second,
            frac,
            frac_digits,
        },
        i,
    ))
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
unsafe fn try_year(line: &[u8]) -> Option<(TimeOfDay, usize)> {
    if line.len() < 21 || !mask16(line.as_ptr(), &YEAR_DIGIT, &YEAR_EXPECT) {
        return None;
    }
    if line[16] != b':' || line[19] != b'.' {
        return None;
    }
    let s0 = line[17].wrapping_sub(b'0');
    let s1 = line[18].wrapping_sub(b'0');
    if s0 > 9 || s1 > 9 {
        return None;
    }
    let year = (line[0] - b'0') as u16 * 1000
        + (line[1] - b'0') as u16 * 100
        + (line[2] - b'0') as u16 * 10
        + (line[3] - b'0') as u16;
    let month = u2(line, 5);
    let day = u2(line, 8);
    let hour = u2(line, 11);
    let minute = u2(line, 14);
    let second = s0 * 10 + s1;
    if !ranges_ok(month, day, hour, minute, second) {
        return None;
    }
    let (frac, frac_digits, i) = parse_frac(line, 20)?;
    Some((
        TimeOfDay {
            year: Some(year),
            month,
            day,
            hour,
            minute,
            second,
            frac,
            frac_digits,
        },
        i,
    ))
}

/// # Safety
/// 调用前必须确认当前 CPU 支持 AVX2。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
pub unsafe fn parse_avx2_hot(base: ByteOffset, line: &[u8]) -> ParsedLine {
    if let Some((time, i)) = try_noyear(line) {
        return finish(base, line, i, time);
    }
    if let Some((time, i)) = try_year(line) {
        return finish(base, line, i, time);
    }
    // 16 字节模式对不上（或根本没有 AVX 路径能表达的形状）再走标量。
    // 范围不合法时 try_* 返回 None，这里会再解析一次。标量对坏行同样给出 raw，结果一致。
    parse_baseline(base, line)
}

#[inline(never)]
pub fn parse_avx2_prefix(base: ByteOffset, line: &[u8]) -> ParsedLine {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx2") {
        return unsafe { parse_avx2_hot(base, line) };
    }
    parse_baseline(base, line)
}
