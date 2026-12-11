//! 单线程对照后端。
//!
//! 日志字节留在一块 `Vec<u8>` 里。`scan_dispatch` 切行，`parse_chosen` 只取级别，
//! [`logbat_index::DefaultIndex`]（`ChunkedIndex`）存行号和偏移。
//! 过滤每次按行重扫 content，字面量走 `find_chosen`。追加把字节接在尾部后整段重建。
//! 不把行拷成 `String`。线程数是 1。

#![deny(unsafe_code)]

use logbat_backend::{FilterSpec, LogStore, WindowLine};
use logbat_index::DefaultIndex;
use logbat_match::find_chosen;
use logbat_parse::parse_chosen;
use logbat_scan::scan_dispatch;
use logbat_types::{line_kept, ByteSpan, Error, Level, LineIndex, LineSpan, ScanState};

/// 整段缓冲上的单线程日志存储。
pub struct SerialStore {
    bytes: Vec<u8>,
    index: DefaultIndex,
    levels: Vec<Option<Level>>,
    kept: Vec<u64>,
}

impl SerialStore {
    fn reindex(&mut self) -> Result<(), Error> {
        let mut spans = Vec::new();
        scan_dispatch(0, &self.bytes, ScanState::default(), true, &mut spans);
        let mut levels = Vec::with_capacity(spans.len());
        for span in &spans {
            let text = line_bytes(&self.bytes, *span);
            levels.push(parse_chosen(span.content.start, text).level);
        }
        let index = DefaultIndex::build(&spans)?;
        self.index = index;
        self.levels = levels;
        self.kept.clear();
        Ok(())
    }

    fn index_bytes_now(&self) -> u64 {
        self.index.index_bytes()
            + self.levels.len() as u64 * std::mem::size_of::<Option<Level>>() as u64
    }
}

fn line_bytes(bytes: &[u8], span: LineSpan) -> &[u8] {
    let start = span.content.start as usize;
    let end = span.content.end as usize;
    debug_assert!(start <= end && end <= bytes.len());
    &bytes[start..end]
}

fn any_hit(
    base: u64,
    text: &[u8],
    needles: &[&[u8]],
    ascii_case_fold: bool,
    hits: &mut Vec<ByteSpan>,
) -> Result<bool, Error> {
    for needle in needles {
        hits.clear();
        find_chosen(base, text, needle, ascii_case_fold, hits)?;
        if !hits.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

impl LogStore for SerialStore {
    fn open(bytes: Vec<u8>) -> Result<Self, Error> {
        let mut store = Self {
            bytes,
            index: DefaultIndex::build(&[])?,
            levels: Vec::new(),
            kept: Vec::new(),
        };
        store.reindex()?;
        Ok(store)
    }

    fn append(&mut self, extra: &[u8]) -> Result<(), Error> {
        let old = self.bytes.len();
        self.bytes.extend_from_slice(extra);
        if let Err(err) = self.reindex() {
            self.bytes.truncate(old);
            return Err(err);
        }
        Ok(())
    }

    fn raw_lines(&self) -> u64 {
        self.index.line_count()
    }

    fn index_bytes(&self) -> u64 {
        self.index_bytes_now()
    }

    fn threads(&self) -> u32 {
        1
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, Error> {
        spec.validate()?;
        self.kept.clear();
        let n = self.index.line_count();
        let include_empty = spec.include.is_empty();
        let exclude_empty = spec.exclude.is_empty();
        let mut hits = Vec::new();
        for line in 0..n {
            let level = self.levels[line as usize];
            if !spec.level.allows(level) {
                continue;
            }
            let need_text = !include_empty || !exclude_empty;
            let (include_hit, exclude_hit) = if need_text {
                let span = self.index.line_span(line)?;
                let text = line_bytes(&self.bytes, span);
                let include_hit = if include_empty {
                    false
                } else {
                    any_hit(
                        span.content.start,
                        text,
                        spec.include,
                        spec.ascii_case_fold,
                        &mut hits,
                    )?
                };
                if !include_empty && !include_hit {
                    continue;
                }
                let exclude_hit = if exclude_empty {
                    false
                } else {
                    any_hit(
                        span.content.start,
                        text,
                        spec.exclude,
                        spec.ascii_case_fold,
                        &mut hits,
                    )?
                };
                (include_hit, exclude_hit)
            } else {
                (false, false)
            };
            if line_kept(level, include_empty, include_hit, exclude_hit, spec.level) {
                self.kept.push(line);
            }
        }
        Ok(self.kept.len() as u64)
    }

    fn kept(&self) -> u64 {
        self.kept.len() as u64
    }

    fn window(&self, kept_start: u64, count: u32, out: &mut Vec<WindowLine>) -> Result<(), Error> {
        let n = self.kept.len() as u64;
        if kept_start > n {
            return Err(Error::OutOfRange {
                requested: kept_start,
                len: n,
            });
        }
        let end = (kept_start + u64::from(count)).min(n);
        for k in kept_start..end {
            let raw = self.kept[k as usize];
            let span = self.index.line_span(raw)?;
            out.push(WindowLine {
                raw_line: raw,
                kept_index: k,
                content: span.content,
                level: self.levels[raw as usize],
            });
        }
        Ok(())
    }

    fn line_at_offset(&self, offset: logbat_types::ByteOffset) -> Result<u64, Error> {
        self.index.line_at_offset(offset)
    }
}

#[cfg(test)]
mod tests {
    use logbat_backend::check_store;
    use logbat_types::{append_threadtime, Newline, SEED_BENCH};

    use super::SerialStore;

    #[test]
    fn crlf_across_append() {
        let bytes = b"11-20 23:29:26.908  1  2 I tag     : foo\r".to_vec();
        let extra = b"\n11-20 23:29:26.909  1  2 I tag     : bar\n";
        check_store::<SerialStore>(bytes, extra).unwrap();
    }

    #[test]
    fn threadtime_mixed_then_append() {
        let mut bytes = Vec::new();
        append_threadtime(&mut bytes, 400, SEED_BENCH, 0, Newline::Mixed);
        let mut extra = Vec::new();
        append_threadtime(&mut extra, 40, SEED_BENCH ^ 3, 0, Newline::Lf);
        check_store::<SerialStore>(bytes, &extra).unwrap();
    }

    #[test]
    fn threadtime_with_bad_lines() {
        let mut bytes = Vec::new();
        append_threadtime(&mut bytes, 400, SEED_BENCH, 7, Newline::Mixed);
        let mut extra = Vec::new();
        append_threadtime(&mut extra, 40, SEED_BENCH ^ 3, 0, Newline::Lf);
        check_store::<SerialStore>(bytes, &extra).unwrap();
    }
}
