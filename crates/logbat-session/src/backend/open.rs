use super::storage::Class;
use super::*;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

struct Completion<T> {
    result: Mutex<Option<Result<T>>>,
    done: Condvar,
    cancel: AtomicBool,
}
impl<T: Clone> Completion<T> {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            result: Mutex::new(None),
            done: Condvar::new(),
            cancel: AtomicBool::new(false),
        })
    }
    fn finish(&self, result: Result<T>) {
        *self.result.lock().unwrap() = Some(result);
        self.done.notify_all();
    }
    fn wait(&self) -> Result<T> {
        self.done
            .wait_while(self.result.lock().unwrap(), |r| r.is_none())
            .unwrap()
            .clone()
            .unwrap()
    }
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}
pub struct OpenJob {
    host: Arc<Shared>,
    id: u64,
    done: Arc<Completion<Revision>>,
}
impl OpenJob {
    pub fn wait(&self) -> Result<Revision> {
        self.done.wait()
    }
    pub fn try_result(&self) -> Option<Result<Revision>> {
        self.done.result.lock().unwrap().clone()
    }
    pub fn request_cancel(&self) {
        let _state = self.host.lock();
        self.done.cancel.store(true, Ordering::Release);
    }
    pub fn cancel(&self) -> Result<Revision> {
        self.request_cancel();
        self.done.wait()
    }
    pub fn preview(&self, start: u64, limits: PageLimits) -> Result<PageResult> {
        let s = self.host.lock();
        self.host.check()?;
        if s.open != self.id {
            return Err(Error::Stale);
        }
        let notice = s.notice;
        let (version, progress) = if let Some((v, p)) = &s.preview {
            (v.clone(), Some(*p))
        } else if s.current.rev.session == self.id {
            (s.current.clone(), None)
        } else {
            return Err(Error::Stale);
        };
        drop(s);
        match (version.page(start, limits)?, progress) {
            (PageResult::End { revision }, Some(progress)) => Ok(PageResult::Pending {
                revision,
                progress,
                notification: notice,
            }),
            (page, _) => Ok(page),
        }
    }
}
pub struct ExportJob {
    done: Arc<Completion<()>>,
    written: Arc<AtomicU64>,
}
impl ExportJob {
    /// Bytes sent to the temporary output. Successful publication is reported by `wait`.
    pub fn bytes_written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }
    pub fn wait(&self) -> Result<()> {
        self.done.wait()
    }
    pub fn try_result(&self) -> Option<Result<()>> {
        self.done.result.lock().unwrap().clone()
    }
    pub fn request_cancel(&self) {
        let _commit = self.done.result.lock().unwrap();
        self.done.cancel.store(true, Ordering::Release);
    }
    pub fn cancel(&self) -> Result<()> {
        self.request_cancel();
        self.wait()
    }
}
pub(super) fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
pub(super) fn atomic_file(path: &Path, f: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(parent(path)).map_err(|e| Error::io(path, e))?;
    f(tmp.as_file_mut())?;
    tmp.as_file().sync_all().map_err(|e| Error::io(path, e))?;
    tmp.persist(path).map_err(|e| Error::io(path, e.error))?;
    Ok(())
}
impl Backend {
    /// File handles and their initial endpoints are fixed before this returns.
    /// None inherits the committed display settings at the time of the request.
    pub fn start_open(&self, files: &[PathBuf], settings: Option<Settings>) -> Result<OpenJob> {
        self.open_files_impl(files, settings, false, &mut None)
    }
    /// Desktop reader with LogNote's visible separator before each appended source.
    /// Source data and raw exports retain the bytes from the original files.
    pub fn start_reading_files(
        &self,
        files: &[PathBuf],
        names: &[String],
        settings: Option<Settings>,
    ) -> Result<OpenJob> {
        if files.len() != names.len() || names.iter().any(|s| s.len() > 65536) {
            return Err(Error::invalid(
                "provide one display name per file, up to 64 KiB each",
            ));
        }
        self.open_with_hook(files, settings, Some(names), false, &mut None, |_| {})
    }
    pub(super) fn open_files_impl(
        &self,
        files: &[PathBuf],
        settings: Option<Settings>,
        follow_last: bool,
        last: &mut Option<(File, SourceKey)>,
    ) -> Result<OpenJob> {
        self.open_with_hook(files, settings, None, follow_last, last, |_| {})
    }
    fn open_with_hook(
        &self,
        files: &[PathBuf],
        settings: Option<Settings>,
        names: Option<&[String]>,
        follow_last: bool,
        last: &mut Option<(File, SourceKey)>,
        hook: impl Fn(Progress) + Send + 'static,
    ) -> Result<OpenJob> {
        let host = self.shared().clone();
        let id = next_id()?;
        let (mut v, mut progress) = {
            let mut s = host.lock();
            host.check()?;
            let inherited = settings.is_none().then(|| s.current.plan.clone());
            let options = Options {
                settings: settings.unwrap_or_else(|| s.current.plan.settings.clone()),
                scrollback: s.current.scrollback,
                split_dir: s.current.split_dir.clone(),
                ..Options::default()
            };
            let mut v = match inherited {
                Some(plan) => Version::empty_with_plan(id, &options, host.pool.clone(), plan)?,
                None => Version::empty(id, &options, host.pool.clone())?,
            };
            v.rules = s.current.rules.clone();
            s.open = id;
            s.task = TaskState::Opening(Progress::default());
            s.preview = Some((Arc::new(v.clone()), Progress::default()));
            host.notify(&mut s);
            (v, Progress::default())
        };
        let files = (|| {
            let mut opened = Vec::new();
            for (i, path) in files.iter().enumerate() {
                let file = File::open(path).map_err(|e| Error::io(path, e))?;
                let meta = file.metadata().map_err(|e| Error::io(path, e))?;
                if !meta.is_file() {
                    return Err(Error::invalid("start_open requires regular files"));
                }
                let end = meta.len();
                progress.total = progress.total.checked_add(end).ok_or(Error::Overflow)?;
                let key = v.add_source(&path.to_string_lossy())?;
                let keep = follow_last && i + 1 == files.len();
                if keep {
                    *last = Some((file.try_clone().map_err(|e| Error::io(path, e))?, key));
                }
                opened.push((
                    file,
                    path.clone(),
                    end,
                    key,
                    keep,
                    names.map(|list| list[i].clone()),
                ));
            }
            Ok(opened)
        })();
        let files = match files {
            Ok(files) => files,
            Err(e) => {
                host.open_failed(id, &e);
                return Err(e);
            }
        };
        {
            let mut s = host.lock();
            if s.open != id {
                return Err(Error::Stale);
            }
            s.preview = Some((Arc::new(v.clone()), progress));
            s.task = TaskState::Opening(progress);
            host.notify(&mut s);
        }
        let done = Completion::<Revision>::new();
        let signal = done.clone();
        let h = host.clone();
        let spawn = host.spawn("logbat-open", move || {
            let result = (|| {
                let check = || {
                    h.check()?;
                    signal.check()?;
                    if h.lock().open != id {
                        Err(Error::Stale)
                    } else {
                        Ok(())
                    }
                };
                let mut split = SplitBatch::default();
                let mut jobs = Vec::new();
                for (mut file, path, end, key, keep, name) in files {
                    if let Some(name) = name.filter(|_| v.rows.next != 0) {
                        check()?;
                        let name = name.replace('\r', "\\r").replace('\n', "\\n");
                        let label = format!("LogNote - APPEND LOG : {name}\n");
                        let marker = v.add_source("LogNote append separator")?;
                        v.sources
                            .edit(&v.pool, 0)?
                            .get_mut(&marker)
                            .unwrap()
                            .separator = true;
                        v.has_separators = true;
                        let mut seq = 1;
                        let mut offset = 0;
                        for chunk in label.as_bytes().chunks(v.pool.limits().batch) {
                            v.apply(
                                marker,
                                seq,
                                Batch::Data {
                                    offset,
                                    bytes: chunk,
                                },
                                &mut jobs,
                                &mut split,
                            )?;
                            seq += 1;
                            offset += chunk.len() as u64;
                        }
                        v.apply(marker, seq, Batch::Finish, &mut jobs, &mut split)?;
                    }
                    let size = h.pool.limits().batch.min(1 << 20);
                    let _work = h.pool.reserve(Class::Working, size as u64)?;
                    let mut buf = vec![0; size];
                    let mut pos = 0;
                    let mut seq = 1;
                    while pos < end {
                        check()?;
                        let n = (end - pos).min(size as u64) as usize;
                        if let Err(e) = file.read_exact(&mut buf[..n]) {
                            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                                return Err(Error::SourceChanged { path, offset: pos });
                            }
                            return Err(Error::io(&path, e));
                        }
                        v.apply(
                            key,
                            seq,
                            Batch::Data {
                                offset: pos,
                                bytes: &buf[..n],
                            },
                            &mut jobs,
                            &mut split,
                        )?;
                        pos += n as u64;
                        seq += 1;
                        progress.read += n as u64;
                        let mut s = h.lock();
                        if s.open != id {
                            return Err(Error::Stale);
                        }
                        h.check()?;
                        signal.check()?;
                        s.preview = Some((Arc::new(v.clone()), progress));
                        s.task = TaskState::Opening(progress);
                        h.notify(&mut s);
                        drop(s);
                        hook(progress);
                    }
                    if !keep {
                        v.apply(key, seq, Batch::Finish, &mut jobs, &mut split)?;
                    }
                }
                let _writer = h.writer.lock().unwrap();
                let mut s = h.lock();
                if s.open != id {
                    return Err(Error::Stale);
                }
                signal.check()?;
                let rev = v.rev;
                h.install(&mut s, v, jobs, split)?;
                s.preview = None;
                s.task = TaskState::Ready;
                h.notify(&mut s);
                Ok(rev)
            })();
            if let Err(e) = &result {
                h.open_failed(id, e);
            }
            signal.finish(result);
        });
        if let Err(e) = spawn {
            host.open_failed(id, &e);
            return Err(e);
        }
        Ok(OpenJob { host, id, done })
    }
    pub fn start_export(
        &self,
        revision: Revision,
        selection: Selection,
        target: impl AsRef<Path>,
    ) -> Result<ExportJob> {
        self.export_with_hook(revision, selection, target.as_ref(), || {})
    }
    fn export_with_hook(
        &self,
        revision: Revision,
        selection: Selection,
        target: &Path,
        ready: impl FnOnce() + Send + 'static,
    ) -> Result<ExportJob> {
        let snap = self.snapshot(revision)?;
        if let Selection::Source(k) = selection {
            snap.version.source(k)?;
        }
        let path = target.to_owned();
        let done = Completion::new();
        let signal = done.clone();
        let written = Arc::new(AtomicU64::new(0));
        let progress = written.clone();
        let host = self.shared().clone();
        self.shared().spawn("logbat-export", move || {
            let result = (|| {
                let mut tmp = tempfile::NamedTempFile::new_in(parent(&path))
                    .map_err(|e| Error::io(&path, e))?;
                {
                    let capacity = 8192.min(host.pool.limits().working / 4);
                    let buffer = host.pool.reserve(Class::Working, capacity).ok();
                    let capacity = if buffer.is_some() {
                        capacity as usize
                    } else {
                        0
                    };
                    let mut out = std::io::BufWriter::with_capacity(capacity, tmp.as_file_mut());
                    let check = || {
                        host.check()?;
                        signal.check()
                    };
                    snap.version.export(selection, check, |b| {
                        check()?;
                        out.write_all(b).map_err(|e| Error::io(&path, e))?;
                        progress.fetch_add(b.len() as u64, Ordering::Relaxed);
                        Ok(())
                    })?;
                    out.flush().map_err(|e| Error::io(&path, e))?;
                }
                tmp.as_file().sync_all().map_err(|e| Error::io(&path, e))?;
                ready();
                let _commit = signal.result.lock().unwrap();
                host.check()?;
                signal.check()?;
                tmp.persist(&path).map_err(|e| Error::io(&path, e.error))?;
                Ok(())
            })();
            drop(snap);
            signal.finish(result);
        })?;
        Ok(ExportJob { done, written })
    }
}
impl Shared {
    pub(super) fn open_failed(&self, id: u64, e: &Error) {
        let mut s = self.lock();
        if s.open == id && !self.is_closed() {
            s.preview = None;
            s.task = if *e == Error::Cancelled {
                TaskState::Cancelled
            } else {
                TaskState::Failed(e.clone())
            };
            self.notify(&mut s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::mpsc};

    #[test]
    fn isolated_prefix_cancel_stale_and_fixed_endpoint() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("test");
        let b = Backend::new(Options {
            limits: Limits {
                batch: 4,
                ..Default::default()
            },
            ..Default::default()
        })
        .unwrap();
        fs::write(&p, b"old\n").unwrap();
        let old = b.start_open(&[p.clone()], None).unwrap().wait().unwrap();
        let first = RowId {
            session: old.session,
            sequence: 0,
        };
        let old = b.set_bookmark(first, true).unwrap();
        fs::write(&p, b"one\nhit\n").unwrap();
        let opts = Settings {
            view: ViewSpec {
                show: "hit".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        for cancel in [true, false] {
            let (tx, rx) = mpsc::channel();
            let (resume, gate) = mpsc::channel();
            let j = b
                .open_with_hook(
                    &[p.clone()],
                    Some(opts.clone()),
                    None,
                    false,
                    &mut None,
                    move |p| {
                        if p.read == 4 {
                            tx.send(()).unwrap();
                            gate.recv().unwrap();
                        }
                    },
                )
                .unwrap();
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let pending = j.preview(0, PageLimits::default()).unwrap();
            assert!(matches!(
                pending,
                PageResult::Pending {
                    progress: Progress { read: 4, total: 8 },
                    ..
                }
            ));
            assert!(matches!(
                b.wait_change(b.status().notification, Duration::ZERO),
                Change::Timeout
            ));
            if cancel {
                j.request_cancel();
                resume.send(()).unwrap();
                assert_eq!(j.wait(), Err(Error::Cancelled));
                assert_eq!(b.status().revision, old);
                assert!(matches!(b.locate(first), Ok(Location::Visible { .. })));
            } else {
                let replacement = b.start_open(&[], None).unwrap().wait().unwrap();
                assert_eq!(j.preview(0, PageLimits::default()), Err(Error::Stale));
                resume.send(()).unwrap();
                assert_eq!(j.wait(), Err(Error::Stale));
                assert_eq!(b.status().revision, replacement);
            }
        }
        let (tx, rx) = mpsc::channel();
        let (resume, gate) = mpsc::channel();
        let j = b
            .open_with_hook(&[p.clone()], Some(opts), None, false, &mut None, move |p| {
                if p.read == 4 {
                    tx.send(()).unwrap();
                    gate.recv().unwrap();
                }
            })
            .unwrap();
        rx.recv().unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(b"later\n")
            .unwrap();
        let old = b.status().revision;
        b.set_find(
            old.session,
            1,
            Find {
                text: "old".into(),
                case_insensitive: false,
            },
        )
        .unwrap();
        resume.send(()).unwrap();
        let r = j.wait().unwrap();
        assert_eq!(j.cancel().unwrap(), r);
        assert_eq!(b.status().rows, 2);
        assert_eq!(b.snapshot(r).unwrap().settings().find, Find::default());
        assert_eq!(b.status().matches, 1);
    }
    #[test]
    fn cancelled_export_preserves_destination_and_replacement_preserves_export() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("source");
        let target = t.path().join("target");
        fs::write(&f, b"one\r\nfinal").unwrap();
        fs::write(&target, b"previous").unwrap();
        let b = Backend::new(Options::default()).unwrap();
        let r = b.start_open(&[f], None).unwrap().wait().unwrap();
        for cancel in [true, false] {
            let (tx, rx) = mpsc::channel();
            let (resume, gate) = mpsc::channel();
            let j = b
                .export_with_hook(r, Selection::All, &target, move || {
                    tx.send(()).unwrap();
                    gate.recv().unwrap();
                })
                .unwrap();
            rx.recv().unwrap();
            assert_eq!(j.bytes_written(), 10);
            if cancel {
                j.request_cancel();
            } else {
                b.start_open(&[], None).unwrap().wait().unwrap();
            }
            resume.send(()).unwrap();
            if cancel {
                assert_eq!(j.wait(), Err(Error::Cancelled));
                assert_eq!(fs::read(&target).unwrap(), b"previous");
            } else {
                j.wait().unwrap();
                assert_eq!(fs::read(&target).unwrap(), b"one\nfinal\n");
            }
        }
    }
}
