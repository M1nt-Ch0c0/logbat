//! 定宽日期和时间前缀用非对齐的整数加载一次查完，pid/tid/标签再走标量。
//!
//! 无年份的前 16 字节是 `MM-DD HH:MM:SS.D`，有年份的前 21 字节是
//! `YYYY-MM-DD HH:MM:SS.D`。分隔符用掩码比对，数字位用半字节判定，
//! 不沿基线逐个字节比较。

use logbat_types::{ByteOffset, Level, ParsedLine};

use crate::{finish, read_u32, reject, skip_spaces, tag_and_message, Parts};

#[inline]
pub fn parse_swar(base: ByteOffset, line: &[u8]) -> ParsedLine {
    match try_parse(line) {
        Some(parts) => finish(base, line, parts),
        None => reject(base, line),
    }
}

fn try_parse(line: &[u8]) -> Option<Parts> {
    // 最短合法行：无年 24 字节，有年 29 字节。不够就不要做 8 字节加载。
    if line.len() < 24 {
        return None;
    }
    if line.get(4) == Some(&b'-') {
        if line.len() < 29 {
            return None;
        }
        parse_year(line)
    } else {
        parse_no_year(line)
    }
}

fn parse_no_year(line: &[u8]) -> Option<Parts> {
    // 0        8
    // MM-DD HH :MM:SS.D
    let w0 = load8(line, 0);
    let w1 = load8(line, 8);
    // w0 的 '-' 在字节 2，空格在字节 5。
    const M0: u64 = (0xFFu64 << 16) | (0xFFu64 << 40);
    const E0: u64 = ((b'-' as u64) << 16) | ((b' ' as u64) << 40);
    // w1: ':' MM ':' SS '.' D
    const M1: u64 = 0xFFu64 | (0xFFu64 << 24) | (0xFFu64 << 48);
    const E1: u64 = (b':' as u64) | ((b':' as u64) << 24) | ((b'.' as u64) << 48);
    if (w0 & M0) != E0 || (w1 & M1) != E1 {
        return None;
    }
    if !digits_ok(with_zeros(w0, M0)) || !digits_ok(with_zeros(w1, M1)) {
        return None;
    }
    let month = pair(w0, 0);
    let day = pair(w0, 3);
    let hour = pair(w0, 6);
    let minute = pair(w1, 1);
    let second = pair(w1, 4);
    let frac0 = byte_digit(w1, 7);
    scalar_tail(
        line, 16, None, month, day, hour, minute, second, frac0, 1,
    )
}

fn parse_year(line: &[u8]) -> Option<Parts> {
    // 0        8        16
    // YYYY-MM- DD HH:MM :SS.Dxxx
    let w0 = load8(line, 0);
    let w1 = load8(line, 8);
    let w2 = load8(line, 16);
    // w0: YYYY '-' MM '-'，横线在字节 4 和 7。
    const M0: u64 = (0xFFu64 << 32) | (0xFFu64 << 56);
    const E0: u64 = ((b'-' as u64) << 32) | ((b'-' as u64) << 56);
    // w1: DD ' ' HH ':' MM
    const M1: u64 = (0xFFu64 << 16) | (0xFFu64 << 40);
    const E1: u64 = ((b' ' as u64) << 16) | ((b':' as u64) << 40);
    // w2: ':' SS '.' D ??? —— 分隔符只约束前 5 字节里的 ':' 和 '.'。
    const M2: u64 = 0xFFu64 | (0xFFu64 << 24);
    const E2: u64 = (b':' as u64) | ((b'.' as u64) << 24);
    // 数字检查只留字节 1、2、4，其余填成 '0'。
    const N2: u64 = 0xFFu64 | (0xFFu64 << 24) | (0xFFu64 << 40) | (0xFFu64 << 48) | (0xFFu64 << 56);
    if (w0 & M0) != E0 || (w1 & M1) != E1 || (w2 & M2) != E2 {
        return None;
    }
    if !digits_ok(with_zeros(w0, M0))
        || !digits_ok(with_zeros(w1, M1))
        || !digits_ok(with_zeros(w2, N2))
    {
        return None;
    }
    let year = byte_digit(w0, 0) as u16 * 1000
        + byte_digit(w0, 1) as u16 * 100
        + byte_digit(w0, 2) as u16 * 10
        + byte_digit(w0, 3) as u16;
    let month = pair(w0, 5);
    let day = pair(w1, 0);
    let hour = pair(w1, 3);
    let minute = pair(w1, 6);
    let second = pair(w2, 1);
    let frac0 = byte_digit(w2, 4);
    scalar_tail(
        line,
        21,
        Some(year),
        month,
        day,
        hour,
        minute,
        second,
        frac0,
        1,
    )
}

