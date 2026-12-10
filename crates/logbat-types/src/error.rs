use std::fmt;

/// 调用方违反契约时返回。坏日志行不是错误，见 [`crate::ParsedLine`]。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// `requested` 不在 `0..len` 内。
    OutOfRange { requested: u64, len: u64 },
    /// `start > end`。
    InvertedRange { start: u64, end: u64 },
    /// 字面量 needle 为空。空 needle 不是“匹配一切”。
    EmptyNeedle,
    /// 索引构建时行界不单调，或下一行起点不等于 content.end + terminator_len。
    BadLine { line: u64 },
    /// 仅紧凑 u32 差分布局：单行跨度超过 `u32::MAX`。
    /// u64 布局不得用这个错误拒绝超过 4 GiB 的绝对偏移。
    GapTooWide { line: u64 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Error::OutOfRange { requested, len } => {
                write!(f, "offset or line {requested} out of range (len {len})")
            }
            Error::InvertedRange { start, end } => {
                write!(f, "inverted range {start}..{end}")
            }
            Error::EmptyNeedle => write!(f, "empty needle"),
            Error::BadLine { line } => write!(f, "bad line span at {line}"),
            Error::GapTooWide { line } => write!(f, "line gap exceeds layout width at {line}"),
        }
    }
}

impl std::error::Error for Error {}
