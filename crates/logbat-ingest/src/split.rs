//! 拆分目录可与用户文件共存。只重置当前实例在此目录中创建的分片。

use same_file::Handle;
use std::fs::{self, File};
use std::io;
use std::path::PathBuf;

#[derive(Default)]
pub struct SplitOutput {
    directory: Option<PathBuf>,
    parts: Vec<(PathBuf, Handle)>,
    sequence: u64,
}

impl SplitOutput {
    pub fn set_directory(&mut self, directory: Option<PathBuf>) {
        if self.directory != directory {
            self.directory = directory;
            self.parts.clear();
            self.sequence = 0;
        }
    }

    pub fn reset(&mut self) -> io::Result<()> {
        while let Some((path, original)) = self.parts.last() {
            // An archive tool can move a part and reuse its pathname.
            if !same_part(path, original)? {
                self.parts.pop();
                continue;
            }
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            self.parts.pop();
        }
        self.sequence = 0;
        Ok(())
    }

    /// Reuse one open output for serial writes, even during long captures.
    pub fn writer(&mut self) -> io::Result<Option<File>> {
        if let Some((path, file)) = self.parts.last() {
            if same_part(path, file)? {
                return file.as_file().try_clone().map(Some);
            }
            self.parts.pop();
        }
        self.create_part()
    }

    pub fn create_part(&mut self) -> io::Result<Option<File>> {
        let Some(dir) = &self.directory else {
            return Ok(None);
        };
        fs::create_dir_all(dir)?;
        loop {
            let path = dir.join(format!("part-{:020}.log", self.sequence));
            self.sequence = self
                .sequence
                .checked_add(1)
                .ok_or_else(|| io::Error::other("split file number overflow"))?;
            match File::create_new(&path) {
                Ok(file) => {
                    self.parts
                        .push((path, Handle::from_file(file.try_clone()?)?));
                    return Ok(Some(file));
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

fn same_part(path: &std::path::Path, original: &Handle) -> io::Result<bool> {
    match Handle::from_path(path) {
        Ok(current) => Ok(current == *original && !path.is_symlink()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reset_preserves_replaced_paths_and_moved_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = SplitOutput::default();
        writer.set_directory(Some(dir.path().into()));
        writer.writer().unwrap().unwrap().write_all(b"a").unwrap();
        writer.writer().unwrap().unwrap().write_all(b"b").unwrap();
        let path = writer.parts[0].0.clone();
        let moved = dir.path().join("archive.log");
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, b"unrelated").unwrap();
        writer.reset().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"unrelated");
        assert_eq!(fs::read(&moved).unwrap(), b"ab");
    }

    #[test]
    fn independent_writers_preserve_existing_parts_on_reset() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("part-00000000000000000000.log");
        fs::write(&existing, b"original").unwrap();

        let mut first = SplitOutput::default();
        let mut second = SplitOutput::default();
        for (writer, value) in [(&mut first, b"first".as_slice()), (&mut second, b"second")] {
            writer.set_directory(Some(dir.path().into()));
            writer
                .create_part()
                .unwrap()
                .unwrap()
                .write_all(value)
                .unwrap();
        }

        first.reset().unwrap();
        let mut contents: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| fs::read(entry.unwrap().path()).unwrap())
            .collect();
        contents.sort();
        assert_eq!(contents, [b"original".as_slice(), b"second"]);
        second.reset().unwrap();
        assert_eq!(fs::read(existing).unwrap(), b"original");
    }
}
