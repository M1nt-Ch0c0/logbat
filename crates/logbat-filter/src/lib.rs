//! 过滤候选集合的三种表示：顺序标记、升序行号、位图。
//!
//! 一行是否保留的语义以 `logbat_types::line_kept` 为准，见仓库根目录 `CONTRACT.md` 第 7 节。
//! [`regex_line_hits`] 只用 Rust `regex` crate，不是 `java.util.regex`。

#![deny(unsafe_code)]

mod bitmap;
mod scan;
mod sorted;

pub use bitmap::{popcount_words, popcount_words_avx512, popcount_words_narrow, BitmapCandidates};
pub use scan::ScanCandidates;
pub use sorted::SortedCandidates;

use logbat_types::Error;

/// `start > universe` 或 `end > universe` 报 [`Error::OutOfRange`]（先看起点）。
/// 两端都在范围内且 `start > end` 报 [`Error::InvertedRange`]。
pub(crate) fn check_range(universe: u32, start: u32, end: u32) -> Result<(), Error> {
    if start > universe {
        return Err(Error::OutOfRange {
            requested: u64::from(start),
            len: u64::from(universe),
        });
    }
    if end > universe {
        return Err(Error::OutOfRange {
            requested: u64::from(end),
            len: u64::from(universe),
        });
    }
    if start > end {
        return Err(Error::InvertedRange {
            start: u64::from(start),
            end: u64::from(end),
        });
    }
    Ok(())
}

pub(crate) fn debug_same_universe(a: u32, b: u32) {
    debug_assert_eq!(
        a, b,
        "intersect/union/subtract require equal universes"
    );
}

/// 在每一行上做正则搜索，返回命中的行号（升序、不重复）。
///
/// 这是 Rust regex（`regex::bytes::RegexBuilder`，`unicode(false)`），不是 `java.util.regex`。
/// 没有反向引用，也没有环视。`case_insensitive` 只打开这个引擎的大小写不敏感开关，
/// 在 `unicode(false)` 下折叠的是 ASCII。编译失败时返回错误的 `Display` 文本。
pub fn regex_line_hits(
    lines: &[&[u8]],
    pattern: &str,
    case_insensitive: bool,
) -> Result<Vec<u32>, String> {
    let re = regex::bytes::RegexBuilder::new(pattern)
        .unicode(false)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|err| err.to_string())?;
    debug_assert!(lines.len() <= u32::MAX as usize);
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if re.is_match(line) {
            hits.push(i as u32);
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests;
