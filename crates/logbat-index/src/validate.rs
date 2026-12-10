use logbat_types::{Error, LineSpan};

/// 检查一行，返回它的 `next_start`。
///
/// 不调用 [`LineSpan::next_start`]：终结符加法在 debug 下会把溢出变成 panic。
pub(crate) fn check_line(
    index: usize,
    count: usize,
    line: &LineSpan,
    prev_next: Option<u64>,
) -> Result<u64, Error> {
    let line_no = index as u64;
    let term = line.terminator_len;
    let last = index + 1 == count;
    if term > 2 || (term == 0 && !last) || line.content.start > line.content.end {
        return Err(Error::BadLine { line: line_no });
    }
    let Some(next) = line.content.end.checked_add(u64::from(term)) else {
        return Err(Error::BadLine { line: line_no });
    };
    if let Some(prev) = prev_next {
        if line.content.start != prev {
            return Err(Error::BadLine { line: line_no });
        }
    }
    Ok(next)
}

pub(crate) fn check_span_range(start: u64, end: u64, len: u64) -> Result<(), Error> {
    if start > end {
        Err(Error::InvertedRange { start, end })
    } else if end > len {
        Err(Error::OutOfRange {
            requested: end,
            len,
        })
    } else {
        Ok(())
    }
}

/// 单行跨度（到下一行起点）必须放进 `u32`。放不进就报错，不许截断。
pub(crate) fn fit_u32(value: u64, line: u64) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::GapTooWide { line })
}
