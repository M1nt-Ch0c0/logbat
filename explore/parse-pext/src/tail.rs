//! 变长尾部：小数、pid/tid、级别、标签、消息。不分配。
//! 日期时间前缀不在这里做。

use logbat_types::{ByteOffset, ByteSpan, Level, ParsedLine, TimeOfDay};

#[inline(always)]
pub(crate) fn load_u64(line: &[u8], i: usize) -> u64 {
    debug_assert!(i + 8 <= line.len());
    unsafe { core::ptr::read_unaligned(line.as_ptr().add(i) as *const u64) }
}

#[inline(always)]
pub(crate) fn load_u32(line: &[u8], i: usize) -> u32 {
    debug_assert!(i + 4 <= line.len());
    unsafe { core::ptr::read_unaligned(line.as_ptr().add(i) as *const u32) }
}

#[inline(always)]
pub(crate) fn load_u16(line: &[u8], i: usize) -> u16 {
    debug_assert!(i + 2 <= line.len());
    unsafe { core::ptr::read_unaligned(line.as_ptr().add(i) as *const u16) }
}

#[inline(always)]
pub(crate) fn ranges_ok(month: u8, day: u8, hour: u8, minute: u8, second: u8) -> bool {
    (1..=12).contains(&month) && (1..=31).contains(&day) && hour <= 23 && minute <= 59 && second <= 59
}

#[cold]
#[inline(never)]
pub(crate) fn raw_at(base: ByteOffset, end: ByteOffset) -> ParsedLine {
    ParsedLine::raw(base, end)
}

/// 1..=9 位小数。第 10 位或 0 位返回 `None`。`i` 指向第一位。
#[inline(always)]
pub(crate) fn parse_frac_scalar(line: &[u8], mut i: usize) -> Option<(u32, u8, usize)> {
    let mut v = 0u32;
    let mut n = 0u8;
    while i < line.len() {
        let d = line[i].wrapping_sub(b'0');
        if d > 9 {
            break;
        }
        n += 1;
        if n > 9 {
            return None;
        }
        v = v * 10 + d as u32;
        i += 1;
    }
    if n == 0 {
        None
    } else {
        Some((v, n, i))
    }
}

#[inline(always)]
fn digits3(w: u32) -> bool {
    // 高字节填成 '0'，只校验低 3 字节。
    let x = (w & 0x00FF_FFFF) | 0x3000_0000;
    let high_ok = (x & 0xF0F0_F0F0) == 0x3030_3030;
    let low = x & 0x0F0F_0F0F;
    high_ok && (low.wrapping_add(0x0606_0606) & 0xF0F0_F0F0) == 0
}

#[inline(always)]
fn pack3(w: u32) -> u32 {
    let d0 = (w & 0xff).wrapping_sub(0x30);
    let d1 = ((w >> 8) & 0xff).wrapping_sub(0x30);
    let d2 = ((w >> 16) & 0xff).wrapping_sub(0x30);
    d0 * 100 + d1 * 10 + d2
}

#[inline(always)]
fn digits6(w: u64) -> bool {
    const MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
    let filled = (w & MASK) | (0x3030_3030_3030_3030 & !MASK);
    let high_ok = (filled & 0xF0F0_F0F0_F0F0_F0F0) == 0x3030_3030_3030_3030;
    let low = filled & 0x0F0F_0F0F_0F0F_0F0F;
    high_ok && (low.wrapping_add(0x0606_0606_0606_0606) & 0xF0F0_F0F0_F0F0_F0F0) == 0
}

#[inline(always)]
fn pack6(w: u64) -> u32 {
    const MASK: u64 = 0x0000_FFFF_FFFF_FFFF;
    const ZERO: u64 = 0x0000_3030_3030_3030;
    let d = (w & MASK).wrapping_sub(ZERO);
    let p0 = pair_at(d, 0) as u32;
    let p1 = pair_at(d, 16) as u32;
    let p2 = pair_at(d, 32) as u32;
    p0 * 10_000 + p1 * 100 + p2
}

