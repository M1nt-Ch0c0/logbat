//! 大小写敏感路径使用 `memchr::memmem`。重叠从命中起点 + 1 继续，不用非重叠迭代器。
//! 大小写不敏感没有 memmem 的 ASCII-fold API：先按字节折叠再搜索。折叠是 1:1 的，
//! 下标与原串一致。`>= 0x80` 不折叠。这不是 Unicode casefold。

use logbat_types::{ByteOffset, ByteSpan, Error};
use memchr::memmem::Finder;

use crate::{fold_ascii, push_hit};

#[inline(never)]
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
    if ascii_case_fold {
        let folded_needle: Vec<u8> = needle.iter().copied().map(fold_ascii).collect();
        let folded_hay: Vec<u8> = hay.iter().copied().map(fold_ascii).collect();
        search(base, &folded_hay, &folded_needle, out);
    } else {
        search(base, hay, needle, out);
    }
    Ok(())
}

fn search(base: ByteOffset, hay: &[u8], needle: &[u8], out: &mut Vec<ByteSpan>) {
    let finder = Finder::new(needle);
    let n = needle.len();
    let mut i = 0;
    while i + n <= hay.len() {
        match finder.find(&hay[i..]) {
            Some(rel) => {
                let at = i + rel;
                push_hit(out, base, at, n);
                i = at + 1;
            }
            None => break,
        }
    }
}
