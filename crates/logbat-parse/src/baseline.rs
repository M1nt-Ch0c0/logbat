//! 朴素基线：游标按字段定宽前进，每个分隔符单独比较。

use logbat_types::{ByteOffset, Level, ParsedLine};

use crate::{finish, read_u32, reject, skip_spaces, tag_and_message, Parts};

#[inline]
pub fn parse_baseline(base: ByteOffset, line: &[u8]) -> ParsedLine {
    match try_parse(line) {
        Some(parts) => finish(base, line, parts),
        None => reject(base, line),
    }
}

fn try_parse(line: &[u8]) -> Option<Parts> {
    let (year, month, day, mut i) = parse_date(line)?;
    let (hour, minute, second, frac, frac_digits, next) = parse_time(line, i)?;
    i = skip_spaces(line, next)?;
    let (pid, next) = read_u32(line, i)?;
    i = skip_spaces(line, next)?;
    let (tid, next) = read_u32(line, i)?;
    i = skip_spaces(line, next)?;
    let level = Level::from_byte(*line.get(i)?)?;
    let (tag_start, tag_end, msg_start) = tag_and_message(line, i + 1)?;
    Some(Parts {
        year,
        month,
        day,
        hour,
        minute,
        second,
        frac,
        frac_digits,
        pid,
        tid,
        level,
        tag_start,
        tag_end,
        msg_start,
    })
}

/// `YYYY-MM-DD ` 或 `MM-DD `。返回的下标在那个唯一空格之后。
fn parse_date(line: &[u8]) -> Option<(Option<u16>, u8, u8, usize)> {
    if line.get(4) == Some(&b'-') {
        let year = four(line, 0)?;
        if *line.get(7)? != b'-' {
            return None;
        }
        let month = two(line, 5)?;
        let day = two(line, 8)?;
        if *line.get(10)? != b' ' {
            return None;
        }
        Some((Some(year), month, day, 11))
    } else {
        if *line.get(2)? != b'-' {
            return None;
        }
        let month = two(line, 0)?;
        let day = two(line, 3)?;
        if *line.get(5)? != b' ' {
            return None;
        }
        Some((None, month, day, 6))
    }
}

/// `HH:MM:SS.DIGITS`，DIGITS 为 1..=9 位。返回下标停在小数之后。
fn parse_time(line: &[u8], i: usize) -> Option<(u8, u8, u8, u32, u8, usize)> {
    let hour = two(line, i)?;
    if *line.get(i + 2)? != b':' {
        return None;
    }
    let minute = two(line, i + 3)?;
    if *line.get(i + 5)? != b':' {
        return None;
    }
    let second = two(line, i + 6)?;
    if *line.get(i + 8)? != b'.' {
        return None;
    }
    let start = i + 9;
    let mut j = start;
    let mut frac: u32 = 0;
    while j < line.len() && line[j].is_ascii_digit() {
        if j - start >= 9 {
            return None;
        }
        frac = frac * 10 + u32::from(line[j] - b'0');
        j += 1;
    }
    let digits = j - start;
    if digits == 0 {
        return None;
    }
    Some((hour, minute, second, frac, digits as u8, j))
}

fn two(line: &[u8], i: usize) -> Option<u8> {
    let a = *line.get(i)?;
    let b = *line.get(i + 1)?;
    if !a.is_ascii_digit() || !b.is_ascii_digit() {
        return None;
    }
    Some((a - b'0') * 10 + (b - b'0'))
}

fn four(line: &[u8], i: usize) -> Option<u16> {
    let s = line.get(i..i + 4)?;
    if s.iter().any(|b| !b.is_ascii_digit()) {
        return None;
    }
    Some(
        u16::from(s[0] - b'0') * 1000
            + u16::from(s[1] - b'0') * 100
            + u16::from(s[2] - b'0') * 10
            + u16::from(s[3] - b'0'),
    )
}