#[inline(always)]
fn pair_at(dig: u64, shift: u32) -> u8 {
    let pair = ((dig >> shift) & 0xffff) as u32;
    ((pair.wrapping_mul(10) + (pair >> 8)) & 0xff) as u8
}

/// 小数。3 位和 6 位（logcat 常见宽度）走非对齐加载，其余走标量。
#[inline(always)]
pub(crate) fn parse_frac(line: &[u8], i: usize) -> Option<(u32, u8, usize)> {
    let n = line.len().saturating_sub(i);
    if n >= 4 {
        let w = load_u32(line, i);
        if (w >> 24) == b' ' as u32 && digits3(w) {
            return Some((pack3(w), 3, i + 3));
        }
    }
    // u64 会读 8 字节，所以至少要有 8 字节，不能只看 6 位加一个空格。
    if n >= 8 {
        let w = load_u64(line, i);
        if ((w >> 48) & 0xff) == b' ' as u64 && digits6(w) {
            return Some((pack6(w), 6, i + 6));
        }
    }
    parse_frac_scalar(line, i)
}

#[inline(always)]
fn skip_sp(line: &[u8], i: &mut usize) -> bool {
    let start = *i;
    let len = line.len();
    while *i < len && line[*i] == b' ' {
        *i += 1;
    }
    *i > start
}

/// 前导零不限长度，数值必须放进 `u32`。溢出即失败，而不是截断。
#[inline(always)]
fn read_u32(line: &[u8], mut i: usize) -> Option<(u32, usize)> {
    if i >= line.len() {
        return None;
    }
    let mut v = 0u32;
    let mut any = false;
    while i < line.len() {
        let d = line[i].wrapping_sub(b'0');
        if d > 9 {
            break;
        }
        any = true;
        v = v.checked_mul(10)?.checked_add(d as u32)?;
        i += 1;
    }
    if any {
        Some((v, i))
    } else {
        None
    }
}

#[inline(always)]
fn find_colon(line: &[u8], mut i: usize) -> Option<usize> {
    let len = line.len();
    while i < len {
        if line[i] == b':' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// `i` 指向小数后的第一个非数字（应当是空格）。失败返回 raw，不做半解析。
#[inline(always)]
pub(crate) fn finish(base: ByteOffset, line: &[u8], mut i: usize, time: TimeOfDay) -> ParsedLine {
    let end = base + line.len() as u64;
    if !skip_sp(line, &mut i) {
        return raw_at(base, end);
    }
    let Some((pid, ni)) = read_u32(line, i) else {
        return raw_at(base, end);
    };
    i = ni;
    if !skip_sp(line, &mut i) {
        return raw_at(base, end);
    }
    let Some((tid, ni)) = read_u32(line, i) else {
        return raw_at(base, end);
    };
    i = ni;
    if !skip_sp(line, &mut i) {
        return raw_at(base, end);
    }
    if i >= line.len() {
        return raw_at(base, end);
    }
    let Some(level) = Level::from_byte(line[i]) else {
        return raw_at(base, end);
    };
    i += 1;
    if !skip_sp(line, &mut i) {
        return raw_at(base, end);
    }
    let tag_from = i;
    let Some(colon) = find_colon(line, i) else {
        return raw_at(base, end);
    };
    let mut tag_to = colon;
    while tag_to > tag_from && line[tag_to - 1] == b' ' {
        tag_to -= 1;
    }
    i = colon + 1;
    while i < line.len() && line[i] == b' ' {
        i += 1;
    }
    ParsedLine {
        content: ByteSpan::new(base, end),
        well_formed: true,
        time: Some(time),
        pid: Some(pid),
        tid: Some(tid),
        level: Some(level),
        tag: ByteSpan::new(base + tag_from as u64, base + tag_to as u64),
        message: ByteSpan::new(base + i as u64, end),
    }
}
