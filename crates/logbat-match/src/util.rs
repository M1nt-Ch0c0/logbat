//! 共享的字节比较。ASCII 折叠只动 `A-Z`/`a-z`，`>= 0x80` 保持原值。这不是 Unicode。

use logbat_types::{ByteOffset, ByteSpan};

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
