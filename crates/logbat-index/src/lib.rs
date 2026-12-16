//! 行索引。三种布局都实现 [`logbat_types::LineIndex`]。
//!
//! 默认布局是 [`DefaultIndex`]，选择理由见 `docs/archive/README.md`。

#![deny(unsafe_code)]

mod aos;
mod chunked;
mod soa;
mod validate;

pub use aos::AosIndex;
pub use chunked::{ChunkedIndex, CHUNK_LINES};
pub use soa::SoaIndex;

/// 默认行索引：[`ChunkedIndex`]。
///
/// 100 万行上体积最小，随机 `line_at_offset` 也最快。普通行长可以表示超过 4 GiB 的绝对偏移。
/// 数字和取舍见 `docs/archive/README.md`。
pub type DefaultIndex = ChunkedIndex;
