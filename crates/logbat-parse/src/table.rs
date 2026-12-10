//! 字节类别表驱动：先按「数字 / 空格 / 冒号 / 其它」切出连续段，再解释段长。
//! 控制流是段扫描，不是基线那种定宽下标。

use logbat_types::{ByteOffset, Level, ParsedLine};

use crate::{finish, reject, Parts};

const OTHER: u8 = 0;
const DIGIT: u8 = 1;
const SPACE: u8 = 2;
const COLON: u8 = 3;

const fn build_class() -> [u8; 256] {
    let mut c = [OTHER; 256];
    let mut d = 0u8;
    while d < 10 {
        c[(b'0' + d) as usize] = DIGIT;
        d += 1;
    }
    c[b' ' as usize] = SPACE;
    c[b':' as usize] = COLON;
    c
}

static CLASS: [u8; 256] = build_class();

#[inline]
pub fn parse_table(base: ByteOffset, line: &[u8]) -> ParsedLine {
    match try_parse(line) {
        Some(parts) => finish(base, line, parts),
        None => reject(base, line),
    }
}

fn try_parse(line: &[u8]) -> Option<Parts> {
    let (year, month, day, mut i) = date_runs(line)?;
    if class_at(line, i) != Some(SPACE) || class_at(line, i + 1) == Some(SPACE) {
        return None;
    }
    i += 1;

    let (hour, after_hour) = fixed_digits(line, i, 2)?;
    if class_at(line, after_hour) != Some(COLON) {
        return None;
    }
    let (minute, after_min) = fixed_digits(line, after_hour + 1, 2)?;
    if class_at(line, after_min) != Some(COLON) {
        return None;
    }
    let (second, after_sec) = fixed_digits(line, after_min + 1, 2)?;
    if line.get(after_sec) != Some(&b'.') {
        return None;
    }
    let frac_end = run(line, after_sec + 1, DIGIT);
    let frac_digits = frac_end - (after_sec + 1);
    if !(1..=9).contains(&frac_digits) {
        return None;
    }
    let frac = accum(&line[after_sec + 1..frac_end]);

    i = space_run(line, frac_end)?;
    let pid_end = run(line, i, DIGIT);
    let pid = accum_u32(&line[i..pid_end])?;
    i = space_run(line, pid_end)?;
    let tid_end = run(line, i, DIGIT);
    let tid = accum_u32(&line[i..tid_end])?;
    i = space_run(line, tid_end)?;

    let level = Level::from_byte(*line.get(i)?)?;
    i = space_run(line, i + 1)?;
    let (tag_start, tag_end, msg_start) = tag_by_class(line, i)?;

    Some(Parts {
        year,
        month,
        day,
        hour,
        minute,
        second,
        frac,
        frac_digits: frac_digits as u8,
        pid,
        tid,
        level,
        tag_start,
        tag_end,
        msg_start,
    })
}

fn date_runs(line: &[u8]) -> Option<(Option<u16>, u8, u8, usize)> {
    let d0 = run(line, 0, DIGIT);
    if d0 == 4 {
        if line.get(4) != Some(&b'-') {
            return None;
        }
        let year = accum(&line[0..4]) as u16;
        let m1 = run(line, 5, DIGIT);
        if m1 - 5 != 2 || line.get(m1) != Some(&b'-') {
            return None;
        }
        let day1 = run(line, m1 + 1, DIGIT);
        if day1 - (m1 + 1) != 2 {
            return None;
        }
        Some((
            Some(year),
            accum(&line[5..m1]) as u8,
            accum(&line[m1 + 1..day1]) as u8,
            day1,
        ))
    } else if d0 == 2 {
        if line.get(2) != Some(&b'-') {
            return None;
        }
        let day1 = run(line, 3, DIGIT);
        if day1 - 3 != 2 {
            return None;
        }
        Some((
            None,
            accum(&line[0..2]) as u8,
            accum(&line[3..day1]) as u8,
            day1,
        ))
    } else {
        None
    }
}

/// 从 `i` 起，类别不是冒号的字节都算标签原文，再丢掉尾部空格。
fn tag_by_class(line: &[u8], mut i: usize) -> Option<(usize, usize, usize)> {
    let tag_start = i;
    let mut tag_end = i;
    loop {
        let c = class_at(line, i)?;
        if c == COLON {
            break;
        }
        if c != SPACE {
            tag_end = i + 1;
        }
        i += 1;
    }
    i += 1;
    while class_at(line, i) == Some(SPACE) {
        i += 1;
    }
    Some((tag_start, tag_end, i))
}

#[inline(always)]
fn class_at(line: &[u8], i: usize) -> Option<u8> {
    line.get(i).map(|b| CLASS[*b as usize])
}

fn run(line: &[u8], mut i: usize, class: u8) -> usize {
    while class_at(line, i) == Some(class) {
        i += 1;
    }
    i
}

fn space_run(line: &[u8], i: usize) -> Option<usize> {
    let j = run(line, i, SPACE);
    if j == i {
        None
    } else {
        Some(j)
    }
}

fn fixed_digits(line: &[u8], i: usize, width: usize) -> Option<(u8, usize)> {
    let end = run(line, i, DIGIT);
    if end - i != width {
        return None;
    }
    Some((accum(&line[i..end]) as u8, end))
}

fn accum(bytes: &[u8]) -> u32 {
    let mut v = 0u32;
    for &b in bytes {
        v = v * 10 + u32::from(b - b'0');
    }
    v
}

fn accum_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in bytes {
        v = v.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(v)
}
