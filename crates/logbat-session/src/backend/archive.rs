use super::index::{Editor, OffsetIndex, Raw, Record};
use super::storage::{Charge, Class};
use super::types::decimal;
use super::view_file::{json_err, ViewDoc};
use super::*;
use fs2::FileExt;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Object {
    name: String,
    #[serde(with = "decimal")]
    length: u64,
    sha256: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    kind: String,
    version: u32,
    archive: ArchiveRef,
    lineage: String,
    sources: Object,
    ranges: Object,
    rows: Object,
    view: Object,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceEntry {
    source: SourceKey,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    separator: bool,
    name: String,
    #[serde(with = "decimal")]
    start: u64,
    #[serde(with = "decimal")]
    end: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RangeEntry {
    source: SourceKey,
    #[serde(with = "decimal")]
    start: u64,
    #[serde(with = "decimal")]
    offset: u64,
    #[serde(with = "decimal")]
    length: u64,
    segment: Object,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RowEntry {
    #[serde(with = "decimal")]
    sequence: u64,
    source: SourceKey,
    #[serde(with = "decimal")]
    start: u64,
    #[serde(with = "decimal")]
    end: u64,
    terminator_len: u8,
    sealed: bool,
}

fn corrupt(s: impl Into<String>) -> Error {
    Error::Corrupt(s.into())
}
fn checked_file(path: &Path) -> Result<File> {
    let m = fs::symlink_metadata(path).map_err(|e| Error::io(path, e))?;
    if !m.is_file() {
        return Err(corrupt("archive object is not a regular file"));
    }
    File::open(path).map_err(|e| Error::io(path, e))
}
fn lockfile(path: &Path) -> Result<File> {
    match fs::symlink_metadata(path) {
        Ok(m) if !m.is_file() => return Err(corrupt("invalid lock file")),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(Error::io(path, e)),
        _ => {}
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| Error::io(path, e))
}
fn directory_lock(root: &Path) -> Result<File> {
    let p = root.join(".archive.lock");
    let f = lockfile(&p)?;
    FileExt::lock_exclusive(&f).map_err(|e| Error::io(&p, e))?;
    Ok(f)
}
fn version_dir(root: &Path, version: u64) -> PathBuf {
    root.join(format!("v{version:020}"))
}
fn current(root: &Path) -> Result<Option<ArchiveRef>> {
    let p = root.join("CURRENT");
    match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => {
            let r: ArchiveRef = read_json(&p, 1024)?;
            if !valid_id(&r.id) || r.version == 0 {
                return Err(corrupt("invalid CURRENT"));
            }
            Ok(Some(r))
        }
    }
}
fn valid_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn read_json<T: DeserializeOwned>(p: &Path, max: u64) -> Result<T> {
    let f = checked_file(p)?;
    if f.metadata().map_err(|e| Error::io(p, e))?.len() > max {
        return Err(corrupt("archive metadata too large"));
    }
    serde_json::from_reader(f.take(max + 1)).map_err(|e| corrupt(e.to_string()))
}
fn member(dir: &Path, name: &str) -> Result<PathBuf> {
    if name.is_empty()
        || name.contains(['\\', '/', ':', '\0'])
        || !matches!(
            Path::new(name).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
    {
        return Err(corrupt("invalid archive member name"));
    }
    Ok(dir.join(name))
}
#[cfg(unix)]
fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|e| Error::io(dir, e))
}
#[cfg(not(unix))]
fn sync_dir(_: &Path) -> Result<()> {
    Ok(())
}

struct HashedWriter<'a> {
    file: File,
    hash: Sha256,
    length: u64,
    quota: &'a mut Charge,
    error: Option<Error>,
}
impl Write for HashedWriter<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if let Err(e) = self.quota.grow(b.len() as u64) {
            self.error = Some(e);
            return Err(std::io::Error::other("archive quota"));
        }
        self.file.write_all(b)?;
        self.hash.update(b);
        self.length += b.len() as u64;
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
fn write_object(
    dir: &Path,
    name: &str,
    quota: &mut Charge,
    body: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<Object> {
    let p = member(dir, name)?;
    let file = File::create_new(&p).map_err(|e| Error::io(&p, e))?;
    let mut hashed = HashedWriter {
        file,
        hash: Sha256::new(),
        length: 0,
        quota,
        error: None,
    };
    let result = {
        let mut out = BufWriter::new(&mut hashed);
        body(&mut out).and_then(|()| out.flush().map_err(|e| Error::io(&p, e)))
    };
    if let Some(e) = hashed.error {
        return Err(e);
    }
    result?;
    hashed.file.sync_all().map_err(|e| Error::io(&p, e))?;
    Ok(Object {
        name: name.into(),
        length: hashed.length,
        sha256: format!("{:x}", hashed.hash.finalize()),
    })
}
fn line<T: Serialize>(out: &mut dyn Write, item: &T) -> Result<()> {
    serde_json::to_writer(&mut *out, item).map_err(json_err)?;
    out.write_all(b"\n")
        .map_err(|e| Error::io("<archive table>", e))
}
fn checked_object(dir: &Path, obj: &Object) -> Result<File> {
    let p = member(dir, &obj.name)?;
    let mut f = checked_file(&p)?;
    if f.metadata().map_err(|e| Error::io(&p, e))?.len() != obj.length {
        return Err(corrupt(format!("length mismatch in {}", obj.name)));
    }
    let mut hash = Sha256::new();
    std::io::copy(&mut f, &mut hash).map_err(|e| Error::io(&p, e))?;
    if format!("{:x}", hash.finalize()) != obj.sha256 {
        return Err(corrupt(format!("checksum mismatch in {}", obj.name)));
    }
    use std::io::Seek;
    f.rewind().map_err(|e| Error::io(&p, e))?;
    Ok(f)
}
fn read_table<T: DeserializeOwned>(
    dir: &Path,
    obj: &Object,
    pool: &Arc<Pool>,
    mut item: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut f = BufReader::new(checked_object(dir, obj)?);
    let mut buf = Vec::new();
    let mut allocation = pool.reserve(Class::Working, 0)?;
    let mut charged = 0;
    loop {
        let input = f.fill_buf().map_err(|e| Error::io(dir, e))?;
        if input.is_empty() {
            if !buf.is_empty() {
                return Err(corrupt("unterminated archive table entry"));
            }
            return Ok(());
        }
        let n = input
            .iter()
            .position(|b| *b == b'\n')
            .map_or(input.len(), |i| i + 1);
        let need = buf.len() + n;
        if need > charged {
            allocation.grow((need - charged) as u64)?;
            charged = need;
        }
        buf.extend_from_slice(&input[..n]);
        f.consume(n);
        if buf.last() == Some(&b'\n') {
            item(serde_json::from_slice(&buf).map_err(|e| corrupt(e.to_string()))?)?;
            buf.clear();
        }
    }
}
fn select(
    root: &Path,
    wanted: Option<&ArchiveRef>,
) -> Result<(ArchiveRef, PathBuf, Manifest, Arc<File>)> {
    let _lock = directory_lock(root)?;
    let curr = current(root)?.ok_or_else(|| corrupt("archive has no CURRENT"))?;
    let r = wanted.cloned().unwrap_or_else(|| curr.clone());
    if r.id != curr.id || r.version == 0 || r.version > curr.version {
        return Err(Error::Stale);
    }
    let dir = version_dir(root, r.version);
    if !fs::symlink_metadata(&dir)
        .map_err(|e| Error::io(&dir, e))?
        .is_dir()
    {
        return Err(corrupt("invalid version directory"));
    }
    let p = dir.join("version.lock");
    let lease = checked_file(&p)?;
    FileExt::lock_shared(&lease).map_err(|e| Error::io(&p, e))?;
    let manifest: Manifest = read_json(&dir.join("manifest.json"), 64 << 10)?;
    if manifest.kind != "logbat-archive"
        || manifest.version != 1
        || manifest.archive != r
        || !valid_id(&manifest.lineage)
    {
        return Err(corrupt("invalid archive manifest identity or version"));
    }
    Ok((r, dir, manifest, Arc::new(lease)))
}
fn track_version(pool: &Pool, dir: &Path) -> Result<()> {
    let mut size = 0u64;
    for obj in fs::read_dir(dir).map_err(|e| Error::io(dir, e))? {
        let obj = obj.map_err(|e| Error::io(dir, e))?;
        let m = obj.metadata().map_err(|e| Error::io(obj.path(), e))?;
        size = size.checked_add(m.len()).ok_or(Error::Overflow)?;
    }
    pool.track_archive(dir.canonicalize().map_err(|e| Error::io(dir, e))?, size)
}
// Only collect our staging directories with an ownership file and no live writer.
// The caller holds the directory lock during creation, selection and reclamation.
fn clean_staging(root: &Path) -> Result<()> {
    for obj in fs::read_dir(root).map_err(|e| Error::io(root, e))? {
        let obj = obj.map_err(|e| Error::io(root, e))?;
        if !obj
            .file_name()
            .to_string_lossy()
            .starts_with(".logbat-staging-")
            || !obj
                .file_type()
                .map_err(|e| Error::io(obj.path(), e))?
                .is_dir()
        {
            continue;
        }
        let dir = obj.path();
        let path = dir.join("version.lock");
        if !path.try_exists().map_err(|e| Error::io(&path, e))? {
            continue;
        }
        let mut lock = lockfile(&path)?;
        match FileExt::try_lock_exclusive(&lock) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => continue,
            Err(e) => return Err(Error::io(&path, e)),
        }
        let mut marker = Vec::new();
        (&mut lock)
            .take(32)
            .read_to_end(&mut marker)
            .map_err(|e| Error::io(&path, e))?;
        if marker != b"logbat archive staging v1" {
            continue;
        }
        drop(lock);
        fs::remove_dir_all(&dir).map_err(|e| Error::io(dir, e))?;
    }
    Ok(())
}
fn owned_version(dir: &Path, n: u64, id: Option<&str>) -> bool {
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let Ok(manifest) = read_json::<Manifest>(&dir.join("manifest.json"), 64 << 10) else {
        return false;
    };
    manifest.kind == "logbat-archive"
        && manifest.archive.version == n
        && valid_id(&manifest.archive.id)
        && id.is_none_or(|id| id == manifest.archive.id)
}
fn parse_version(name: &str) -> Option<u64> {
    let s = name.strip_prefix('v')?;
    if s.len() != 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

impl Backend {
    pub fn save_archive_and_view(
        &self,
        rev: Revision,
        root: impl AsRef<Path>,
    ) -> Result<ArchiveRef> {
        self.save_version(rev, root.as_ref(), |_| {})
    }
    fn save_version(
        &self,
        rev: Revision,
        root: &Path,
        checkpoint: impl Fn(bool),
    ) -> Result<ArchiveRef> {
        let snap = self.snapshot(rev)?;
        let v = &snap.version;
        fs::create_dir_all(root).map_err(|e| Error::io(root, e))?;
        let (base, temp, stage_lock) = {
            let _lock = directory_lock(root)?;
            clean_staging(root)?;
            let base = current(root)?;
            for entry in fs::read_dir(root).map_err(|e| Error::io(root, e))? {
                let entry = entry.map_err(|e| Error::io(root, e))?;
                if parse_version(&entry.file_name().to_string_lossy())
                    .is_some_and(|n| base.as_ref().is_some_and(|b| n <= b.version))
                {
                    track_version(&v.pool, &entry.path())?;
                }
            }
            let temp = tempfile::Builder::new()
                .prefix(".logbat-staging-")
                .tempdir_in(root)
                .map_err(|e| Error::io(root, e))?;
            let path = temp.path().join("version.lock");
            let mut lock = lockfile(&path)?;
            FileExt::lock_exclusive(&lock).map_err(|e| Error::io(&path, e))?;
            lock.write_all(b"logbat archive staging v1")
                .and_then(|_| lock.sync_all())
                .map_err(|e| Error::io(&path, e))?;
            (base, temp, lock)
        };
        let mut quota = v.pool.reserve(Class::Disk, 25)?;
        let reference = match &base {
            Some(r) => ArchiveRef {
                id: r.id.clone(),
                version: r.version.checked_add(1).ok_or(Error::Overflow)?,
            },
            None => ArchiveRef {
                id: version::identity()?,
                version: 1,
            },
        };
        let dir = temp.path();
        let sources = write_object(dir, "sources.jsonl", &mut quota, |out| {
            for (&source, s) in v.sources.iter() {
                line(
                    out,
                    &SourceEntry {
                        source,
                        separator: s.separator,
                        name: s.name.to_string(),
                        start: s.raw.base,
                        end: s.raw.end,
                    },
                )?;
            }
            Ok(())
        })?;
        // A separate charge permits the range table to stream while each segment is written.
        let mut data_quota = v.pool.reserve(Class::Disk, 0)?;
        let ranges = write_object(dir, "ranges.jsonl", &mut quota, |out| {
            let size = v.pool.limits().segment as u64;
            let mut n = 0u64;
            for (&source, s) in v.sources.iter() {
                let mut start = s.raw.base;
                while start < s.raw.end {
                    self.shared().check()?;
                    let end = start.saturating_add(size).min(s.raw.end);
                    let name = format!("segment-{n:020}.bin");
                    let segment = write_object(dir, &name, &mut data_quota, |file| {
                        s.raw.visit(start, end, |b| {
                            file.write_all(b).map_err(|e| Error::io(dir, e))
                        })
                    })?;
                    line(
                        out,
                        &RangeEntry {
                            source,
                            start,
                            offset: 0,
                            length: end - start,
                            segment,
                        },
                    )?;
                    n += 1;
                    start = end;
                }
            }
            Ok(())
        })?;
        let rows = write_object(dir, "rows.jsonl", &mut quota, |out| {
            v.rows.visit_pages(|n, p| {
                self.shared().check()?;
                p.visit(&p.live, |i, r| {
                    line(
                        out,
                        &RowEntry {
                            sequence: n * index::SLOTS as u64 + i as u64,
                            source: r.source,
                            start: r.start,
                            end: r.end,
                            terminator_len: r.term,
                            sealed: r.sealed,
                        },
                    )
                })
            })
        })?;
        let view = write_object(dir, "view.json", &mut quota, |out| {
            serde_json::to_writer(out, &ViewDoc::from_version(v, Some(reference.clone()))?)
                .map_err(json_err)
        })?;
        let manifest = Manifest {
            kind: "logbat-archive".into(),
            version: 1,
            archive: reference.clone(),
            lineage: v.lineage.clone(),
            sources,
            ranges,
            rows,
            view,
        };
        write_object(dir, "manifest.json", &mut quota, |out| {
            serde_json::to_writer(out, &manifest).map_err(json_err)
        })?;
        sync_dir(dir)?;
        checkpoint(false);
        let _lock = directory_lock(root)?;
        self.shared().check()?;
        if current(root)? != base {
            return Err(Error::Conflict);
        }
        let published = version_dir(root, reference.version);
        // This version can only exist here after a publisher died before switching CURRENT.
        if published
            .try_exists()
            .map_err(|e| Error::io(&published, e))?
        {
            if !owned_version(
                &published,
                reference.version,
                base.as_ref().map(|r| r.id.as_str()),
            ) {
                return Err(Error::Conflict);
            }
            fs::remove_dir_all(&published).map_err(|e| Error::io(&published, e))?;
        }
        drop(stage_lock);
        fs::rename(dir, &published).map_err(|e| Error::io(&published, e))?;
        let commit = (|| {
            sync_dir(root)?;
            open::atomic_file(&root.join("CURRENT"), |f| {
                serde_json::to_writer(f, &reference).map_err(json_err)
            })
        })();
        if let Err(e) = commit {
            fs::remove_dir_all(&published).map_err(|err| Error::io(&published, err))?;
            return Err(e);
        }
        let owned = published.canonicalize().map_err(|e| Error::Published {
            version: reference.clone(),
            detail: e.to_string(),
        })?;
        v.pool.publish_archive(owned, &mut quota, &mut data_quota);
        checkpoint(true);
        sync_dir(root).map_err(|e| Error::Published {
            version: reference.clone(),
            detail: e.to_string(),
        })?;
        drop(_lock);
        let host = self.shared();
        let mut s = host.lock();
        if !host.is_closed() && s.current.rev == rev {
            s.last_saved = Some((rev, reference.clone()));
        }
        Ok(reference)
    }
    pub fn open_archive(
        &self,
        root: impl AsRef<Path>,
        wanted: Option<&ArchiveRef>,
    ) -> Result<Revision> {
        let host = self.shared();
        let id = next_id()?;
        {
            let mut s = host.lock();
            host.check()?;
            s.open = id;
            s.preview = None;
            s.task = TaskState::Opening(Progress::default());
            host.notify(&mut s);
        }
        let result = (|| {
            let (reference, dir, m, lease) = select(root.as_ref(), wanted)?;
            track_version(&host.pool, &dir)?;
            let mut v = Version::empty(id, &Options::default(), host.pool.clone())?;
            v.archive = Some(reference.clone());
            v.lineage = m.lineage;
            v.lease = Some(lease);
            let mut ends = BTreeMap::new();
            read_table(&dir, &m.sources, &v.pool.clone(), |s: SourceEntry| {
                if s.source.id == 0
                    || s.source.generation == 0
                    || s.start > s.end
                    || ends.insert(s.source, s.end).is_some()
                {
                    return Err(corrupt("invalid or duplicate source"));
                }
                let mut source = version::Source::new(&s.name, &v.pool)?;
                source.separator = s.separator;
                v.has_separators |= s.separator;
                source.raw = Raw::starting(s.start);
                source.ended = true;
                v.sources.edit(&v.pool, 1)?.insert(s.source, source);
                v.next_source = v
                    .next_source
                    .max(s.source.id.checked_add(1).ok_or(Error::Overflow)?);
                Ok(())
            })?;
            let check = || {
                host.check()?;
                if host.lock().open != id {
                    Err(Error::Stale)
                } else {
                    Ok(())
                }
            };
            read_table(&dir, &m.ranges, &v.pool.clone(), |r: RangeEntry| {
                check()?;
                let s = v
                    .sources
                    .edit(&v.pool, 0)?
                    .get_mut(&r.source)
                    .ok_or_else(|| corrupt("unknown range source"))?;
                if r.start != s.raw.end
                    || r.length == 0
                    || r.offset
                        .checked_add(r.length)
                        .is_none_or(|n| n > r.segment.length)
                    || r.start
                        .checked_add(r.length)
                        .is_none_or(|n| n > ends[&r.source])
                {
                    return Err(corrupt("invalid segment range"));
                }
                let mut file = checked_object(&dir, &r.segment)?;
                use std::io::Seek;
                file.seek(std::io::SeekFrom::Start(r.offset))
                    .map_err(|e| Error::io(&dir, e))?;
                let size = v.pool.limits().segment.min(64 << 10);
                let _work = v.pool.reserve(Class::Working, size as u64)?;
                let mut buf = vec![0; size];
                let mut left = r.length;
                while left > 0 {
                    let n = left.min(size as u64) as usize;
                    file.read_exact(&mut buf[..n])
                        .map_err(|e| Error::io(&dir, e))?;
                    s.raw.append(&buf[..n], &v.pool)?;
                    left -= n as u64;
                }
                Ok(())
            })?;
            for (k, s) in v.sources.iter() {
                if s.raw.end != ends[k] {
                    return Err(Error::MissingRange {
                        start: s.raw.end,
                        end: ends[k],
                    });
                }
            }
            let mut reader = version::Reader::default();
            let mut editor = Editor::new(&v.rows);
            let mut last = BTreeMap::<SourceKey, Record>::new();
            let mut previous = None;
            read_table(&dir, &m.rows, &v.pool.clone(), |r: RowEntry| {
                check()?;
                let s = v
                    .sources
                    .edit(&v.pool, 0)?
                    .get_mut(&r.source)
                    .ok_or_else(|| corrupt("unknown row source"))?;
                if previous.is_some_and(|p| r.sequence <= p)
                    || r.start < s.raw.base
                    || r.start > r.end
                    || r.terminator_len > 2
                    || r.end
                        .checked_add(u64::from(r.terminator_len))
                        .is_none_or(|a| a > s.raw.end)
                    || (!r.sealed && r.terminator_len != 0)
                    || (r.terminator_len == 0 && (r.start == r.end || r.end != s.raw.end))
                {
                    return Err(corrupt("invalid global row descriptor"));
                }
                if let Some(prev) = last.get(&r.source) {
                    if prev.after() != r.start || prev.term == 0 {
                        return Err(corrupt("non-contiguous source rows"));
                    }
                } else {
                    s.offsets = OffsetIndex::starting(r.start);
                }
                let row = Record {
                    source: r.source,
                    start: r.start,
                    end: r.end,
                    term: r.terminator_len,
                    sealed: r.sealed,
                };
                let mut pos = r.start;
                let mut final_byte = None;
                while pos < r.end {
                    let stop = pos.saturating_add(8192).min(r.end);
                    reader.with_raw(&v.pool, r.source, &s.raw, pos, stop, |bytes| {
                        if bytes.contains(&b'\n') {
                            return Err(corrupt("row contains an unindexed newline"));
                        }
                        final_byte = bytes.last().copied();
                        Ok(())
                    })?;
                    pos = stop;
                }
                if r.terminator_len == 1 && final_byte == Some(b'\r') {
                    return Err(corrupt("CRLF encoded as LF"));
                }
                reader.with_raw(&v.pool, r.source, &s.raw, r.end, row.after(), |term| {
                    if term
                        != match r.terminator_len {
                            0 => b"".as_slice(),
                            1 => b"\n",
                            _ => b"\r\n",
                        }
                    {
                        return Err(corrupt("row terminator does not match bytes"));
                    }
                    Ok(())
                })?;
                editor.put(r.sequence, row, true, &v.pool)?;
                s.offsets
                    .extend_run(r.sequence, r.sequence, row.after() - r.start, &v.pool)?;
                previous = Some(r.sequence);
                last.insert(r.source, row);
                Ok(())
            })?;
            editor.flush(&v.pool)?;
            v.rows = editor.rows;
            let _view_work = v.pool.reserve(Class::Working, m.view.length)?;
            let doc: ViewDoc = serde_json::from_reader(checked_object(&dir, &m.view)?)
                .map_err(|e| corrupt(e.to_string()))?;
            doc.check_archive(&v)?;
            doc.apply(&mut v, false)?;
            let _writer = host.writer.lock().unwrap();
            let mut s = host.lock();
            if s.open != id {
                return Err(Error::Stale);
            }
            v.rules = s.current.rules.clone();
            v.rev.data = 1;
            v.rev.view = 1;
            let rev = v.rev;
            host.install(&mut s, v, Vec::new(), SplitBatch::default())?;
            s.task = TaskState::Ready;
            host.notify(&mut s);
            Ok(rev)
        })();
        if let Err(e) = &result {
            host.open_failed(id, e);
        }
        result
    }
}

pub fn retain_archive(root: impl AsRef<Path>, r: &ArchiveRef, retain: bool) -> Result<()> {
    let root = root.as_ref();
    let _lease = select(root, Some(r))?.3;
    let _lock = directory_lock(root)?;
    let mark = version_dir(root, r.version).join("retain");
    if retain {
        open::atomic_file(&mark, |_| Ok(()))
    } else {
        match fs::remove_file(&mark) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::io(mark, e)),
        }
    }
}
pub fn collect_archives(root: impl AsRef<Path>) -> Result<Vec<u64>> {
    let root = root.as_ref();
    let _lock = directory_lock(root)?;
    clean_staging(root)?;
    let curr = current(root)?.ok_or(Error::Stale)?;
    let mut removed = Vec::new();
    for entry in fs::read_dir(root).map_err(|e| Error::io(root, e))? {
        let e = entry.map_err(|e| Error::io(root, e))?;
        let p = e.path();
        let Some(n) = parse_version(&e.file_name().to_string_lossy()) else {
            continue;
        };
        if n >= curr.version
            || p.join("retain")
                .try_exists()
                .map_err(|e| Error::io(&p, e))?
        {
            continue;
        }
        if !e.file_type().map_err(|e| Error::io(&p, e))?.is_dir() {
            return Err(corrupt("invalid version directory"));
        }
        if !owned_version(&p, n, Some(&curr.id)) {
            continue;
        }
        let file = lockfile(&p.join("version.lock"))?;
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => continue,
            Err(e) => return Err(Error::io(&p, e)),
        }
        // Holding the directory lock excludes new readers even on Windows, where
        // the lock handle must close before its parent directory can be removed.
        drop(file);
        fs::remove_dir_all(&p).map_err(|e| Error::io(&p, e))?;
        removed.push(n);
    }
    removed.sort_unstable();
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command};

    fn child(root: &Path, mode: &str, gate: &Path) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "backend::archive::tests::archive_child",
                "--nocapture",
            ])
            .env("LOGBAT_TEST_ARCHIVE", root)
            .env("LOGBAT_TEST_MODE", mode)
            .env("LOGBAT_TEST_GATE", gate)
            .spawn()
            .unwrap()
    }
    fn wait_gate(path: &Path, mut process: Option<&mut Child>) {
        let start = Instant::now();
        while !path.exists() {
            if let Some(child) = process.as_mut() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "child exited before reaching its checkpoint"
                );
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "waiting for {}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn content(b: &Backend) -> (Vec<u8>, Vec<u64>, String) {
        let snap = b.snapshot(b.status().revision).unwrap();
        let mut data = Vec::new();
        snap.export_to(Selection::All, &mut data).unwrap();
        (
            data,
            snap.bookmarks()
                .unwrap()
                .iter()
                .map(|id| id.sequence)
                .collect(),
            snap.settings().view.show.clone(),
        )
    }
    fn prepare(b: &Backend, which: &str) {
        let s = b.status().revision.session;
        let k = b.add_source(s, which).unwrap();
        let bytes = format!("{which}\nsame\n");
        b.submit(
            s,
            k,
            1,
            Batch::Data {
                offset: 0,
                bytes: bytes.as_bytes(),
            },
        )
        .unwrap();
        b.set_bookmark(
            RowId {
                session: s,
                sequence: if which == "old" { 0 } else { 1 },
            },
            true,
        )
        .unwrap();
        b.set_view(
            s,
            1,
            ViewSpec {
                show: which.into(),
                ..Default::default()
            },
        )
        .unwrap();
    }
    #[test]
    fn archive_child() {
        let Some(root) = std::env::var_os("LOGBAT_TEST_ARCHIVE").map(PathBuf::from) else {
            return;
        };
        let mode = std::env::var("LOGBAT_TEST_MODE").unwrap();
        let gate = PathBuf::from(std::env::var_os("LOGBAT_TEST_GATE").unwrap());
        let b = Backend::new(Options::default()).unwrap();
        if mode == "reader" {
            b.open_archive(root, None).unwrap();
            fs::write(&gate, []).unwrap();
            wait_gate(&gate.with_extension("release"), None);
            assert_eq!(
                content(&b),
                (b"old\nsame\n".to_vec(), vec![0], "old".into())
            );
            return;
        }
        prepare(&b, "new");
        b.save_version(b.status().revision, &root, |switched| {
            if switched == (mode == "after") {
                fs::write(&gate, []).unwrap();
                // The parent terminates this process at the selected publication boundary.
                loop {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        })
        .unwrap();
    }
    #[test]
    fn cross_process_commit_read_locks_and_crash_recovery() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("archive");
        let b = Backend::new(Default::default()).unwrap();
        prepare(&b, "old");
        let old = b.save_archive_and_view(b.status().revision, &root).unwrap();
        let ga = tmp.path().join("reader-a");
        let gb = tmp.path().join("reader-b");
        let mut a = child(&root, "reader", &ga);
        let mut other = child(&root, "reader", &gb);
        wait_gate(&ga, Some(&mut a));
        wait_gate(&gb, Some(&mut other));
        for mode in ["before", "after"] {
            let gate = tmp.path().join(mode);
            let mut writer = child(&root, mode, &gate);
            wait_gate(&gate, Some(&mut writer));
            writer.kill().unwrap();
            writer.wait().unwrap();
            let reopened = Backend::new(Default::default()).unwrap();
            reopened.open_archive(&root, None).unwrap();
            let expected = if mode == "before" {
                (b"old\nsame\n".to_vec(), vec![0], "old".into())
            } else {
                (b"new\nsame\n".to_vec(), vec![1], "new".into())
            };
            assert_eq!(content(&reopened), expected);
        }
        retain_archive(&root, &old, true).unwrap();
        a.kill().unwrap();
        a.wait().unwrap();
        assert!(collect_archives(&root).unwrap().is_empty());
        retain_archive(&root, &old, false).unwrap();
        assert!(collect_archives(&root).unwrap().is_empty());
        fs::write(gb.with_extension("release"), []).unwrap();
        assert!(other.wait().unwrap().success());
        assert_eq!(collect_archives(&root).unwrap(), [1]);
        assert!(b.open_archive(&root, Some(&old)).is_err());
        assert!(!fs::read_dir(root).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".logbat-staging-")));
    }
    #[test]
    fn two_publishers_compare_the_same_starting_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let b = Backend::new(Default::default()).unwrap();
        prepare(&b, "old");
        let r = b.status().revision;
        let first = b.save_archive_and_view(r, &root).unwrap();
        let (ready, wait) = std::sync::mpsc::channel();
        let (resume, gate) = std::sync::mpsc::channel();
        let other = {
            let b = b.clone();
            let root = root.clone();
            std::thread::spawn(move || {
                b.save_version(r, &root, |switched| {
                    if !switched {
                        ready.send(()).unwrap();
                        gate.recv().unwrap();
                    }
                })
            })
        };
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = b.save_archive_and_view(r, &root).unwrap();
        assert_eq!(second.version, first.version + 1);
        resume.send(()).unwrap();
        assert_eq!(other.join().unwrap(), Err(Error::Conflict));
        let external = dir.path().join("external-view.json");
        b.save_view(r, &external).unwrap();
        let v = b.open_archive(&root, None).unwrap();
        let marked = RowId {
            session: v.session,
            sequence: 0,
        };
        b.set_bookmark(marked, false).unwrap();
        assert!(b
            .load_view(v.session, 9, &external)
            .unwrap()
            .unresolved
            .is_empty());
        assert_eq!(
            b.snapshot(b.status().revision)
                .unwrap()
                .bookmarks()
                .unwrap(),
            [marked]
        );
    }

    #[test]
    fn broken_archives_and_quota_do_not_replace_the_current_session() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let b = Backend::new(Default::default()).unwrap();
        prepare(&b, "old");
        let rev = b.status().revision;
        let old = b.save_archive_and_view(rev, root).unwrap();
        let original = content(&b);
        let limits = b.limits();
        let now = b.usage();
        b.set_limits(Limits {
            disk: now.disk + 1,
            ..limits.clone()
        })
        .unwrap();
        assert!(matches!(
            b.save_archive_and_view(rev, root),
            Err(Error::Limit {
                resource: "disk",
                ..
            })
        ));
        assert_eq!(current(root).unwrap().unwrap(), old);
        b.set_limits(limits).unwrap();
        let dir = version_dir(root, 1);
        let manifest = dir.join("manifest.json");
        let original_manifest = fs::read(&manifest).unwrap();
        let mut document: serde_json::Value = serde_json::from_slice(&original_manifest).unwrap();
        document["rows"]["name"] = "../outside".into();
        fs::write(&manifest, serde_json::to_vec(&document).unwrap()).unwrap();
        assert!(matches!(b.open_archive(root, None), Err(Error::Corrupt(_))));
        assert_eq!(content(&b), original);
        document["version"] = 2.into();
        fs::write(&manifest, serde_json::to_vec(&document).unwrap()).unwrap();
        assert!(b.open_archive(root, None).is_err());
        fs::write(&manifest, original_manifest).unwrap();
        let segment = dir.join("segment-00000000000000000000.bin");
        let data = fs::read(&segment).unwrap();
        fs::write(&segment, vec![0; data.len()]).unwrap();
        assert!(matches!(b.open_archive(root, None), Err(Error::Corrupt(_))));
        fs::remove_file(segment).unwrap();
        assert!(b.open_archive(root, None).is_err());
        assert_eq!(b.status().revision, rev);
    }
}
