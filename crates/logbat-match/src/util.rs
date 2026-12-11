//! 共享的字节比较。ASCII 折叠只动 `A-Z`/`a-z`，`>= 0x80` 保持原值。这不是 Unicode。

use logbat_types::{ByteOffset, ByteSpan, Error};

#[inline]
pub(crate) fn check_input(base: ByteOffset, hay: &[u8], needle: &[u8]) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    let max_len = u64::MAX - base;
    if hay.len() as u64 > max_len {
        return Err(Error::OutOfRange { requested: hay.len() as u64, len: max_len });
    }
    Ok(())
}

#[inline(always)]
pub(crate) fn push_hit(out: &mut Vec<ByteSpan>, base: ByteOffset, start: usize, n: usize) {
    let s = base + start as u64;
    out.push(ByteSpan::new(s, s + n as u64));
}

/// `fold == false` 时是严格相等。折叠用 `u8::to_ascii_lowercase`，不动非 ASCII 字母。
#[inline(always)]
pub(crate) fn byte_eq(a: u8, b: u8, fold: bool) -> bool {
    a == b || (fold && a.to_ascii_lowercase() == b.to_ascii_lowercase())
}

#[inline(always)]
pub(crate) fn eq_at(hay: &[u8], start: usize, needle: &[u8], fold: bool) -> bool {
    let Some(window) = hay.get(start..start + needle.len()) else {
        return false;
    };
    if !fold {
        window == needle
    } else {
        window
            .iter()
            .zip(needle.iter())
            .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
    }
}

#[inline]
pub(crate) fn has_ascii_letter(needle: &[u8]) -> bool {
    needle.iter().any(|b| b.is_ascii_alphabetic())
}

/// 越大越适合当锚点。空格在日志里很常见，分数最低。
#[inline]
pub(crate) fn rarity(b: u8) -> i16 {
    match b {
        b' ' => 0,
        b'e' | b'E' | b't' | b'T' | b'a' | b'A' | b'o' | b'O' | b'i' | b'I' | b'n'
        | b'N' | b's' | b'S' | b'h' | b'H' | b'r' | b'R' => 2,
        b'a'..=b'z' | b'A'..=b'Z' => 4,
        b'0'..=b'9' => 6,
        b'\n' | b'\r' | b'\t' => 1,
        _ => 10,
    }
}

pub(crate) fn rarest_index(needle: &[u8]) -> usize {
    let mut best_i = 0;
    let mut best_s = i16::MIN;
    for (i, &b) in needle.iter().enumerate() {
        // 短语里不要把空格当锚。
        let s = if b == b' ' { -1 } else { rarity(b) };
        if s > best_s {
            best_s = s;
            best_i = i;
        }
    }
    best_i
}
