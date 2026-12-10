use logbat_types::{ByteOffset, Error, LineIndex, LineSpan};

use crate::validate::{check_line, check_span_range, fit_u32};

/// 每块行数。块基址是绝对 `u64`，块内数值是 `u32`。
pub const CHUNK_LINES: usize = 1024;

/// 每 1024 行一块。
///
/// `bases[c]` 是该块第一行的绝对起点，`bases` 末尾多一个流末尾。
/// 块内总跨度放得进 `u32` 时，`offsets` 存相对块基址的前缀（第一行为 0）。
/// 相邻差分是 `offsets[i] - offsets[i - 1]`，和“相对上一行起点的 u32 差分”是同一组数，
/// 前缀形式让 `line_span` 不用沿块累加。单行跨度仍然不得超过 `u32::MAX`。
///
/// 块内总和超过 `u32::MAX`、但每一跳仍放得进 `u32` 时，该块改为存相邻差分
/// （第一行相对块基址，恒为 0），不截断、也不当成 `GapTooWide`。
#[derive(Clone, Debug)]
pub struct ChunkedIndex {
    offsets: Vec<u32>,
    terms: Vec<u8>,
    bases: Vec<u64>,
    /// 1 表示该块存的是相邻差分，0 表示前缀。
    wide: Vec<u8>,
}

impl ChunkedIndex {
    pub fn build(lines: &[LineSpan]) -> Result<Self, Error> {
        if lines.is_empty() {
            return Ok(Self {
                offsets: Vec::new(),
                terms: Vec::new(),
                bases: Vec::new(),
                wide: Vec::new(),
            });
        }
        let n = lines.len();
        let nchunks = (n + CHUNK_LINES - 1) / CHUNK_LINES;
        let mut offsets = Vec::with_capacity(n);
        let mut terms = Vec::with_capacity(n);
        let mut bases = Vec::with_capacity(nchunks + 1);
        let mut wide = Vec::with_capacity(nchunks);
        let mut prev: Option<u64> = None;
        let mut cursor = 0usize;
        while cursor < n {
            let begin = cursor;
            let end = (begin + CHUNK_LINES).min(n);
            let base = lines[begin].content.start;
            let mut prev_local = prev;
            let mut chunk_limit = base;
            for (k, line) in lines[begin..end].iter().enumerate() {
                let line_no = (begin + k) as u64;
                let next = check_line(begin + k, n, line, prev_local)?;
                let span = next - line.content.start;
                if span > u32::MAX as u64 {
                    return Err(Error::GapTooWide { line: line_no });
                }
                prev_local = Some(next);
                chunk_limit = next;
            }
            let is_wide = chunk_limit - base > u32::MAX as u64;
            bases.push(base);
            wide.push(u8::from(is_wide));
            if is_wide {
                let mut at = base;
                for (k, line) in lines[begin..end].iter().enumerate() {
                    let line_no = (begin + k) as u64;
                    offsets.push(fit_u32(line.content.start - at, line_no)?);
                    terms.push(line.terminator_len);
                    at = line.content.start;
                }
            } else {
                for (k, line) in lines[begin..end].iter().enumerate() {
                    let line_no = (begin + k) as u64;
                    offsets.push(fit_u32(line.content.start - base, line_no)?);
                    terms.push(line.terminator_len);
                }
            }
            prev = prev_local;
            cursor = end;
        }
        bases.push(prev.unwrap());
        debug_assert_eq!(offsets.len(), terms.len());
        debug_assert_eq!(bases.len(), wide.len() + 1);
        Ok(Self {
            offsets,
            terms,
            bases,
            wide,
        })
    }

    #[inline]
    fn chunk_len(&self, chunk: usize) -> usize {
        let begin = chunk * CHUNK_LINES;
        (begin + CHUNK_LINES).min(self.offsets.len()) - begin
    }

    #[inline]
    fn span_at(&self, index: usize) -> LineSpan {
        let chunk = index / CHUNK_LINES;
        let local = index % CHUNK_LINES;
        let base = self.bases[chunk];
        let term = self.terms[index];
        let len = self.chunk_len(chunk);
        let (start, next) = if self.wide[chunk] == 0 {
            let start = base + u64::from(self.offsets[index]);
            let next = if local + 1 < len {
                base + u64::from(self.offsets[index + 1])
            } else {
                self.bases[chunk + 1]
            };
            (start, next)
        } else {
            let begin = chunk * CHUNK_LINES;
            let mut start = base;
            for slot in 1..=local {
                start += u64::from(self.offsets[begin + slot]);
            }
            let next = if local + 1 < len {
                start + u64::from(self.offsets[begin + local + 1])
            } else {
                self.bases[chunk + 1]
            };
            (start, next)
        };
        debug_assert!(next >= start + u64::from(term));
        LineSpan::new(start, next - u64::from(term), term)
    }
}

impl LineIndex for ChunkedIndex {
    fn line_count(&self) -> u64 {
        self.offsets.len() as u64
    }

    #[inline]
    fn line_span(&self, line: u64) -> Result<LineSpan, Error> {
        let n = self.offsets.len() as u64;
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
        if self.offsets.is_empty() {
            return Err(Error::OutOfRange {
                requested: offset,
                len: 0,
            });
        }
        let origin = self.bases[0];
        let stream_end = *self.bases.last().unwrap();
        if offset < origin || offset >= stream_end {
            return Err(Error::OutOfRange {
                requested: offset,
                len: stream_end,
            });
        }
        let nchunks = self.wide.len();
        let chunk = self.bases[..nchunks].partition_point(|&base| base <= offset) - 1;
        let begin = chunk * CHUNK_LINES;
        let len = self.chunk_len(chunk);
        if self.wide[chunk] == 0 {
            let rel = offset - self.bases[chunk];
            let local = self.offsets[begin..begin + len]
                .partition_point(|&prefix| u64::from(prefix) <= rel)
                - 1;
            Ok((begin + local) as u64)
        } else {
            let mut pos = self.bases[chunk];
            for local in 0..len {
                let next = if local + 1 < len {
                    pos + u64::from(self.offsets[begin + local + 1])
                } else {
                    self.bases[chunk + 1]
                };
                if offset < next {
                    return Ok((begin + local) as u64);
                }
                pos = next;
            }
            Err(Error::OutOfRange {
                requested: offset,
                len: stream_end,
            })
        }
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
        if self.offsets.is_empty() {
            0
        } else {
            self.offsets.len() as u64 * std::mem::size_of::<u32>() as u64
                + self.terms.len() as u64
                + self.bases.len() as u64 * std::mem::size_of::<u64>() as u64
                + self.wide.len() as u64
        }
    }
}
