use crate::Error;

/// 逻辑字节流上的绝对偏移。用 `u64`，禁止把超过 4 GiB 的偏移截成 `u32`。
pub type ByteOffset = u64;

/// 半开区间 `[start, end)`。
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ByteSpan {
    pub start: ByteOffset,
    pub end: ByteOffset,
}

impl ByteSpan {
    pub const fn new(start: ByteOffset, end: ByteOffset) -> Self {
        Self { start, end }
    }

    pub const fn empty(at: ByteOffset) -> Self {
        Self { start: at, end: at }
    }

    pub const fn len(self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    pub const fn checked(self) -> Result<Self, Error> {
        if self.start > self.end {
            Err(Error::InvertedRange {
                start: self.start,
                end: self.end,
            })
        } else {
            Ok(self)
        }
    }
}

/// 一行。`content` 不含行终结符。
///
/// `terminator_len`：`0` 表示流结束、这一行没有换行；`1` 表示 LF；`2` 表示 CRLF。
/// 裸 CR 不是终结符，算进行内容。见契约文档。
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct LineSpan {
    pub content: ByteSpan,
    pub terminator_len: u8,
}

impl LineSpan {
    pub const fn new(start: ByteOffset, end: ByteOffset, terminator_len: u8) -> Self {
        Self {
            content: ByteSpan::new(start, end),
            terminator_len,
        }
    }

    /// 下一行起点，等于 `content.end + terminator_len`。
    pub const fn next_start(self) -> ByteOffset {
        self.content.end + self.terminator_len as u64
    }
}

/// 跨块扫描的携带状态。
///
/// `partial_start`：当前未结束行的起点；块正好结束在行界上时为 `None`。
/// `prev_was_cr`：上一块最后一个字节是 CR，下一块若以 LF 开头则与该 CR 合成 CRLF。
/// 该 CR 的绝对偏移是下一块 `base - 1`，因此 `prev_was_cr` 为真时 `base` 必须大于 0。
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct ScanState {
    pub partial_start: Option<ByteOffset>,
    pub prev_was_cr: bool,
}

impl Default for ScanState {
    fn default() -> Self {
        Self {
            partial_start: None,
            prev_was_cr: false,
        }
    }
}

impl ScanState {
    pub const fn new(partial_start: Option<ByteOffset>, prev_was_cr: bool) -> Self {
        Self {
            partial_start,
            prev_was_cr,
        }
    }
}
