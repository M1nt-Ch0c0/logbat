use logbat_types::{ByteOffset, Error, LineIndex, LineSpan};

use crate::validate::{check_line, check_span_range};

/// 起点数组 + 终结符长度 + 流末尾哨兵。
///
/// `starts` 长度是行数加一：`starts[i]` 是第 i 行的 content 起点，
/// `starts[n]` 是流末尾。`content.end = starts[i + 1] - terminator_len`。
#[derive(Clone, Debug)]
pub struct SoaIndex {
    starts: Vec<u64>,
    terms: Vec<u8>,
}

impl SoaIndex {
    pub fn build(lines: &[LineSpan]) -> Result<Self, Error> {
        let mut starts = Vec::with_capacity(lines.len().saturating_add(1));
        let mut terms = Vec::with_capacity(lines.len());
        let mut prev = None;
        for (i, line) in lines.iter().enumerate() {
            let next = check_line(i, lines.len(), line, prev)?;
            if i == 0 {
                starts.push(line.content.start);
            }
            terms.push(line.terminator_len);
            starts.push(next);
            prev = Some(next);
        }
        debug_assert!(starts.is_empty() || starts.len() == terms.len() + 1);
        Ok(Self { starts, terms })
    }

    #[inline]
    fn span_at(&self, index: usize) -> LineSpan {
        let start = self.starts[index];
        let next = self.starts[index + 1];
        let term = self.terms[index];
        LineSpan::new(start, next - u64::from(term), term)
    }
}

impl LineIndex for SoaIndex {
    fn line_count(&self) -> u64 {
        self.terms.len() as u64
    }

    #[inline]
    fn line_span(&self, line: u64) -> Result<LineSpan, Error> {
        let n = self.terms.len() as u64;
        if line >= n {
            return Err(Error::OutOfRange {
                requested: line,
                len: n,
            });
        }
        Ok(self.span_at(line as usize))
    }

    #[inline]
    fn line_at_offset(&self, offset: ByteOffset) -> Result<u64, Error> {
        if self.terms.is_empty() {
            return Err(Error::OutOfRange {
                requested: offset,
                len: 0,
            });
        }
        let origin = self.starts[0];
        let stream_end = *self.starts.last().unwrap();
        if offset < origin || offset >= stream_end {
            return Err(Error::OutOfRange {
                requested: offset,
                len: stream_end,
            });
        }
        let idx = self.starts.partition_point(|&start| start <= offset) - 1;
        Ok(idx as u64)
    }

    fn spans(&self, start: u64, end: u64, out: &mut Vec<LineSpan>) -> Result<(), Error> {
        let n = self.line_count();
        check_span_range(start, end, n)?;
        out.reserve((end - start) as usize);
        for line in start..end {
            out.push(self.span_at(line as usize));
        }
        Ok(())
    }

    fn index_bytes(&self) -> u64 {
        if self.terms.is_empty() {
            0
        } else {
            self.starts.len() as u64 * std::mem::size_of::<u64>() as u64 + self.terms.len() as u64
        }
    }
}
