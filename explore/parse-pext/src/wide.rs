//! 定宽日期时间的小端 u64 布局。x86-64 是小端。
//!
//! 无年：`MM-DD HH:MM:SS.`
//!   w0 @ 0 = `MM-DD HH`，分隔符在字节 2、5
//!   w1 @ 6 = `HH:MM:SS`，分隔符在字节 2、5
//!   点在 [14]，小数从 [15]
//!
//! 有年：`YYYY-MM-DD HH:MM:SS.`
//!   wy @ 0 = `YYYY-MM-`，分隔符在字节 4、7
//!   wd @ 8 = `DD HH:MM`，分隔符在字节 2、5
//!   `:SS.` 在 [16, 20)，小数从 [20]

use crate::tail::{load_u16, load_u64};

pub(crate) const ASCII_ZERO: u64 = 0x3030_3030_3030_3030;

/// 字节 2 和 5。
pub(crate) const SEP_2_5: u64 = (0xFFu64 << 16) | (0xFFu64 << 40);
pub(crate) const SEP_DASH_SPACE: u64 = ((b'-' as u64) << 16) | ((b' ' as u64) << 40);
pub(crate) const SEP_COLON_COLON: u64 = ((b':' as u64) << 16) | ((b':' as u64) << 40);
pub(crate) const SEP_SPACE_COLON: u64 = ((b' ' as u64) << 16) | ((b':' as u64) << 40);

/// 字节 4 和 7。
pub(crate) const SEP_4_7: u64 = (0xFFu64 << 32) | (0xFFu64 << 56);
pub(crate) const SEP_DASH_DASH: u64 = ((b'-' as u64) << 32) | ((b'-' as u64) << 56);

/// 除字节 2、5 外都是数字位。
pub(crate) const DIGIT_EXCEPT_2_5: u64 = !SEP_2_5;
/// `YYYY-MM-` 的数字位：0,1,2,3,5,6。
pub(crate) const DIGIT_YEAR: u64 = 0x00FF_FF00_FFFF_FFFF;

/// 低 4 位，字节 0,1,3,4,6,7。给 `pext` 把成对数字压出来。
pub(crate) const PEXT_PAIRS: u64 = 0x0F
    | (0x0F << 8)
    | (0x0F << 24)
    | (0x0F << 32)
    | (0x0F << 48)
    | (0x0F << 56);

/// `YYYY-MM-` 的低 4 位：字节 0,1,2,3,5,6。
pub(crate) const PEXT_YEAR: u64 =
    0x0F | (0x0F << 8) | (0x0F << 16) | (0x0F << 24) | (0x0F << 40) | (0x0F << 48);

/// u32 `:SS.` 里两个秒数字（字节 1、2）的低 4 位。
pub(crate) const PEXT_SS: u64 = (0x0F << 8) | (0x0F << 16);

pub(crate) const SS_MASK: u32 = 0xFF | (0xFF << 24);
pub(crate) const SS_EXPECT: u32 = (b':' as u32) | ((b'.' as u32) << 24);

#[inline(always)]
pub(crate) fn seps_are(w: u64, mask: u64, expect: u64) -> bool {
    w & mask == expect
}

#[inline(always)]
pub(crate) fn digits_ok(w: u64, digit_mask: u64) -> bool {
    let filled = (w & digit_mask) | (ASCII_ZERO & !digit_mask);
    let high_ok = (filled & 0xF0F0_F0F0_F0F0_F0F0) == ASCII_ZERO;
    let low = filled & 0x0F0F_0F0F_0F0F_0F0F;
    high_ok && (low.wrapping_add(0x0606_0606_0606_0606) & 0xF0F0_F0F0_F0F0_F0F0) == 0
}

#[inline(always)]
pub(crate) fn dig_values(w: u64, digit_mask: u64) -> u64 {
    (w & digit_mask).wrapping_sub(ASCII_ZERO & digit_mask)
}

/// `dig` 的字节布局是 `[a0,a1,0,b0,b1,0,c0,c1]`，每对合成 10*hi+lo。
#[inline(always)]
pub(crate) fn packs3(dig: u64) -> (u8, u8, u8) {
    // 每个数字 <= 9，乘 10 不会进位到下一字节；被掩掉的分隔字节是 0。
    let tens = dig.wrapping_mul(10);
    let ones = (dig & 0xFF00_00FF_0000_FF00) >> 8;
    let s = tens.wrapping_add(ones);
    (
        (s & 0xff) as u8,
        ((s >> 24) & 0xff) as u8,
        ((s >> 48) & 0xff) as u8,
    )
}

#[inline(always)]
pub(crate) fn pack2_shift(dig: u64, shift: u32) -> u8 {
    let pair = ((dig >> shift) & 0xffff) as u32;
    ((pair.wrapping_mul(10) + (pair >> 8)) & 0xff) as u8
}

