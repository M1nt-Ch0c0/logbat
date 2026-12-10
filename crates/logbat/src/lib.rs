//! 把切行、threadtime 解析和字面过滤串成一条串行路径。
//! 组合路径是融合过滤：不先把命中行倒进位图再捞出来。
//! 位图和行索引的成本由各自的 crate 基准覆盖。

use logbat_match::find_chosen;
use logbat_parse::parse_chosen;
use logbat_scan::scan_dispatch;
use logbat_types::{
    line_kept, ByteOffset, ByteSpan, Error, LevelFilter, LineSpan, ScanState,
};

/// 扫描块大小。跨块半行由 [`scan_dispatch`] 的携带状态处理，行的绝对偏移仍落在整段缓冲里。
pub const PIPELINE_CHUNK: usize = 1024 * 1024;

/// 返回保留行的内容起点（绝对偏移，相对 `bytes[0]`）。
///
/// 包含项和排除项都在整行内容里做子串匹配，和 lognote 对整行做 show/hide 一样，不是只搜消息字段。
/// 空的包含列表表示没有包含约束。空 needle 返回 [`Error::EmptyNeedle`]。
/// 级别语义使用 [`line_kept`]，未解析行是否保留由 `level` 的 bit 0 决定。
pub fn pipeline_offsets(
    bytes: &[u8],
    level: LevelFilter,
    include: &[&[u8]],
    exclude: &[&[u8]],
    ascii_case_fold: bool,
    out: &mut Vec<ByteOffset>,
) -> Result<(), Error> {
    let mut state = ScanState::default();
    let mut lines = Vec::<LineSpan>::new();
    let mut hits = Vec::new();
    let mut off = 0usize;
    loop {
        let end = if off >= bytes.len() {
            off
        } else {
            (off + PIPELINE_CHUNK).min(bytes.len())
        };
        let eof = end == bytes.len();
        let buf = if off == end { &[][..] } else { &bytes[off..end] };
        state = scan_dispatch(off as u64, buf, state, eof, &mut lines);
        for line in lines.drain(..) {
            if keep_line(bytes, line, level, include, exclude, ascii_case_fold, &mut hits)? {
                out.push(line.content.start);
            }
        }
        if eof {
            break;
        }
        off = end;
    }
    Ok(())
}

fn keep_line(
    bytes: &[u8],
    line: LineSpan,
    level: LevelFilter,
    include: &[&[u8]],
    exclude: &[&[u8]],
    ascii_case_fold: bool,
    hits: &mut Vec<logbat_types::ByteSpan>,
) -> Result<bool, Error> {
    let text = slice_span(bytes, line.content)?;
    let parsed = parse_chosen(line.content.start, text);
    let include_empty = include.is_empty();
    let mut include_hit = false;
    if !include_empty {
        for needle in include {
            if any_hit(line.content.start, text, needle, ascii_case_fold, hits)? {
                include_hit = true;
                break;
            }
        }
    }
    let mut exclude_hit = false;
    for needle in exclude {
        if any_hit(line.content.start, text, needle, ascii_case_fold, hits)? {
            exclude_hit = true;
            break;
        }
    }
    Ok(line_kept(
        parsed.level,
        include_empty,
        include_hit,
        exclude_hit,
        level,
    ))
}

fn any_hit(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    hits: &mut Vec<ByteSpan>,
) -> Result<bool, Error> {
    hits.clear();
    find_chosen(base, hay, needle, ascii_case_fold, hits)?;
    Ok(!hits.is_empty())
}

fn slice_span(bytes: &[u8], span: ByteSpan) -> Result<&[u8], Error> {
    let len = bytes.len() as u64;
    if span.start > span.end || span.end > len {
        return Err(Error::OutOfRange {
            requested: span.end,
            len,
        });
    }
    let start = span.start as usize;
    let end = span.end as usize;
    Ok(&bytes[start..end])
}
