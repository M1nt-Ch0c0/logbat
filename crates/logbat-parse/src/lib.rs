//! threadtime 字段解析。文法见仓库根目录 `CONTRACT.md` 第 5 节。
//!
//! 三个候选的控制流故意不同：
//! - [`parse_baseline`] 按字段做定宽标量读取；
//! - [`parse_table`] 用字节类别表扫出连续段再解释；
//! - [`parse_swar`] 用非对齐整数加载检查定宽日期时间前缀，其余走标量。
//!
//! 快路径不分配。坏行只保留整行 `content`，其余字段清空。
//! 行尾单独一个 `\r`（CRLF 没剥干净）判为坏行，避免把终结符吃进消息；
//! 消息中间的 `\r` 仍按任意字节保留。

mod baseline;
mod swar;
mod table;

use logbat_types::{ByteOffset, ByteSpan, Level, ParsedLine, TimeOfDay};

pub use baseline::parse_baseline;
pub use swar::parse_swar;
pub use table::parse_table;

/// 最终采用的实现。依据见本 crate 的 `DECISION.md`。
#[inline]
pub fn parse_chosen(base: ByteOffset, line: &[u8]) -> ParsedLine {
    parse_swar(base, line)
}

pub(crate) struct Parts {
    year: Option<u16>,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    frac: u32,
    frac_digits: u8,
    pid: u32,
    tid: u32,
    level: Level,
    tag_start: usize,
    tag_end: usize,
    msg_start: usize,
}

#[cold]
#[inline(never)]
pub(crate) fn reject(base: ByteOffset, line: &[u8]) -> ParsedLine {
    ParsedLine::raw(base, base + line.len() as u64)
}

#[inline(always)]
pub(crate) fn finish(base: ByteOffset, line: &[u8], p: Parts) -> ParsedLine {
    if line.last() == Some(&b'\r')
        || !(1..=12).contains(&p.month)
        || !(1..=31).contains(&p.day)
        || p.hour > 23
        || p.minute > 59
        || p.second > 59
        || !(1..=9).contains(&p.frac_digits)
        || p.tag_start > p.tag_end
        || p.tag_end > line.len()
        || p.msg_start > line.len()
    {
        return reject(base, line);
    }
    let b = base;
    let n = line.len() as u64;
    ParsedLine {
        content: ByteSpan::new(b, b + n),
        well_formed: true,
        time: Some(TimeOfDay {
            year: p.year,
            month: p.month,
            day: p.day,
            hour: p.hour,
            minute: p.minute,
            second: p.second,
            frac: p.frac,
            frac_digits: p.frac_digits,
        }),
        pid: Some(p.pid),
        tid: Some(p.tid),
        level: Some(p.level),
        tag: ByteSpan::new(b + p.tag_start as u64, b + p.tag_end as u64),
        message: ByteSpan::new(b + p.msg_start as u64, b + n),
    }
}

/// 级别之后：至少一个空格、标签、冒号、消息。`i` 指向级别字节的下一字节。
#[inline(always)]
pub(crate) fn tag_and_message(line: &[u8], mut i: usize) -> Option<(usize, usize, usize)> {
    if line.get(i) != Some(&b' ') {
        return None;
    }
    i += 1;
    while line.get(i) == Some(&b' ') {
        i += 1;
    }
    let tag_start = i;
    let mut tag_end = i;
    while i < line.len() && line[i] != b':' {
        if line[i] != b' ' {
            tag_end = i + 1;
        }
        i += 1;
    }
    if i >= line.len() {
        return None;
    }
    i += 1;
    while i < line.len() && line[i] == b' ' {
        i += 1;
    }
    Some((tag_start, tag_end, i))
}

#[inline(always)]
pub(crate) fn read_u32(line: &[u8], mut i: usize) -> Option<(u32, usize)> {
    if !line.get(i).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut v: u32 = 0;
    while i < line.len() && line[i].is_ascii_digit() {
        let d = u32::from(line[i] - b'0');
        v = v.checked_mul(10)?.checked_add(d)?;
        i += 1;
    }
    Some((v, i))
}

#[inline(always)]
pub(crate) fn skip_spaces(line: &[u8], mut i: usize) -> Option<usize> {
    if line.get(i) != Some(&b' ') {
        return None;
    }
    i += 1;
    while line.get(i) == Some(&b' ') {
        i += 1;
    }
    Some(i)
}
