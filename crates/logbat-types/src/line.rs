use crate::{ByteOffset, ByteSpan, Error, Level};

/// 时间字段。不做日历合法性检查（2 月 31 日仍算合法）。
/// `frac` 是小数点后的整数，`frac_digits` 是它的位数（1..=9）。
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct TimeOfDay {
    pub year: Option<u16>,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub frac: u32,
    pub frac_digits: u8,
}

/// threadtime 一行的解析结果。快路径只返回数值和字节区间，不分配 `String`。
///
/// `well_formed == false` 时：`content` 仍是整行原始区间；时间、pid、tid、级别为 `None`；
/// `tag` 与 `message` 是起点处的空区间。不允许“半解析”：要么字段齐全，要么全部清空。
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ParsedLine {
    pub content: ByteSpan,
    pub well_formed: bool,
    pub time: Option<TimeOfDay>,
    pub pid: Option<u32>,
    pub tid: Option<u32>,
    pub level: Option<Level>,
    pub tag: ByteSpan,
    pub message: ByteSpan,
}

impl ParsedLine {
    pub const fn raw(start: ByteOffset, end: ByteOffset) -> Self {
        Self {
            content: ByteSpan::new(start, end),
            well_formed: false,
            time: None,
            pid: None,
            tid: None,
            level: None,
            tag: ByteSpan::empty(start),
            message: ByteSpan::empty(start),
        }
    }
}

/// 行号 → 字节范围，以及字节偏移 → 行号。
///
/// `line_span` 返回的 `content` 不含终结符，`terminator_len` 必须保留。
/// 只存 u32 偏移的布局如果会截断超过 4 GiB 的绝对偏移，就不得作为默认实现。
pub trait LineIndex {
    fn line_count(&self) -> u64;
    fn line_span(&self, line: u64) -> Result<crate::LineSpan, Error>;
    /// 落在该行半开区间 `[line_start, next_line_start)` 内的偏移，包括终结符字节。
    /// 等于流末尾的偏移返回 [`Error::OutOfRange`]。
    fn line_at_offset(&self, offset: ByteOffset) -> Result<u64, Error>;
    /// 追加 `[start, end)` 的行，按行号升序。
    fn spans(&self, start: u64, end: u64, out: &mut Vec<crate::LineSpan>) -> Result<(), Error>;
    fn index_bytes(&self) -> u64;
}

/// 行号候选集合。行号空间是 `0..universe`，用 `u32`：位图无法覆盖任意 u64 行数。
/// 字节偏移仍然是 `u64`。超过 `u32::MAX` 行不在本算子的范围内。
pub trait CandidateSet {
    fn universe(&self) -> u32;
    fn count(&self) -> u64;
    /// `line >= universe` 时返回 `false`，不报错。
    fn contains(&self, line: u32) -> bool;
    /// 最小的被选中行号，且 `>= pos`。`pos >= universe` 时返回 `None`。
    fn next_from(&self, pos: u32) -> Option<u32>;
    /// 追加 `[start, end)` 内被选中的行号，升序、不重复。
    /// `start > end` 或任一端点 `> universe` 时返回 [`Error::OutOfRange`] 或 [`Error::InvertedRange`]。
    /// `start == end`（且都 `<= universe`）追加空，返回 `Ok`。
    fn collect_range(&self, start: u32, end: u32, out: &mut Vec<u32>) -> Result<(), Error>;
}
