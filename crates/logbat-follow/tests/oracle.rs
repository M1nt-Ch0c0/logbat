use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use logbat_backend::{recompute, FilterSpec};
use logbat_follow::{
    check_follow, check_follow_with, Budget, FollowError, FollowLine, FollowStore,
};
use logbat_types::{Error, Level, LineSpan};

/// 每次都把文件再读一遍，正文不留在内存里。用来证明裁判能通过，不是竞速方案。
struct Reread {
    path: std::path::PathBuf,
    len: u64,
    spans: Vec<LineSpan>,
    levels: Vec<Option<Level>>,
    kept: Vec<u64>,
}

impl Reread {
    fn reload(&mut self) -> Result<(), FollowError> {
        let bytes = fs::read(&self.path).map_err(|e| FollowError::Io(e.to_string()))?;
        let now = bytes.len() as u64;
        if now < self.len {
            return Err(FollowError::Shrunk {
                previous: self.len,
                now,
            });
        }
        let spec = FilterSpec {
            level: logbat_types::LevelFilter::all(),
            include: &[],
            exclude: &[],
            ascii_case_fold: false,
        };
        let oracle = recompute(&bytes, &spec);
        self.len = now;
        self.spans = oracle.raw.iter().map(|line| line.span).collect();
        self.levels = oracle.raw.iter().map(|line| line.level).collect();
        self.kept.clear();
        Ok(())
    }
}

impl FollowStore for Reread {
    fn open(path: &Path, _budget: Budget) -> Result<Self, FollowError> {
        let mut store = Self {
            path: path.to_path_buf(),
            len: 0,
            spans: Vec::new(),
            levels: Vec::new(),
            kept: Vec::new(),
        };
        store.reload()?;
        Ok(store)
    }

    fn poll(&mut self) -> Result<u64, FollowError> {
        self.reload()?;
        Ok(self.spans.len() as u64)
    }

    fn raw_lines(&self) -> u64 {
        self.spans.len() as u64
    }

    fn resident_payload(&self) -> u64 {
        0
    }

    fn index_bytes(&self) -> u64 {
        (self.spans.len() * std::mem::size_of::<LineSpan>()) as u64
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FollowError> {
        spec.validate().map_err(FollowError::Log)?;
        let bytes = fs::read(&self.path).map_err(|e| FollowError::Io(e.to_string()))?;
        let oracle = recompute(&bytes, spec);
        self.spans = oracle.raw.iter().map(|line| line.span).collect();
        self.levels = oracle.raw.iter().map(|line| line.level).collect();
        self.kept = oracle.kept;
        self.len = bytes.len() as u64;
        Ok(self.kept.len() as u64)
    }

    fn kept(&self) -> u64 {
        self.kept.len() as u64
    }

    fn window(
        &mut self,
        kept_start: u64,
        count: u32,
        out: &mut Vec<FollowLine>,
    ) -> Result<(), FollowError> {
        let len = self.kept.len() as u64;
        if kept_start > len {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: kept_start,
                len,
            }));
        }
        let end = (kept_start + u64::from(count)).min(len);
        for kept_index in kept_start..end {
            let raw = self.kept[kept_index as usize];
            let mut content = Vec::new();
            self.copy_line(raw, &mut content)?;
            out.push(FollowLine {
                raw_line: raw,
                kept_index,
                content,
                level: self.levels[raw as usize],
            });
        }
        Ok(())
    }

    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FollowError> {
        let span = self
            .spans
            .get(raw_line as usize)
            .ok_or(FollowError::Log(Error::OutOfRange {
                requested: raw_line,
                len: self.spans.len() as u64,
            }))?;
        let start = span.content.start;
        let end = span.content.end;
        let mut file = File::open(&self.path).map_err(|e| FollowError::Io(e.to_string()))?;
        file.seek(SeekFrom::Start(start))
            .map_err(|e| FollowError::Io(e.to_string()))?;
        out.clear();
        out.resize((end - start) as usize, 0);
        file.read_exact(out)
            .map_err(|e| FollowError::Io(e.to_string()))?;
        Ok(())
    }

    fn line_at_offset(&mut self, offset: u64) -> Result<u64, FollowError> {
        if self.spans.is_empty() || offset >= self.len {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: offset,
                len: self.len,
            }));
        }
        let idx = self.spans.partition_point(|span| span.content.start <= offset);
        if idx == 0 {
            return Err(FollowError::Log(Error::OutOfRange {
                requested: offset,
                len: self.len,
            }));
        }
        Ok((idx - 1) as u64)
    }
}

#[test]
fn reread_passes_tight_budget() {
    let dir = std::env::temp_dir().join(format!("logbat-follow-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    check_follow::<Reread>(&dir).unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn huge_budget_also_passes() {
    let dir = std::env::temp_dir().join(format!("logbat-follow-wide-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    check_follow_with::<Reread>(
        &dir,
        Budget {
            payload_limit: 64 * 1024 * 1024,
        },
    )
    .unwrap();
    let _ = fs::remove_dir_all(&dir);
}
