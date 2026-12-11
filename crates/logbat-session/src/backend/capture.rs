//! Full command output, independent of the session's bounded scrollback.
use super::{Error, Result};
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct CaptureOptions {
    pub directory: PathBuf,
    pub prefix: String,
    /// None keeps the complete stream in a single file.
    pub lines_per_part: Option<u64>,
}

pub(super) struct Recorder {
    directory: PathBuf,
    limit: Option<u64>,
    part: Option<tempfile::NamedTempFile>,
    number: u64,
    lines: u64,
    cursor: u64,
}

impl Recorder {
    pub(super) fn create(options: CaptureOptions) -> Result<(tempfile::TempDir, Self)> {
        if options.lines_per_part == Some(0) {
            return Err(Error::invalid("capture requires a positive volume size"));
        }
        fs::create_dir_all(&options.directory).map_err(|e| Error::io(&options.directory, e))?;
        let name: String = options
            .prefix
            .chars()
            .take(64)
            .map(|c| {
                if c.is_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let directory = tempfile::Builder::new()
            .prefix(&format!("capture-{name}-"))
            .tempdir_in(&options.directory)
            .map_err(|e| Error::io(&options.directory, e))?;
        let recorder = Self {
            directory: directory.path().to_owned(),
            limit: options.lines_per_part,
            part: None,
            number: 1,
            lines: 0,
            cursor: 0,
        };
        Ok((directory, recorder))
    }

    fn open_part(&mut self) -> Result<&mut tempfile::NamedTempFile> {
        if self.part.is_none() {
            // An unclean stop or disk error leaves a recoverable .partial file.
            let file = tempfile::Builder::new()
                .prefix(&format!("part-{:020}-", self.number))
                .suffix(".partial")
                .disable_cleanup(true)
                .tempfile_in(&self.directory)
                .map_err(|e| Error::io(&self.directory, e))?;
            self.part = Some(file);
        }
        Ok(self.part.as_mut().unwrap())
    }

    fn sync(&self) -> Result<()> {
        if let Some(part) = &self.part {
            part.as_file()
                .sync_all()
                .map_err(|e| Error::io(part.path(), e))?;
        }
        Ok(())
    }

    fn finish_part(&mut self) -> Result<()> {
        self.sync()?;
        let Some(part) = self.part.take() else {
            return Ok(());
        };
        let path = self.directory.join(format!("part-{:020}.log", self.number));
        if let Err(e) = part.persist_noclobber(&path) {
            self.part = Some(e.file);
            return Err(Error::io(path, e.error));
        }
        self.number = self.number.checked_add(1).ok_or(Error::Overflow)?;
        self.lines = 0;
        Ok(())
    }

    /// The session may retry a whole batch after a disk or model failure. Advance
    /// our byte cursor after each successful write, including short writes.
    pub(super) fn record(&mut self, offset: u64, input: Option<&[u8]>) -> Result<()> {
        let Some(input) = input else {
            return self.finish_part();
        };
        let already_written = self.cursor.checked_sub(offset).ok_or(Error::Overflow)?;
        if self.limit == Some(self.lines) {
            self.finish_part()?;
        }
        let mut rest = input
            .get(usize::try_from(already_written).map_err(|_| Error::Overflow)?..)
            .ok_or(Error::Overflow)?;
        while !rest.is_empty() {
            let mut end = rest.len();
            if let Some(limit) = self.limit {
                let mut remaining = limit - self.lines;
                for (i, &byte) in rest.iter().enumerate() {
                    if byte == b'\n' {
                        remaining -= 1;
                        if remaining == 0 {
                            end = i + 1;
                            break;
                        }
                    }
                }
            }
            let file = self.open_part()?;
            let n = match file.write(&rest[..end]) {
                Ok(0) => {
                    return Err(Error::io(
                        file.path(),
                        io::Error::from(io::ErrorKind::WriteZero),
                    ))
                }
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(Error::io(file.path(), e)),
            };
            self.lines += rest[..n].iter().filter(|&&b| b == b'\n').count() as u64;
            self.cursor = self.cursor.checked_add(n as u64).ok_or(Error::Overflow)?;
            rest = &rest[n..];
            if self.limit == Some(self.lines) {
                self.finish_part()?;
            }
        }
        self.sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn block_and_retry_after_finishing_the_first_volume() {
        let tmp = tempfile::tempdir().unwrap();
        let (run, mut r) = Recorder::create(CaptureOptions {
            directory: tmp.path().into(),
            prefix: "dev:01".into(),
            lines_per_part: Some(2),
        })
        .unwrap();
        let obstruction = run.path().join("part-00000000000000000002.log");
        fs::create_dir(&obstruction).unwrap();
        let batch = b"one\r\ntwo\nthree\xff\nfour\n";
        assert!(matches!(r.record(0, Some(batch)), Err(Error::Io { .. })));
        fs::remove_dir(&obstruction).unwrap();
        r.record(0, Some(batch)).unwrap();
        r.record(0, Some(batch)).unwrap();
        r.record(batch.len() as u64, None).unwrap();
        assert_eq!(
            fs::read(run.path().join("part-00000000000000000001.log")).unwrap(),
            b"one\r\ntwo\n"
        );
        assert_eq!(fs::read(obstruction).unwrap(), b"three\xff\nfour\n");
    }
}
