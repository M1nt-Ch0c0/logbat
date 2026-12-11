use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use logbat_backend::{recompute, FilterSpec};
use logbat_fuse::{
    check_fuse, regex_kept, Budget, FuseError, FuseLine, FusedStore, CHECK_BUDGET,
};
use logbat_types::{Error, Level, LevelFilter, LineSpan};

enum Active {
    None,
    Literal {
        level: LevelFilter,
        include: Vec<Vec<u8>>,
        exclude: Vec<Vec<u8>>,
        fold: bool,
    },
    Regex {
        pattern: String,
        fold: bool,
        level: LevelFilter,
    },
}

/// 每次从磁盘重读。用来证明裁判，不是竞速方案。
struct Reread {
    path: PathBuf,
    len: u64,
    spans: Vec<LineSpan>,
    levels: Vec<Option<Level>>,
    kept: Vec<u64>,
    active: Active,
}

impl Reread {
    fn load(&mut self) -> Result<Vec<u8>, FuseError> {
        let bytes = fs::read(&self.path).map_err(|e| FuseError::Io(e.to_string()))?;
        let now = bytes.len() as u64;
        if now < self.len {
            return Err(FuseError::Shrunk {
                previous: self.len,
                now,
            });
        }
        let oracle = recompute(
            &bytes,
            &FilterSpec {
                level: LevelFilter::all(),
                include: &[],
                exclude: &[],
                ascii_case_fold: false,
            },
        );
        self.len = now;
        self.spans = oracle.raw.iter().map(|line| line.span).collect();
        self.levels = oracle.raw.iter().map(|line| line.level).collect();
        Ok(bytes)
    }

    fn apply(&mut self, bytes: &[u8]) -> Result<(), FuseError> {
        self.kept = match &self.active {
            Active::None => Vec::new(),
            Active::Literal {
                level,
                include,
                exclude,
                fold,
            } => {
                let inc: Vec<&[u8]> = include.iter().map(|n| n.as_slice()).collect();
                let exc: Vec<&[u8]> = exclude.iter().map(|n| n.as_slice()).collect();
                recompute(
                    bytes,
                    &FilterSpec {
                        level: *level,
                        include: &inc,
                        exclude: &exc,
                        ascii_case_fold: *fold,
                    },
                )
                .kept
            }
            Active::Regex {
                pattern,
                fold,
                level,
            } => regex_kept(bytes, pattern, *fold, *level)
                .map_err(FuseError::Regex)?,
        };
        Ok(())
    }
}

impl FusedStore for Reread {
    fn open(path: &Path, _budget: Budget) -> Result<Self, FuseError> {
        let mut store = Self {
            path: path.to_path_buf(),
            len: 0,
            spans: Vec::new(),
            levels: Vec::new(),
            kept: Vec::new(),
            active: Active::None,
        };
        let bytes = store.load()?;
        store.apply(&bytes)?;
        Ok(store)
    }

    fn poll(&mut self) -> Result<u64, FuseError> {
        let bytes = self.load()?;
        self.apply(&bytes)?;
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

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, FuseError> {
        spec.validate().map_err(FuseError::Log)?;
        self.active = Active::Literal {
            level: spec.level,
            include: spec.include.iter().map(|n| n.to_vec()).collect(),
            exclude: spec.exclude.iter().map(|n| n.to_vec()).collect(),
            fold: spec.ascii_case_fold,
        };
        let bytes = self.load()?;
        self.apply(&bytes)?;
        Ok(self.kept.len() as u64)
    }

    fn set_regex(
        &mut self,
        pattern: &str,
        case_insensitive: bool,
        level: LevelFilter,
    ) -> Result<u64, FuseError> {
        regex_kept(&[], pattern, case_insensitive, level).map_err(FuseError::Regex)?;
        self.active = Active::Regex {
            pattern: pattern.to_string(),
            fold: case_insensitive,
            level,
        };
        let bytes = self.load()?;
        self.apply(&bytes)?;
        Ok(self.kept.len() as u64)
    }

    fn kept(&self) -> u64 {
        self.kept.len() as u64
    }

    fn window(
        &mut self,
        kept_start: u64,
        count: u32,
        out: &mut Vec<FuseLine>,
    ) -> Result<(), FuseError> {
        let len = self.kept.len() as u64;
        if kept_start > len {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: kept_start,
                len,
            }));
        }
        let end = (kept_start + u64::from(count)).min(len);
        for kept_index in kept_start..end {
            let raw = self.kept[kept_index as usize];
            let mut content = Vec::new();
            self.copy_line(raw, &mut content)?;
            out.push(FuseLine {
                raw_line: raw,
                kept_index,
                content,
                level: self.levels[raw as usize],
            });
        }
        Ok(())
    }

    fn copy_line(&mut self, raw_line: u64, out: &mut Vec<u8>) -> Result<(), FuseError> {
        let span = self
            .spans
            .get(raw_line as usize)
            .ok_or(FuseError::Log(Error::OutOfRange {
                requested: raw_line,
                len: self.spans.len() as u64,
            }))?;
        let start = span.content.start;
        let n = (span.content.end - start) as usize;
        let mut file = File::open(&self.path).map_err(|e| FuseError::Io(e.to_string()))?;
        file.seek(SeekFrom::Start(start))
            .map_err(|e| FuseError::Io(e.to_string()))?;
        out.clear();
        out.resize(n, 0);
        file.read_exact(out)
            .map_err(|e| FuseError::Io(e.to_string()))?;
        Ok(())
    }

    fn line_at_offset(&mut self, offset: u64) -> Result<u64, FuseError> {
        if self.spans.is_empty() || offset >= self.len {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len: self.len,
            }));
        }
        let idx = self
            .spans
            .partition_point(|span| span.content.start <= offset);
        if idx == 0 {
            return Err(FuseError::Log(Error::OutOfRange {
                requested: offset,
                len: self.len,
            }));
        }
        Ok((idx - 1) as u64)
    }
}

#[test]
fn reread_passes_checker() {
    let dir = std::env::temp_dir().join(format!("logbat-fuse-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    check_fuse::<Reread>(&dir).unwrap();
    assert_eq!(CHECK_BUDGET, 64 * 1024);
    let _ = fs::remove_dir_all(&dir);
}