/// `i` 指向第一个小数位的下一字节。前缀已经确认那一位是数字。
fn scalar_tail(
    line: &[u8],
    mut i: usize,
    year: Option<u16>,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    mut frac: u32,
    mut frac_digits: u8,
) -> Option<Parts> {
    while i < line.len() && line[i].is_ascii_digit() {
        frac_digits += 1;
        if frac_digits > 9 {
            return None;
        }
        frac = frac * 10 + u32::from(line[i] - b'0');
        i += 1;
    }
    i = skip_spaces(line, i)?;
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

#[inline(always)]
fn load8(line: &[u8], at: usize) -> u64 {
    let s = &line[at..at + 8];
    u64::from_le_bytes(s.try_into().unwrap())
}

/// 每个字节都是 `0`..=`9`。先把高半字节限制成 `0x3`，再看低半字节是否 `<= 9`。
/// 低半字节加 6 最多进到本字节的 bit 4，不会串到下一个字节。
#[inline(always)]
fn digits_ok(v: u64) -> bool {
    let x = v ^ 0x3030_3030_3030_3030;
    let high = x & 0xF0F0_F0F0_F0F0_F0F0;
    let low = x & 0x0F0F_0F0F_0F0F_0F0F;
    let spilled = low.wrapping_add(0x0606_0606_0606_0606) & 0xF0F0_F0F0_F0F0_F0F0;
    (high | spilled) == 0
}

#[inline(always)]
fn with_zeros(v: u64, mask: u64) -> u64 {
    (v & !mask) | (0x3030_3030_3030_3030 & mask)
}

#[inline(always)]
fn byte_digit(v: u64, idx: u32) -> u32 {
    u32::from(((v >> (idx * 8)) as u8).wrapping_sub(b'0'))
}

#[inline(always)]
fn pair(v: u64, idx: u32) -> u8 {
    (byte_digit(v, idx) * 10 + byte_digit(v, idx + 1)) as u8
}

#[cfg(test)]
mod tests {
    use super::digits_ok;

    #[test]
    fn digits_ok_matches_per_byte() {
        for pos in 0..8 {
            for b in 0..=255u16 {
                let mut bytes = [b'0'; 8];
                bytes[pos] = b as u8;
                let v = u64::from_le_bytes(bytes);
                let expect = (b as u8).is_ascii_digit();
                assert_eq!(digits_ok(v), expect, "pos {pos} byte {b}");
            }
        }
        let mut bytes = [0u8; 8];
        for pos in 0..7 {
            for &a in &[0u8, b'/', b'0', b'9', b':', b' ', b'-', 0xFF] {
                for &b in &[0u8, b'/', b'0', b'9', b':', b' ', b'-', 0xFF] {
                    bytes.fill(b'5');
                    bytes[pos] = a;
                    bytes[pos + 1] = b;
                    let v = u64::from_le_bytes(bytes);
                    let expect = bytes.iter().all(u8::is_ascii_digit);
                    assert_eq!(digits_ok(v), expect);
                }
            }
        }
    }
}
