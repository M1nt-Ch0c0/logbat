//! 定宽日期时间：非对齐 u64，减 `'0'`，乘法常量把数字对拼出来。
//! 不调用 `parse_baseline`。

use logbat_types::{ByteOffset, ParsedLine, TimeOfDay};

use crate::tail::{finish, load_u64, parse_frac, ranges_ok, raw_at};
use crate::wide::{
    classify, dig_values, digits_ok, pack2_shift, pack4, packs3, second_from_slice, seps_are, Prefix,
    DIGIT_EXCEPT_2_5, DIGIT_YEAR, SEP_2_5, SEP_COLON_COLON, SEP_SPACE_COLON,
};

#[inline(always)]
fn noyear(line: &[u8], w0: u64) -> Option<(TimeOfDay, usize)> {
    if line.len() < 16 || line[14] != b'.' {
        return None;
    }
    let w1 = load_u64(line, 6);
    if !seps_are(w1, SEP_2_5, SEP_COLON_COLON) {
        return None;
    }
    if !digits_ok(w0, DIGIT_EXCEPT_2_5) || !digits_ok(w1, DIGIT_EXCEPT_2_5) {
        return None;
    }
    let (month, day, hour_a) = packs3(dig_values(w0, DIGIT_EXCEPT_2_5));
    let (hour, minute, second) = packs3(dig_values(w1, DIGIT_EXCEPT_2_5));
    // 两段重叠的小时必须一致；布局对了的话这是同一对字节。
    if hour != hour_a || !ranges_ok(month, day, hour, minute, second) {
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

#[inline(always)]
fn year(line: &[u8], wy: u64) -> Option<(TimeOfDay, usize)> {
    if line.len() < 21 {
        return None;
    }
    let wd = load_u64(line, 8);
    if !seps_are(wd, SEP_2_5, SEP_SPACE_COLON) {
        return None;
    }
    if !digits_ok(wy, DIGIT_YEAR) || !digits_ok(wd, DIGIT_EXCEPT_2_5) {
        return None;
    }
    let second = second_from_slice(line)?;
    let dy = dig_values(wy, DIGIT_YEAR);
    let year = pack4(dy);
    let month = pack2_shift(dy, 40);
    let (day, hour, minute) = packs3(dig_values(wd, DIGIT_EXCEPT_2_5));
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

#[inline(always)]
pub fn parse_swar(base: ByteOffset, line: &[u8]) -> ParsedLine {
    let parsed = match classify(line) {
        Some(Prefix::NoYear(w0)) => noyear(line, w0),
        Some(Prefix::Year(w0)) => year(line, w0),
        None => None,
    };
    match parsed {
        Some((time, i)) => finish(base, line, i, time),
        None => raw_at(base, base + line.len() as u64),
    }
}
