use logbat_backend::{check_store, recompute, FilterSpec, LogStore, WindowLine};
use logbat_types::{append_threadtime, ByteOffset, Error, Newline, SEED_BENCH};

/// 每次过滤都整段重算。只用来证明裁判自己是自洽的，不是竞速方案。
struct Rebuild {
    bytes: Vec<u8>,
    kept: Vec<u64>,
}

impl LogStore for Rebuild {
    fn open(bytes: Vec<u8>) -> Result<Self, Error> {
        Ok(Self {
            bytes,
            kept: Vec::new(),
        })
    }

    fn append(&mut self, extra: &[u8]) -> Result<(), Error> {
        self.bytes.extend_from_slice(extra);
        self.kept.clear();
        Ok(())
    }

    fn raw_lines(&self) -> u64 {
        recompute(&self.bytes, &keep_all()).raw.len() as u64
    }

    fn index_bytes(&self) -> u64 {
        0
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, Error> {
        spec.validate()?;
        self.kept = recompute(&self.bytes, spec).kept;
        Ok(self.kept.len() as u64)
    }

    fn kept(&self) -> u64 {
        self.kept.len() as u64
    }

    fn window(&self, kept_start: u64, count: u32, out: &mut Vec<WindowLine>) -> Result<(), Error> {
        let view = recompute(&self.bytes, &keep_all());
        let start = kept_start as usize;
        if start > self.kept.len() {
            return Err(Error::OutOfRange {
                requested: kept_start,
                len: self.kept.len() as u64,
            });
        }
        let end = (start + count as usize).min(self.kept.len());
        for (k, &raw) in self.kept[start..end].iter().enumerate() {
            let line = &view.raw[raw as usize];
            out.push(WindowLine {
                raw_line: raw,
                kept_index: kept_start + k as u64,
                content: line.span.content,
                level: line.level,
            });
        }
        Ok(())
    }

    fn line_at_offset(&self, offset: ByteOffset) -> Result<u64, Error> {
        let view = recompute(&self.bytes, &keep_all());
        if offset >= self.bytes.len() as u64 {
            return Err(Error::OutOfRange {
                requested: offset,
                len: self.bytes.len() as u64,
            });
        }
        for (i, line) in view.raw.iter().enumerate() {
            if offset < line.span.next_start() {
                return Ok(i as u64);
            }
        }
        Err(Error::OutOfRange {
            requested: offset,
            len: self.bytes.len() as u64,
        })
    }
}

fn keep_all() -> FilterSpec<'static> {
    FilterSpec {
        level: logbat_types::LevelFilter::all(),
        include: &[],
        exclude: &[],
        ascii_case_fold: false,
    }
}

#[test]
fn crlf_split_across_append_is_one_line() {
    let bytes = b"11-20 23:29:26.908  1  2 I tag     : foo\r".to_vec();
    let extra = b"\n11-20 23:29:26.909  1  2 I tag     : bar\n";
    check_store::<Rebuild>(bytes, extra).unwrap();
}

#[test]
fn generated_log_matches_itself() {
    let mut bytes = Vec::new();
    append_threadtime(&mut bytes, 400, SEED_BENCH, 7, Newline::Mixed);
    let mut extra = Vec::new();
    append_threadtime(&mut extra, 40, SEED_BENCH ^ 3, 0, Newline::Lf);
    check_store::<Rebuild>(bytes, &extra).unwrap();
}