#[inline(always)]
pub(crate) fn pack4(dig: u64) -> u16 {
    let hi = pack2_shift(dig, 0) as u16;
    let lo = pack2_shift(dig, 16) as u16;
    hi * 100 + lo
}

#[inline(always)]
pub(crate) fn two_ascii_digits(w: u16) -> bool {
    let x = w as u32;
    let high_ok = (x & 0xF0F0) == 0x3030;
    let low = x & 0x0F0F;
    high_ok && (low.wrapping_add(0x0606) & 0xF0F0) == 0
}

#[inline(always)]
pub(crate) fn pack2_u16(w: u16) -> u8 {
    let d = w.wrapping_sub(0x3030) as u32;
    ((d.wrapping_mul(10) + (d >> 8)) & 0xff) as u8
}

#[inline(always)]
pub(crate) fn bcd_pairs(p: u64) -> (u8, u8, u8) {
    let a = ((p & 0xf) * 10 + ((p >> 4) & 0xf)) as u8;
    let b = (((p >> 8) & 0xf) * 10 + ((p >> 12) & 0xf)) as u8;
    let c = (((p >> 16) & 0xf) * 10 + ((p >> 20) & 0xf)) as u8;
    (a, b, c)
}

#[inline(always)]
pub(crate) fn bcd4(p: u64) -> u16 {
    let y0 = (p & 0xf) as u16;
    let y1 = ((p >> 4) & 0xf) as u16;
    let y2 = ((p >> 8) & 0xf) as u16;
    let y3 = ((p >> 12) & 0xf) as u16;
    y0 * 1000 + y1 * 100 + y2 * 10 + y3
}

#[inline(always)]
pub(crate) fn bcd2_at(p: u64, shift: u32) -> u8 {
    let a = (p >> shift) & 0xf;
    let b = (p >> (shift + 4)) & 0xf;
    (a * 10 + b) as u8
}

#[derive(Clone, Copy)]
pub(crate) enum Prefix {
    /// 第一个 u64，布局 `MM-DD HH`。
    NoYear(u64),
    /// 第一个 u64，布局 `YYYY-MM-`。
    Year(u64),
}

/// 用第一组 8 字节区分有年 / 无年。短于 16 字节不可能是合法行。
#[inline(always)]
pub(crate) fn classify(line: &[u8]) -> Option<Prefix> {
    if line.len() < 16 {
        return None;
    }
    let w0 = load_u64(line, 0);
    if seps_are(w0, SEP_2_5, SEP_DASH_SPACE) {
        Some(Prefix::NoYear(w0))
    } else if seps_are(w0, SEP_4_7, SEP_DASH_DASH) && line[10] == b' ' {
        Some(Prefix::Year(w0))
    } else {
        None
    }
}

#[inline(always)]
pub(crate) fn second_from_slice(line: &[u8]) -> Option<u8> {
    if line.len() < 21 || line[16] != b':' || line[19] != b'.' {
        return None;
    }
    let ss = load_u16(line, 17);
    if !two_ascii_digits(ss) {
        return None;
    }
    Some(pack2_u16(ss))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noyear_word_extracts_month_day_hour() {
        let w = u64::from_le_bytes(*b"11-20 23");
        assert!(seps_are(w, SEP_2_5, SEP_DASH_SPACE));
        assert!(digits_ok(w, DIGIT_EXCEPT_2_5));
        assert_eq!(packs3(dig_values(w, DIGIT_EXCEPT_2_5)), (11, 20, 23));
        assert!(!digits_ok(u64::from_le_bytes(*b"1a-20 23"), DIGIT_EXCEPT_2_5));
    }

    #[test]
    fn time_word_extracts_hour_minute_second() {
        let w = u64::from_le_bytes(*b"23:29:26");
        assert!(seps_are(w, SEP_2_5, SEP_COLON_COLON));
        assert_eq!(packs3(dig_values(w, DIGIT_EXCEPT_2_5)), (23, 29, 26));
    }

    #[test]
    fn year_word_extracts_year_and_month() {
        let w = u64::from_le_bytes(*b"2024-11-");
        assert!(seps_are(w, SEP_4_7, SEP_DASH_DASH));
        assert!(digits_ok(w, DIGIT_YEAR));
        let d = dig_values(w, DIGIT_YEAR);
        assert_eq!(pack4(d), 2024);
        assert_eq!(pack2_shift(d, 40), 11);
    }

    #[test]
    fn day_hour_minute_word() {
        let w = u64::from_le_bytes(*b"20 23:29");
        assert!(seps_are(w, SEP_2_5, SEP_SPACE_COLON));
        assert_eq!(packs3(dig_values(w, DIGIT_EXCEPT_2_5)), (20, 23, 29));
    }
}
