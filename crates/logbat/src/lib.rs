//! 把切行、threadtime 解析和字面过滤串成一条串行路径。
//! 组合路径是融合过滤：不先把命中行倒进位图再捞出来。
//! 位图和行索引的成本由各自的 crate 基准覆盖。

use logbat_match::LiteralMatcher;
use logbat_parse::parse_chosen;
use logbat_scan::scan_dispatch;
pub use logbat_types::{ByteOffset, Error, Level, LevelFilter};
use logbat_types::{ByteSpan, LineSpan, ScanState};

/// 扫描块大小。跨块半行由 [`scan_dispatch`] 的携带状态处理，行的绝对偏移仍落在整段缓冲里。
pub const PIPELINE_CHUNK: usize = 1024 * 1024;

/// 把保留行的起始字节偏移追加到 `out`（相对 `bytes[0]`）。复用时可先调用 `out.clear()`。
///
/// ```
/// use logbat::{pipeline_offsets, LevelFilter};
/// let mut offsets = Vec::new();
/// pipeline_offsets(b"ok\r\nERROR: timeout\n", LevelFilter::all(),
///                  &[b"error"], &[], true, &mut offsets)?;
/// assert_eq!(offsets, [4]);
/// # Ok::<(), logbat::Error>(())
/// ```
///
/// 包含项和排除项都在整行内容里做子串匹配，和 lognote 对整行做 show/hide 一样，不是只搜消息字段。
/// 空的包含列表表示没有包含约束。空 needle 返回 [`Error::EmptyNeedle`]。
/// 级别语义使用 [`logbat_types::line_kept`]，未解析行是否保留由 `level` 的 bit 0 决定。
pub fn pipeline_offsets(
    bytes: &[u8],
    level: LevelFilter,
    include: &[&[u8]],
    exclude: &[&[u8]],
    ascii_case_fold: bool,
    out: &mut Vec<ByteOffset>,
) -> Result<(), Error> {
    let include = prepare_literals(include, ascii_case_fold)?;
    let exclude = prepare_literals(exclude, ascii_case_fold)?;
    let mut state = ScanState::default();
    let mut lines = Vec::<LineSpan>::new();
    let mut off = 0usize;
    for buf in bytes.chunks(PIPELINE_CHUNK) {
        let end = off + buf.len();
        let eof = end == bytes.len();
        state = scan_dispatch(off as u64, buf, state, eof, &mut lines);
        for line in lines.drain(..) {
            let text = slice_span(bytes, line.content)?;
            if (level == LevelFilter::all()
                || level.allows(parse_chosen(line.content.start, text).level))
                && (include.is_empty() || include.iter().any(|matcher| matcher.is_match(text)))
                && !exclude.iter().any(|matcher| matcher.is_match(text))
            {
                out.push(line.content.start);
            }
        }
        off = end;
    }
    Ok(())
}

fn prepare_literals<'a>(
    needles: &[&'a [u8]],
    ascii_case_fold: bool,
) -> Result<Vec<LiteralMatcher<'a>>, Error> {
    needles
        .iter()
        .map(|needle| LiteralMatcher::new(needle, ascii_case_fold))
        .collect()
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
