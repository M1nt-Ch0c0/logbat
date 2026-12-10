use logbat_types::{ByteOffset, Error, LineIndex, LineSpan};

use crate::validate::{check_line, check_span_range};

/// 每行一个 [`LineSpan`]。朴素基线，随机查找走二分。
#[derive(Clone, Debug)]
pub struct AosIndex {
    lines: Vec<LineSpan>,
}

impl AosIndex {
    pub fn build(lines: &[LineSpan]) -> Result<Self, Error> {
        let mut stored = Vec::with_capacity(lines.len());
        let mut prev = None;
        for (i, line) in lines.iter().enumerate() {
            prev = Some(check_line(i, lines.len(), line, prev)?);
            stored.push(*line);
        }
        Ok(Self { lines: stored })
    }

    fn stream_end(&self) -> u64 {
        self.lines.last().map(|line| line.next_start()).unwrap_or(0)
    }
}

impl LineIndex for AosIndex {
    fn line_count(&self) -> u64 {
        self.lines.len() as u64
    }

    #[inline]
    fn line_span(&self, line: u64) -> Result<LineSpan, Error> {
        let n = self.lines.len() as u64;
        if line >= n {
            return Err(Error::OutOfRange {
                requested: line,
                len: n,
            });
        }
        Ok(self.lines[line as usize])
    }

    #[inline]
    fn line_at_offset(&self, offset: ByteOffset) -> Result<u64, Error> {
        if self.lines.is_empty() {
            return Err(Error::OutOfRange {
                requested: offset,
                len: 0,
            });
        }
        let origin = self.lines[0].content.start;
        let stream_end = self.stream_end();
        if offset < origin || offset >= stream_end {
            return Err(Error::OutOfRange {
                requested: offset,
                len: stream_end,
            });
        }
        // 起点严格递增（空的最后一行起点等于流末尾，进不了这里）。
        let idx = self.lines.partition_point(|line| line.content.start <= offset) - 1;
        Ok(idx as u64)
    }

    fn spans(&self, start: u64, end: u64, out: &mut Vec<LineSpan>) -> Result<(), Error> {
        let n = self.line_count();
        check_span_range(start, end, n)?;
        out.extend_from_slice(&self.lines[start as usize..end as usize]);
        Ok(())
    }

    fn index_bytes(&self) -> u64 {
        self.lines.len() as u64 * std::mem::size_of::<LineSpan>() as u64
    }
}
