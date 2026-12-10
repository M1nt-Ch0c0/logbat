//! 标量基线。逐字节读定宽字段，不走 u64 / PEXT / AVX。

use logbat_types::{ByteOffset, ParsedLine, TimeOfDay};

use crate::tail::{finish, parse_frac_scalar, ranges_ok, raw_at};

#[inline(always)]
fn read_exact(line: &[u8], i: usize, n: usize) -> Option<u32> {
    let s = line.get(i..i + n)?;
    let mut v = 0u32;
    for &b in s {
        let d = b.wrapping_sub(b'0');
        if d > 9 {
            return None;
        }
        v = v * 10 + d as u32;
    }
    Some(v)
}

#[inline(always)]
fn looks_year(line: &[u8]) -> bool {
    line.len() >= 11 && line[4] == b'-' && line[7] == b'-' && line[10] == b' '
}

fn time_at(line: &[u8], mut i: usize, year: Option<u16>, month: u8, day: u8) -> Option<(TimeOfDay, usize)> {
    let hour = read_exact(line, i, 2)? as u8;
    i += 2;
    if *line.get(i)? != b':' {
        return None;
    }
    i += 1;
    let minute = read_exact(line, i, 2)? as u8;
    i += 2;
    if *line.get(i)? != b':' {
        return None;
    }
    i += 1;
    let second = read_exact(line, i, 2)? as u8;
    i += 2;
    if *line.get(i)? != b'.' {
        return None;
    }
    i += 1;
    if !ranges_ok(month, day, hour, minute, second) {
        return None;
    }
    let (frac, frac_digits, i) = parse_frac_scalar(line, i)?;
    Some((
        TimeOfDay {
            year,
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

fn scalar_year(line: &[u8]) -> Option<(TimeOfDay, usize)> {
    let year = read_exact(line, 0, 4)? as u16;
    if line.get(4) != Some(&b'-') {
        return None;
    }
    let month = read_exact(line, 5, 2)? as u8;
    if line.get(7) != Some(&b'-') {
        return None;
    }
    let day = read_exact(line, 8, 2)? as u8;
    if line.get(10) != Some(&b' ') {
        return None;
    }
    time_at(line, 11, Some(year), month, day)
}

fn scalar_noyear(line: &[u8]) -> Option<(TimeOfDay, usize)> {
    let month = read_exact(line, 0, 2)? as u8;
    if line.get(2) != Some(&b'-') {
        return None;
    }
    let day = read_exact(line, 3, 2)? as u8;
    if line.get(5) != Some(&b' ') {
        return None;
    }
    time_at(line, 6, None, month, day)
}

#[inline(always)]
pub fn parse_baseline(base: ByteOffset, line: &[u8]) -> ParsedLine {
    let parsed = if looks_year(line) {
        scalar_year(line)
    } else {
        scalar_noyear(line)
    };
    match parsed {
        Some((time, i)) => finish(base, line, i, time),
        None => raw_at(base, base + line.len() as u64),
    }
}
