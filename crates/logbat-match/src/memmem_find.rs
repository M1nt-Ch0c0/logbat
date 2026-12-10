//! 大小写敏感路径只用 `memchr::memmem::Finder`。
//! ASCII 折叠没有现成 Finder：相同折叠类走线性跑长，其余用 `memchr` / `memchr2` 锚点再核对。
//! 折叠只作用于 `A-Z`/`a-z`，不是 Unicode。

use memchr::memmem::Finder;

use logbat_types::{ByteOffset, ByteSpan, Error};

use crate::util::{eq_at, has_ascii_letter, push_hit, rarity};

pub fn find_memmem(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    if hay.len() < needle.len() {
        return Ok(());
    }
    if ascii_case_fold && has_ascii_letter(needle) {
        if let Some(lower) = fold_class(needle) {
            fold_run(base, hay, needle.len(), lower, out);
        } else {
            fold_anchor(base, hay, needle, out);
        }
    } else {
        sensitive(base, hay, needle, out);
    }
    Ok(())
}

/// 敏感搜索。一元 needle（全部字节相同，含单字节）用 Finder 定位每一段连续字节，
/// 再把这段里所有重叠起点一次写出。其它 needle 每次命中后只前进 1，避免漏掉重叠。
fn sensitive(base: ByteOffset, hay: &[u8], needle: &[u8], out: &mut Vec<ByteSpan>) {
    let n = needle.len();
    let finder = Finder::new(needle);
    if needle.iter().all(|&b| b == needle[0]) {
        let byte = needle[0];
        let mut from = 0;
        while from + n <= hay.len() {
            let Some(rel) = finder.find(&hay[from..]) else {
                break;
            };
            let start = from + rel;
            let run = run_len(&hay[start..], byte);
            if run < n {
                from = start + 1;
                continue;
            }
            let last = start + run - n;
            let mut i = start;
            while i <= last {
                push_hit(out, base, i, n);
                i += 1;
            }
            from = last + 1;
        }
        return;
    }

    let mut from = 0;
    while from + n <= hay.len() {
        let Some(rel) = finder.find(&hay[from..]) else {
            break;
        };
        let i = from + rel;
        push_hit(out, base, i, n);
        from = i + 1;
    }
}

fn run_len(hay: &[u8], byte: u8) -> usize {
    let wide = u64::from(byte).wrapping_mul(0x0101_0101_0101_0101);
    let mut i = 0;
    while i + 8 <= hay.len() {
        let w = u64::from_le_bytes(hay[i..i + 8].try_into().unwrap());
        if w != wide {
            break;
        }
        i += 8;
    }
    while i < hay.len() && hay[i] == byte {
        i += 1;
    }
    i
}

/// needle 每个字节折叠后都等于同一个值时返回该小写字节。
fn fold_class(needle: &[u8]) -> Option<u8> {
    let lower = needle[0].to_ascii_lowercase();
    if needle.iter().all(|&b| b.to_ascii_lowercase() == lower) {
        Some(lower)
    } else {
        None
    }
}

fn fold_run(base: ByteOffset, hay: &[u8], n: usize, lower: u8, out: &mut Vec<ByteSpan>) {
    let mut i = 0;
    while i < hay.len() {
        if hay[i].to_ascii_lowercase() != lower {
            i += 1;
            continue;
        }
        let run_start = i;
        i += 1;
        while i < hay.len() && hay[i].to_ascii_lowercase() == lower {
            i += 1;
        }
        if i - run_start >= n {
            let last = i - n;
            for start in run_start..=last {
                push_hit(out, base, start, n);
            }
        }
    }
}

fn fold_anchor(base: ByteOffset, hay: &[u8], needle: &[u8], out: &mut Vec<ByteSpan>) {
    let idx = rarest_index(needle);
    let anchor = needle[idx];
    let lo = anchor.to_ascii_lowercase();
    let up = anchor.to_ascii_uppercase();
    if lo == up {
        for abs in memchr::memchr_iter(lo, hay) {
            try_fold(base, hay, needle, idx, abs, out);
        }
    } else {
        for abs in memchr::memchr2_iter(lo, up, hay) {
            try_fold(base, hay, needle, idx, abs, out);
        }
    }
}

fn try_fold(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    idx: usize,
    abs: usize,
    out: &mut Vec<ByteSpan>,
) {
    if abs < idx {
        return;
    }
    let start = abs - idx;
    if eq_at(hay, start, needle, true) {
        push_hit(out, base, start, needle.len());
    }
}

fn rarest_index(needle: &[u8]) -> usize {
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
