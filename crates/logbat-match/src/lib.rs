//! 字面量子串匹配。语义见 `docs/kernel.md` 第 6 节。
//!
//! `ascii_case_fold` 只折叠 ASCII `A-Z`/`a-z`。`>= 0x80` 的字节按原值比较。
//! 这不是 Unicode casefold，也不做单词边界。
//!
//! 四个入口都报告每一个起点（允许重叠），命中是绝对偏移 `[base + i, base + i + n)`。
//! 空 needle 返回 [`Error::EmptyNeedle`]，不追加。

mod baseline;
mod literal;
mod memmem_find;
mod specialized;
mod util;

use logbat_types::{ByteOffset, ByteSpan, Error};

pub use baseline::find_baseline;
pub use literal::LiteralMatcher;
pub use memmem_find::find_memmem;
pub use specialized::find_specialized;

/// 选中的实现。分派见 `docs/archive/README.md`。
///
/// 单词和多词用同一条对外规则：ASCII 折叠并且 needle 里真有字母时走
/// `find_specialized`，否则走 `find_memmem`。空格只改 specialized 内部锚点。
pub fn find_chosen(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if ascii_case_fold && crate::util::has_ascii_letter(needle) {
        find_specialized(base, hay, needle, ascii_case_fold, out)
    } else {
        find_memmem(base, hay, needle, ascii_case_fold, out)
    }
}
