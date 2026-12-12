use super::capture::Recorder;
use super::storage::Class;
use super::*;
use command_group::{CommandGroup, GroupChild};
use same_file::Handle;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceState {
    Running,
    Paused,
    Blocked(Error),
    Stopped,
    Exited(Option<i32>),
    Failed(Error),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChange {
    Rotated,
    Truncated,
    RewrittenPrefix { confirmed: u64 },
}
#[derive(Clone, Debug)]
pub struct SourceStatus {
    pub last_change: Option<FileChange>,
    pub source: SourceKey,
    pub cursor: u64,
    pub acknowledged: u64,
    pub pending_bytes: usize,
    pub state: SourceState,
}
#[derive(Clone, Debug)]
pub struct PendingBatch {
    pub source: SourceKey,
    pub seq: u64,
    pub offset: u64,
    pub bytes: Option<Vec<u8>>,
}
struct ControlState {
    unconfirmed: Option<PendingBatch>,
    buffer_charge: Option<storage::Charge>,
    status: SourceStatus,
    paused: bool,
    stop: bool,
    retry_on_stop: bool,
    done: bool,
    retry: u64,
    requested: u64,
    polled: u64,
}
pub(super) struct Control {
    inner: Mutex<ControlState>,
    cv: Condvar,
    child: Mutex<Option<GroupChild>>,
    host: Weak<Shared>,
}
impl Control {
    pub(super) fn status(&self) -> SourceStatus {
        self.inner.lock().unwrap().status.clone()
    }
    fn new_generation(&self, key: SourceKey, reason: FileChange) {
        let mut g = self.inner.lock().unwrap();
        g.status.source = key;
        g.status.acknowledged = 0;
        g.status.cursor = 0;
        g.status.last_change = Some(reason);
    }
    fn notify(&self) {
        if let Some(h) = self.host.upgrade() {
            h.notify(&mut h.lock());
        }
    }
    pub fn signal_stop(&self) {
        self.request_stop(false);
    }
    fn request_stop(&self, allow_retry: bool) {
        {
            let mut c = self.inner.lock().unwrap();
            if !c.stop || !allow_retry {
                c.retry_on_stop = allow_retry;
            }
            c.stop = true;
            c.paused = false;
            self.cv.notify_all();
        }
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }
    fn checkpoint(&self, h: &Shared, id: u64) -> Result<bool> {
        loop {
            h.current(id)?;
            let g = self.inner.lock().unwrap();
            if !g.paused || g.stop {
                return Ok(g.stop);
            }
            drop(self.cv.wait_timeout(g, Duration::from_millis(30)).unwrap());
        }
    }
    fn buffer(&self, h: &Shared, size: usize) -> Result<Vec<u8>> {
        let charge = h.pool.reserve(Class::Working, size as u64)?;
        self.inner.lock().unwrap().buffer_charge = Some(charge);
        Ok(vec![0; size])
    }
    fn send(&self, h: &Shared, id: u64, data: Option<(&mut Vec<u8>, usize)>) -> Result<()> {
        self.send_recorded(h, id, data, None)
    }
    fn send_recorded(
        &self,
        h: &Shared,
        id: u64,
        data: Option<(&mut Vec<u8>, usize)>,
        mut recorder: Option<&mut Recorder>,
    ) -> Result<()> {
        let bytes = data.as_ref().map(|(buf, n)| &buf[..*n]);
        let (k, seq, pos) = {
            let mut g = self.inner.lock().unwrap();
            g.status.pending_bytes = bytes.map_or(0, <[u8]>::len);
            (
                g.status.source,
                g.status
                    .acknowledged
                    .checked_add(1)
                    .ok_or(Error::Overflow)?,
                g.status.cursor,
            )
        };
        let error = loop {
            if let Err(e) = self.checkpoint(h, id) {
                break e;
            }
            let epoch = self.inner.lock().unwrap().retry;
            let event = bytes.map_or(Batch::Finish, |b| Batch::Data {
                offset: pos,
                bytes: b,
            });
            let output = match recorder.as_deref_mut() {
                Some(r) => r.record(pos, bytes),
                None => Ok(()),
            };
            match output.and_then(|()| h.batch(id, k, seq, event)) {
                Ok(_) => {
                    let mut g = self.inner.lock().unwrap();
                    g.status.acknowledged = seq;
                    g.status.cursor += bytes.map_or(0, |b| b.len() as u64);
                    g.status.pending_bytes = 0;
                    if !g.paused {
                        g.status.state = SourceState::Running;
                    }
                    return Ok(());
                }
                Err(e @ (Error::Limit { .. } | Error::LineLimit { .. } | Error::Io { .. })) => {
                    {
                        let mut g = self.inner.lock().unwrap();
                        g.status.state = SourceState::Blocked(e.clone());
                        self.cv.notify_all();
                    }
                    self.notify();
                    let mut g = self.inner.lock().unwrap();
                    // Quota releases can come from an external snapshot being dropped.
                    if (!g.stop || g.retry_on_stop) && g.retry == epoch {
                        g = self
                            .cv
                            .wait_timeout(g, Duration::from_millis(100))
                            .unwrap()
                            .0;
                    }
                    if g.stop && !g.retry_on_stop {
                        break e;
                    }
                }
                Err(e) => break e,
            }
        };
        self.inner.lock().unwrap().unconfirmed = Some(PendingBatch {
            source: k,
            seq,
            offset: pos,
            bytes: data.map(|(buf, n)| {
                buf.truncate(n);
                std::mem::take(buf)
            }),
        });
        Err(error)
    }
    fn finish(&self, result: Result<SourceState>) {
        let mut g = self.inner.lock().unwrap();
        g.status.state = result.unwrap_or_else(SourceState::Failed);
        if g.unconfirmed.as_ref().is_none_or(|b| b.bytes.is_none()) {
            g.buffer_charge = None;
        }
        g.done = true;
        self.cv.notify_all();
        drop(g);
        self.notify();
    }
}
#[derive(Clone)]
pub struct SourceHandle {
    session: u64,
    capture_directory: Option<PathBuf>,
    control: Arc<Control>,
}
impl SourceHandle {
    pub fn capture_directory(&self) -> Option<&Path> {
        self.capture_directory.as_deref()
    }
    /// A batch still awaiting acknowledgement when a requested stop could not drain.
    pub fn take_pending(&self) -> Option<PendingBatch> {
        let mut g = self.control.inner.lock().unwrap();
        let pending = g.unconfirmed.take()?;
        g.buffer_charge = None;
        g.status.pending_bytes = 0;
        drop(g);
        self.control.notify();
        Some(pending)
    }
    pub fn status(&self) -> SourceStatus {
        self.control.inner.lock().unwrap().status.clone()
    }
    /// True after the worker has terminated and all received data and finish
    /// records were acknowledged. A rejected finish record carries zero bytes.
    pub fn can_restart(&self) -> bool {
        let g = self.control.inner.lock().unwrap();
        g.done && g.status.pending_bytes == 0 && g.unconfirmed.is_none()
    }
    pub fn pause(&self) {
        let mut g = self.control.inner.lock().unwrap();
        if !g.done {
            g.paused = true;
            g.status.state = SourceState::Paused;
        }
        drop(g);
        self.control.notify();
    }
    pub fn resume(&self) {
        let mut g = self.control.inner.lock().unwrap();
        if !g.done {
            g.paused = false;
            g.retry += 1;
            g.status.state = SourceState::Running;
        }
        self.control.cv.notify_all();
        drop(g);
        self.control.notify();
    }
    /// Wait until a file reader has inspected the path after this call.
    pub(super) fn refresh_file(&self) -> Result<()> {
        let c = &self.control;
        let mut g = c.inner.lock().unwrap();
        g.requested += 1;
        let request = g.requested;
        c.cv.notify_all();
        g =
            c.cv.wait_while(g, |g| {
                !g.done && g.polled < request && !matches!(g.status.state, SourceState::Blocked(_))
            })
            .unwrap();
        match &g.status.state {
            SourceState::Failed(e) | SourceState::Blocked(e) => Err(e.clone()),
            _ => Ok(()),
        }
    }
    pub fn wait(&self) -> SourceStatus {
        self.control
            .cv
            .wait_while(self.control.inner.lock().unwrap(), |g| !g.done)
            .unwrap()
            .status
            .clone()
    }
    /// Request the end of input and wait for the final acknowledgement. A
    /// recoverable sink error keeps the worker and original pending batch alive.
    pub fn stop_and_drain(&self) -> SourceStatus {
        self.control.request_stop(true);
        let state = self.control.inner.lock().unwrap();
        self.control
            .cv
            .wait_while(state, |s| {
                !s.done && !matches!(s.status.state, SourceState::Blocked(_))
            })
            .unwrap()
            .status
            .clone()
    }
    pub fn stop(&self) -> SourceStatus {
        self.control.signal_stop();
        self.wait()
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TruncatedHistory {
    Discard,
    Keep,
}

impl Backend {
    fn control(&self, key: SourceKey) -> Arc<Control> {
        let control = Arc::new(Control {
            host: Arc::downgrade(self.shared()),
            child: Mutex::new(None),
            inner: Mutex::new(ControlState {
                unconfirmed: None,
                buffer_charge: None,
                status: SourceStatus {
                    last_change: None,
                    source: key,
                    cursor: 0,
                    acknowledged: 0,
                    pending_bytes: 0,
                    state: SourceState::Running,
                },
                done: false,
                stop: false,
                retry_on_stop: false,
                paused: false,
                retry: 0,
                requested: 0,
                polled: 0,
            }),
            cv: Condvar::new(),
        });
        let mut s = self.shared().lock();
        s.sources.retain(|c| c.strong_count() != 0);
        s.sources.push(Arc::downgrade(&control));
        control
    }
    pub fn follow_file(&self, id: u64, path: impl AsRef<Path>) -> Result<SourceHandle> {
        self.follow_path(id, path.as_ref(), TruncatedHistory::Discard, None)
    }
    /// Keep previously captured bytes available for desktop context and export even if
    /// another process truncates the file in place.
    pub fn follow_reading_file(&self, id: u64, path: impl AsRef<Path>) -> Result<SourceHandle> {
        self.follow_reading_file_from(id, path, None)
    }
    pub fn follow_reading_file_from(
        &self,
        id: u64,
        path: impl AsRef<Path>,
        previous: Option<&SourceHandle>,
    ) -> Result<SourceHandle> {
        self.follow_path(
            id,
            path.as_ref(),
            TruncatedHistory::Keep,
            Self::previous_key(id, previous)?,
        )
    }

    fn previous_key(id: u64, previous: Option<&SourceHandle>) -> Result<Option<SourceKey>> {
        previous
            .map(|handle| {
                if handle.session != id {
                    return Err(Error::Stale);
                }
                if !handle.can_restart() {
                    return Err(Error::Busy);
                }
                Ok(handle.status().source)
            })
            .transpose()
    }

    fn source_for_run(&self, id: u64, name: &str, old: Option<SourceKey>) -> Result<SourceKey> {
        match old {
            Some(key) => self.restart_source(id, key, false),
            None => self.add_source(id, name),
        }
    }

    fn follow_path(
        &self,
        id: u64,
        path: &Path,
        history: TruncatedHistory,
        old: Option<SourceKey>,
    ) -> Result<SourceHandle> {
        let path = path.to_owned();
        let handle = File::open(&path)
            .and_then(Handle::from_file)
            .map_err(|e| Error::io(&path, e))?;
        if !handle
            .as_file()
            .metadata()
            .map_err(|e| Error::io(&path, e))?
            .is_file()
        {
            return Err(Error::invalid("follow requires a regular file"));
        }
        let key = self.source_for_run(id, &path.to_string_lossy(), old)?;
        self.follow_handle(id, path, handle, key, history)
    }
    pub(super) fn follow_handle(
        &self,
        id: u64,
        path: PathBuf,
        mut handle: Handle,
        key: SourceKey,
        history: TruncatedHistory,
    ) -> Result<SourceHandle> {
        let v = self.shared().current(id)?;
        let source = v.source(key)?;
        handle
            .as_file_mut()
            .seek(SeekFrom::Start(source.raw.end))
            .map_err(|e| Error::io(&path, e))?;
        let c = self.control(key);
        {
            let mut g = c.inner.lock().unwrap();
            g.status.acknowledged = source.seq;
            g.status.cursor = source.raw.end;
        }
        let host = self.shared().clone();
        let worker = c.clone();
        host.clone().spawn("logbat-follow", move || {
            let result = follow(&host, id, &worker, path, handle, history);
            worker.finish(result);
        })?;
        Ok(SourceHandle {
            session: id,
            control: c,
            capture_directory: None,
        })
    }
    pub fn start_command(&self, id: u64, program: &str, args: &[String]) -> Result<SourceHandle> {
        self.command(id, None, program, args, None)
    }
    pub fn start_command_capture(
        &self,
        id: u64,
        program: &str,
        args: &[String],
        output: CaptureOptions,
    ) -> Result<SourceHandle> {
        self.start_command_capture_from(id, program, args, output, None)
    }
    pub fn start_command_capture_from(
        &self,
        id: u64,
        program: &str,
        args: &[String],
        output: CaptureOptions,
        previous: Option<&SourceHandle>,
    ) -> Result<SourceHandle> {
        self.command(
            id,
            Self::previous_key(id, previous)?,
            program,
            args,
            Some(output),
        )
    }
    pub fn reconnect_command(
        &self,
        id: u64,
        old: SourceKey,
        program: &str,
        args: &[String],
    ) -> Result<SourceHandle> {
        if !self.shared().current(id)?.source(old)?.ended {
            return Err(Error::Busy);
        }
        self.command(id, Some(old), program, args, None)
    }
    pub fn start_adb(&self, id: u64, serial: &str, args: &[String]) -> Result<SourceHandle> {
        self.adb_command(id, None, serial, args, None)
    }
    pub fn start_adb_capture(
        &self,
        id: u64,
        serial: &str,
        args: &[String],
        output: CaptureOptions,
    ) -> Result<SourceHandle> {
        self.start_adb_capture_from(id, serial, args, output, None)
    }
    pub fn start_adb_capture_from(
        &self,
        id: u64,
        serial: &str,
        args: &[String],
        output: CaptureOptions,
        previous: Option<&SourceHandle>,
    ) -> Result<SourceHandle> {
        self.adb_command(
            id,
            Self::previous_key(id, previous)?,
            serial,
            args,
            Some(output),
        )
    }
    fn adb_command(
        &self,
        id: u64,
        old: Option<SourceKey>,
        serial: &str,
        args: &[String],
        output: Option<CaptureOptions>,
    ) -> Result<SourceHandle> {
        if serial.is_empty() {
            return Err(Error::invalid("adb serial is empty"));
        }
        let mut all = vec!["-s".to_owned(), serial.to_owned()];
        all.extend_from_slice(args);
        self.command(id, old, "adb", &all, output)
    }
    pub fn list_adb_devices() -> Result<Vec<String>> {
        let output = Command::new("adb")
            .arg("devices")
            .output()
            .map_err(|e| Error::io("adb", e))?;
        if !output.status.success() {
            return Err(Error::Io {
                path: "adb".into(),
                reason: String::from_utf8_lossy(&output.stderr).into_owned(),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let serial = fields.next()?;
                (fields.next() == Some("device")).then(|| serial.to_owned())
            })
            .collect())
    }
    fn command(
        &self,
        id: u64,
        old: Option<SourceKey>,
        program: &str,
        args: &[String],
        output: Option<CaptureOptions>,
    ) -> Result<SourceHandle> {
        self.shared().current(id)?;
        let (directory, mut recorder) = output.map(Recorder::create).transpose()?.unzip();
        let mut command = Command::new(program);
        command.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut group = command.group();
        #[cfg(windows)]
        group.creation_flags(0x0800_0000); // CREATE_NO_WINDOW for desktop capture helpers.
        let mut child = group
            .spawn()
            .map_err(|e| Error::io(program, e))?;
        let stdout = child.inner().stdout.take().expect("piped stdout");
        let registered = self.source_for_run(id, program, old);
        let key = match registered {
            Ok(k) => k,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        let c = self.control(key);
        *c.child.lock().unwrap() = Some(child);
        let h = self.shared().clone();
        let worker = c.clone();
        let start = h.clone().spawn("logbat-command", move || {
            let result = (|| {
                let mut stdout = stdout;
                let size = h.pool.limits().batch.min(8192);
                let mut buf = worker.buffer(&h, size)?;
                loop {
                    worker.checkpoint(&h, id)?;
                    match stdout.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            worker.send_recorded(&h, id, Some((&mut buf, n)), recorder.as_mut())?
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(Error::io("<stdout>", e)),
                    }
                }
                worker.send_recorded(&h, id, None, recorder.as_mut())?;
                loop {
                    let stopping = worker.checkpoint(&h, id)?;
                    let status = worker
                        .child
                        .lock()
                        .unwrap()
                        .as_mut()
                        .unwrap()
                        .try_wait()
                        .map_err(|e| Error::io("<child>", e))?;
                    if let Some(status) = status {
                        return Ok(if stopping {
                            SourceState::Stopped
                        } else {
                            SourceState::Exited(status.code())
                        });
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            })();
            if let Some(mut child) = worker.child.lock().unwrap().take() {
                if result.is_err() {
                    let _ = child.kill();
                }
                let _ = child.wait();
            }
            worker.finish(result);
        });
        if let Err(e) = start {
            c.signal_stop();
            if let Some(mut child) = c.child.lock().unwrap().take() {
                let _ = child.wait();
            }
            return Err(e);
        }
        Ok(SourceHandle {
            session: id,
            control: c,
            capture_directory: directory.map(tempfile::TempDir::keep),
        })
    }
}
fn follow(
    host: &Shared,
    id: u64,
    c: &Control,
    path: PathBuf,
    mut handle: Handle,
    history: TruncatedHistory,
) -> Result<SourceState> {
    let size = host.pool.limits().batch.min(64 << 10);
    let mut buf = c.buffer(host, size)?;
    const WITNESS: usize = 64;
    let mut suffix = Vec::with_capacity(WITNESS);
    {
        let v = host.current(id)?;
        let raw = &v.source(c.status().source)?.raw;
        raw.visit(
            raw.end.saturating_sub(WITNESS as u64).max(raw.base),
            raw.end,
            |b| {
                suffix.extend_from_slice(b);
                Ok(())
            },
        )?;
    }
    let mut observed_time = None;
    loop {
        let stopping = c.checkpoint(host, id)?;
        let request = c.inner.lock().unwrap().requested;
        let next = match File::open(&path).and_then(Handle::from_file) {
            Ok(h) => Some(h),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::io(&path, e)),
        };
        let rotated = next.as_ref().is_some_and(|n| n != &handle);
        let metadata = handle
            .as_file()
            .metadata()
            .map_err(|e| Error::io(&path, e))?;
        let end = metadata.len();
        let modified = metadata.modified().ok();
        let status = c.status();
        let mut boundary = if end < status.cursor {
            Some(FileChange::Truncated)
        } else {
            None
        };
        // Some filesystems keep the file ID when a name is deleted and quickly
        // recreated. A confirmed suffix distinguishes that case from a true append.
        if boundary.is_none()
            && !rotated
            && !suffix.is_empty()
            && (end != status.cursor || observed_time != modified)
        {
            let file = handle.as_file_mut();
            let mut witness = [0; WITNESS];
            file.seek(SeekFrom::Start(status.cursor - suffix.len() as u64))
                .map_err(|e| Error::io(&path, e))?;
            match file.read_exact(&mut witness[..suffix.len()]) {
                Ok(()) if witness[..suffix.len()] != suffix[..] => {
                    boundary = Some(FileChange::RewrittenPrefix {
                        confirmed: status.cursor,
                    })
                }
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    boundary = Some(FileChange::Truncated)
                }
                Err(e) => return Err(Error::io(&path, e)),
            }
        }
        observed_time = modified;
        if let Some(reason) = boundary {
            let discard =
                reason == FileChange::Truncated && !rotated && history == TruncatedHistory::Discard;
            let key = host.restart(id, status.source, discard)?;
            c.new_generation(key, reason);
            suffix.clear();
            if let Some(next) = next {
                handle = next;
            }
            handle
                .as_file_mut()
                .seek(SeekFrom::Start(0))
                .map_err(|e| Error::io(&path, e))?;
            continue;
        }
        let mut pos = status.cursor;
        while pos < end {
            c.checkpoint(host, id)?;
            let n = (end - pos).min(size as u64) as usize;
            if let Err(e) = handle.as_file_mut().read_exact(&mut buf[..n]) {
                if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    return Err(Error::SourceChanged { path, offset: pos });
                }
                return Err(Error::io(&path, e));
            }
            c.send(host, id, Some((&mut buf, n)))?;
            let keep = WITNESS.saturating_sub(n);
            if suffix.len() > keep {
                suffix.drain(..suffix.len() - keep);
            }
            suffix.extend_from_slice(&buf[n.saturating_sub(WITNESS)..n]);
            pos += n as u64;
        }
        if stopping {
            c.send(host, id, None)?;
            return Ok(SourceState::Stopped);
        }
        if rotated {
            let key = host.restart(id, status.source, false)?;
            c.new_generation(key, FileChange::Rotated);
            suffix.clear();
            handle = next.unwrap();
            continue;
        }
        let mut g = c.inner.lock().unwrap();
        g.polled = request;
        c.cv.notify_all();
        if !g.stop && g.requested == request {
            drop(c.cv.wait_timeout(g, Duration::from_millis(15)).unwrap());
        }
    }
}
