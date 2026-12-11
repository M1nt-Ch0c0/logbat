//! Synchronous adapter for the original Session interface.
use super::*;
use crate::{LogFormat, Row, Trigger, ViewFilter};
use same_file::Handle;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

fn message(e: Error) -> String {
    e.to_string()
}

pub struct Session {
    backend: Backend,
    columns: Vec<String>,
    cursor: Option<RowId>,
    follow: Option<SourceHandle>,
    command: Option<SourceHandle>,
    triggers: Vec<Trigger>,
    rule_ids: BTreeMap<String, u64>,
    seen_jobs: usize,
    request: u64,
    observed_data: u64,
    last_error: Option<Error>,
}
impl Session {
    pub fn try_new(format: LogFormat) -> Result<Self> {
        let options = Options {
            settings: Settings {
                format: format.named(),
                ..Default::default()
            },
            ..Default::default()
        };
        Ok(Self {
            backend: Backend::new(options)?,
            columns: format.columns,
            cursor: None,
            follow: None,
            command: None,
            triggers: vec![],
            rule_ids: BTreeMap::new(),
            seen_jobs: 0,
            request: 0,
            observed_data: 0,
            last_error: None,
        })
    }
    pub fn new(format: LogFormat) -> Self {
        Self::try_new(format).expect("initialize log session")
    }
    pub fn backend(&self) -> &Backend {
        &self.backend
    }
    /// Failure of an infallible legacy setter. Typed setters on Backend return errors directly.
    pub fn last_error(&self) -> Option<&Error> {
        self.last_error.as_ref()
    }
    fn revision(&self) -> Revision {
        self.backend.status().revision
    }
    fn next_request(&mut self) -> u64 {
        self.request += 1;
        self.request
    }
    fn snapshot(&self) -> Result<Snapshot> {
        self.backend.current_snapshot()
    }
    pub fn set_format(&mut self, format: LogFormat) {
        let req = self.next_request();
        let r = self
            .backend
            .set_format(self.revision().session, req, format.named());
        if r.is_ok() {
            self.columns = format.columns;
            self.cursor = None;
        }
        self.last_error = r.err();
    }
    pub fn columns(&self) -> &[String] {
        &self.columns
    }
    pub fn open_file(&mut self, path: &Path) -> std::result::Result<(), String> {
        self.open_files(&[path.into()])
    }
    pub fn open_files(&mut self, paths: &[PathBuf]) -> std::result::Result<(), String> {
        let mut last = None;
        let job = self
            .backend
            .open_files_impl(paths, None, true, &mut last)
            .map_err(message)?;
        let rev = job.wait().map_err(message)?;
        self.observed_data = rev.data;
        self.follow = None;
        self.command = None;
        self.cursor = None;
        if let Some((file, key)) = last {
            let path = paths.last().unwrap();
            let handle = Handle::from_file(file).map_err(|e| e.to_string())?;
            self.follow = Some(
                self.backend
                    .follow_handle(
                        rev.session,
                        path.clone(),
                        handle,
                        key,
                        super::live::TruncatedHistory::Discard,
                    )
                    .map_err(message)?,
            );
        }
        Ok(())
    }
    pub fn append_file(&mut self, path: &Path) -> std::result::Result<(), String> {
        self.backend
            .append_file(self.revision().session, path)
            .map(|_| ())
            .map_err(message)
    }
    pub fn poll(&mut self) -> std::result::Result<u64, String> {
        if let Some(f) = &self.follow {
            f.refresh_file().map_err(message)?;
        }
        if let Some(c) = &self.command {
            if let SourceState::Failed(e) | SourceState::Blocked(e) = c.status().state {
                return Err(message(e));
            }
        }
        let status = self.backend.status();
        self.observed_data = status.revision.data;
        Ok(status.rows)
    }
    pub fn wait_growth(&mut self, timeout: Duration) -> std::result::Result<bool, String> {
        let start = Instant::now();
        let baseline = self.observed_data;
        self.poll()?;
        let mut status = self.backend.status();
        loop {
            if status.revision.data != baseline {
                self.observed_data = status.revision.data;
                return Ok(true);
            }
            let left = timeout.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Ok(false);
            }
            match self.backend.wait_change(status.notification, left) {
                Change::Timeout => return Ok(false),
                Change::Changed(s) => status = s,
            }
        }
    }
    pub fn set_scrollback(&mut self, lines: Option<usize>, dir: Option<PathBuf>) {
        self.last_error = self
            .backend
            .set_scrollback(self.revision().session, lines.map(|n| n as u64), dir)
            .err();
    }
    pub fn set_filter(&mut self, v: ViewFilter) {
        let min_level = match v.min_level {
            None => None,
            Some(n @ 1..=6) => Some(b"VDIWEF"[n as usize - 1]),
            Some(_) => {
                self.last_error = Some(Error::invalid("legacy minimum severity must be 1..6"));
                return;
            }
        };
        let req = self.next_request();
        let view = ViewSpec {
            show: v.show,
            hide: v.hide,
            case_insensitive: v.case_insensitive,
            columns: v.columns,
            packages: v.packages,
            min_level,
        };
        self.last_error = self
            .backend
            .set_view(self.revision().session, req, view)
            .err();
        if self.last_error.is_none() {
            self.cursor = None;
        }
    }
    pub fn save_preset(&mut self, name: impl Into<String>) {
        self.last_error = self
            .backend
            .save_preset(self.revision(), &name.into())
            .err();
    }
    pub fn load_preset(&mut self, name: &str) -> std::result::Result<(), String> {
        let req = self.next_request();
        self.backend
            .load_preset(self.revision().session, req, name)
            .map_err(message)?;
        self.cursor = None;
        Ok(())
    }
    pub fn save_view_file(&self, path: &Path) -> std::result::Result<(), String> {
        self.backend
            .save_view(self.revision(), path)
            .map_err(message)
    }
    pub fn load_view_file(&mut self, path: &Path) -> std::result::Result<(), String> {
        let req = self.next_request();
        self.backend
            .load_view(self.revision().session, req, path)
            .map_err(message)?;
        self.cursor = None;
        self.columns = self
            .snapshot()
            .map_err(message)?
            .settings()
            .format
            .columns
            .clone();
        Ok(())
    }
    pub fn set_processes(&mut self, rows: impl IntoIterator<Item = (u32, String)>) {
        let table = Arc::new(rows.into_iter().collect());
        self.last_error = self
            .backend
            .shared()
            .edit(self.revision().session, |v, _, _| {
                for s in v.sources.edit(&v.pool, 0)?.values_mut() {
                    s.set_processes(Arc::clone(&table), &v.pool)?;
                }
                v.rebuild(None, || Ok(()))?;
                v.rev.view += 1;
                Ok(((), true))
            })
            .err();
    }
    pub fn raw_len(&self) -> u64 {
        self.backend.status().rows
    }
    pub fn kept_len(&self) -> u64 {
        self.backend.status().matches
    }
    fn old_row(s: &Snapshot, r: DisplayRow) -> Result<Row> {
        let raw_line = s
            .version
            .rows
            .rank(r.id.sequence, false)
            .ok_or(Error::Stale)?;
        Ok(Row {
            raw_line,
            columns: r.columns,
            process: r.process,
            highlights: r.raw_hits.into_iter().map(|r| (r.start, r.end)).collect(),
        })
    }
    fn row(&self, index: u64, filtered: bool) -> std::result::Result<Row, String> {
        let s = self.snapshot().map_err(message)?;
        Self::old_row(&s, s.row_at(index, filtered).map_err(message)?).map_err(message)
    }
    pub fn go_to(&self, raw: u64) -> std::result::Result<Row, String> {
        self.row(raw, false)
    }
    pub fn first(&self) -> std::result::Result<Row, String> {
        self.row(0, true)
    }
    pub fn last(&self) -> std::result::Result<Row, String> {
        let s = self.snapshot().map_err(message)?;
        let last = s.len(true).checked_sub(1).ok_or("empty")?;
        Self::old_row(&s, s.row_at(last, true).map_err(message)?).map_err(message)
    }
    pub fn line_text(&self, raw: u64) -> std::result::Result<String, String> {
        let s = self.snapshot().map_err(message)?;
        let id = s.version.rows.id_at(raw, false).ok_or("out of range")?;
        s.line_text(s.version.row_id(id)).map_err(message)
    }
    pub fn toggle_bookmarks(&mut self, lines: &[u64]) {
        self.last_error = self
            .backend
            .shared()
            .edit(self.revision().session, |v, _, _| {
                for &rank in lines {
                    let id = v.rows.id_at(rank, false).ok_or(Error::Stale)?;
                    v.mark(id, !v.rows.marked(id))?;
                }
                v.rev.view += 1;
                Ok(((), true))
            })
            .err();
    }
    pub fn set_bookmarks_only(&mut self, on: bool) {
        let req = self.next_request();
        self.last_error = self
            .backend
            .set_bookmarks_only(self.revision().session, req, on)
            .err();
    }
    pub fn bookmarks(&self) -> impl Iterator<Item = u64> + '_ {
        let marks = self.snapshot().and_then(|s| {
            Ok(s.bookmarks()?
                .into_iter()
                .filter_map(|id| s.version.rows.rank(id.sequence, false))
                .collect::<Vec<_>>())
        });
        marks.unwrap_or_default().into_iter()
    }
    pub fn set_find(&mut self, text: impl Into<String>, case_insensitive: bool) {
        let req = self.next_request();
        self.last_error = self
            .backend
            .set_find(
                self.revision().session,
                req,
                Find {
                    text: text.into(),
                    case_insensitive,
                },
            )
            .err();
        if self.last_error.is_none() {
            self.cursor = None;
        }
    }
    fn find(&mut self, forward: bool) -> Option<Row> {
        let result = (|| {
            let s = self.snapshot()?;
            let found = if forward {
                s.find_next(self.cursor)?
            } else {
                s.find_prev(self.cursor)?
            };
            found
                .map(|r| {
                    self.cursor = Some(r.id);
                    Self::old_row(&s, r)
                })
                .transpose()
        })();
        match result {
            Ok(row) => row,
            Err(e) => {
                self.last_error = Some(e);
                None
            }
        }
    }
    pub fn find_next(&mut self) -> Option<Row> {
        self.find(true)
    }
    pub fn find_prev(&mut self) -> Option<Row> {
        self.find(false)
    }
    fn save(&self, path: &Path, selection: Selection) -> std::result::Result<(), String> {
        self.backend
            .start_export(self.revision(), selection, path)
            .and_then(|j| j.wait())
            .map_err(message)
    }
    pub fn save_full(&self, path: &Path) -> std::result::Result<(), String> {
        self.save(path, Selection::All)
    }
    pub fn save_filtered(&self, path: &Path) -> std::result::Result<(), String> {
        self.save(path, Selection::Filtered)
    }
    pub fn list_adb_devices() -> std::result::Result<Vec<String>, String> {
        Backend::list_adb_devices().map_err(message)
    }
    pub fn start_command(
        &mut self,
        program: &str,
        args: &[String],
    ) -> std::result::Result<(), String> {
        self.stop_command()?;
        self.command = Some(
            self.backend
                .start_command(self.revision().session, program, args)
                .map_err(message)?,
        );
        Ok(())
    }
    pub fn stop_command(&mut self) -> std::result::Result<(), String> {
        if let Some(c) = self.command.take() {
            if let SourceState::Failed(e) = c.stop().state {
                return Err(message(e));
            }
        }
        Ok(())
    }
    pub fn add_trigger(
        &mut self,
        name: impl Into<String>,
        pattern: impl Into<String>,
        command: impl Into<String>,
    ) {
        let (name, pattern, command) = (name.into(), pattern.into(), command.into());
        if self.rule_ids.contains_key(&name) {
            self.last_error = Some(Error::invalid("duplicate trigger name"));
            return;
        }
        match self.backend.add_rule(
            self.revision().session,
            &name,
            &pattern,
            Action::Shell(command.clone()),
        ) {
            Ok(id) => {
                self.rule_ids.insert(name.clone(), id);
                self.triggers.push(Trigger {
                    name,
                    pattern,
                    command,
                    running: false,
                });
            }
            Err(e) => self.last_error = Some(e),
        }
    }
    fn enable(&mut self, name: &str, on: bool) -> std::result::Result<(), String> {
        let id = self.rule_ids.get(name).ok_or("unknown trigger")?;
        self.backend
            .enable_rule(self.revision().session, *id, on)
            .map_err(message)?;
        self.triggers
            .iter_mut()
            .find(|r| r.name == name)
            .unwrap()
            .running = on;
        Ok(())
    }
    pub fn start_trigger(&mut self, name: &str) -> std::result::Result<(), String> {
        self.enable(name, true)
    }
    pub fn stop_trigger(&mut self, name: &str) -> std::result::Result<(), String> {
        self.enable(name, false)
    }
    pub fn delete_trigger(&mut self, name: &str) -> std::result::Result<(), String> {
        let id = self.rule_ids.get(name).ok_or("unknown trigger")?;
        self.backend
            .delete_rule(self.revision().session, *id)
            .map_err(message)?;
        self.rule_ids.remove(name);
        self.triggers.retain(|r| r.name != name);
        Ok(())
    }
    pub fn triggers(&self) -> &[Trigger] {
        &self.triggers
    }
    pub fn poll_triggers(&mut self) -> std::result::Result<usize, String> {
        let h = self.backend.shared();
        let s = h.lock();
        let end = s.jobs.len();
        self.seen_jobs = self.seen_jobs.min(end);
        let state = h
            .changed
            .wait_while(s, |s| {
                !h.is_closed()
                    && s.jobs[self.seen_jobs..end]
                        .iter()
                        .any(|j| matches!(j.state, JobState::Queued | JobState::Running))
            })
            .unwrap();
        let jobs = &state.jobs[self.seen_jobs..end];
        self.seen_jobs = end;
        if let Some(reason) = jobs.iter().find_map(|j| {
            if let JobState::Failed(s) = &j.state {
                Some(s.clone())
            } else {
                None
            }
        }) {
            return Err(reason);
        }
        Ok(jobs.len())
    }
}
impl Backend {
    pub fn append_file(&self, id: u64, path: impl AsRef<Path>) -> Result<SourceKey> {
        let path = path.as_ref();
        let mut f = File::open(path).map_err(|e| Error::io(path, e))?;
        let meta = f.metadata().map_err(|e| Error::io(path, e))?;
        if !meta.is_file() {
            return Err(Error::invalid("append_file needs a regular file"));
        }
        self.shared().edit(id, |v, jobs, split| {
            let k = v.add_source(&path.to_string_lossy())?;
            let size = v.pool.limits().batch.min(64 << 10);
            let _work = v.pool.reserve(storage::Class::Working, size as u64)?;
            let mut buf = vec![0; size];
            let mut pos = 0;
            let mut seq = 1;
            while pos < meta.len() {
                self.shared().check()?;
                let n = (meta.len() - pos).min(size as u64) as usize;
                f.read_exact(&mut buf[..n]).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        Error::SourceChanged {
                            path: path.into(),
                            offset: pos,
                        }
                    } else {
                        Error::io(path, e)
                    }
                })?;
                v.apply(
                    k,
                    seq,
                    Batch::Data {
                        offset: pos,
                        bytes: &buf[..n],
                    },
                    jobs,
                    split,
                )?;
                seq += 1;
                pos += n as u64;
            }
            v.apply(k, seq, Batch::Finish, jobs, split)?;
            Ok((k, true))
        })
    }
}
