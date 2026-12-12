//! Versioned, embeddable log sessions. All positions passed to page are filtered,
//! zero-based ranks. A RowId stays valid across edits to its unfinished line.
mod archive;
mod capture;
pub mod compat;
mod custom_format;
pub use custom_format::CustomFormat;
mod index;
mod jobs;
mod lognote_recent;
pub use lognote_recent::{lognote_recent_entries, parse_lognote_filter, RecentEntry};
mod live;
mod open;
mod settings;
mod storage;
mod types;
mod version;
mod view_file;

pub use archive::{collect_archives, retain_archive};
pub use capture::CaptureOptions;
pub use jobs::{Action, JobInfo, JobState, Rule, TriggerMode};
pub use live::{FileChange, PendingBatch, SourceHandle, SourceState, SourceStatus};
pub use logbat_format::{FormatSpec, Split};
pub use logbat_view::ViewSpec;
pub use open::{ExportJob, OpenJob};
pub use storage::{Limits, Storage, Usage};
pub use types::*;
pub use version::field_rule::{FieldRule, ReadField};
pub use version::{
    reading::{ReadContent, ReadPane, ReadScope},
    Snapshot,
};
pub use view_file::{Bookmark, LegacyFormat, LoadReport};

use jobs::Queued;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Condvar, Mutex, MutexGuard, Weak,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use storage::Pool;
use version::{Plan, SplitBatch, Version};

static IDS: AtomicU64 = AtomicU64::new(1);
fn next_id() -> Result<u64> {
    IDS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Error::Overflow)
}

struct State {
    current: Arc<Version>,
    notice: u64,
    task: TaskState,
    open: u64,
    last_saved: Option<(Revision, ArchiveRef)>,
    preview: Option<(Arc<Version>, Progress)>,
    pending: VecDeque<(usize, Queued)>,
    jobs: Vec<JobInfo>,
    job_storage: Vec<storage::Charge>,
    presets: BTreeMap<String, (ViewSpec, Vec<FieldRule>, storage::Charge)>,
    longest_pause: Duration,
    waiting_for_query: usize,
    rebuilds: BTreeMap<u64, (u64, u64)>,
    sources: Vec<Weak<live::Control>>,
}
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    writer: Mutex<()>,
    closed: AtomicBool,
    workers: Mutex<Vec<JoinHandle<()>>>,
    pool: Arc<Pool>,
}
struct Owner(Arc<Shared>);
impl Drop for Owner {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// A cloneable controller. Dropping the last controller stops and joins its workers.
#[derive(Clone)]
pub struct Backend {
    owner: Arc<Owner>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
    fn check(&self) -> Result<()> {
        if self.is_closed() {
            Err(Error::Closed)
        } else {
            Ok(())
        }
    }
    fn notify(&self, s: &mut State) {
        s.notice = s.notice.saturating_add(1);
        self.changed.notify_all();
    }
    fn spawn(&self, name: &str, f: impl FnOnce() + Send + 'static) -> Result<()> {
        let mut workers = self.workers.lock().unwrap();
        self.check()?;
        workers.retain(|h| !h.is_finished());
        workers.push(
            std::thread::Builder::new()
                .name(name.into())
                .spawn(f)
                .map_err(|e| Error::io("<worker>", e))?,
        );
        Ok(())
    }
    fn close(&self) {
        {
            let mut s = self.lock();
            if !self.closed.swap(true, Ordering::AcqRel) {
                s.task = TaskState::Closed;
                s.preview = None;
                while let Some((i, _)) = s.pending.pop_front() {
                    s.jobs[i].state = JobState::Failed("session closed before execution".into());
                }
                for c in s.sources.iter().filter_map(Weak::upgrade) {
                    c.signal_stop();
                }
                self.notify(&mut s);
            }
        }
        let workers = std::mem::take(&mut *self.workers.lock().unwrap());
        for h in workers {
            let _ = h.join();
        }
        let mut state = self.lock();
        let v = Arc::make_mut(&mut state.current);
        v.rows = Default::default();
        v.sources = Default::default();
        v.rules = Default::default();
        v.lease = None;
        v.unresolved = Default::default();
        v.requests.clear();
        state.presets.clear();
    }
    fn status(s: &State) -> Status {
        Status {
            revision: s.current.rev,
            notification: s.notice,
            rows: s.current.rows.len(false),
            matches: s.current.rows.len(true),
            task: s.task.clone(),
            longest_input_pause: s.longest_pause,
        }
    }
    fn current(&self, id: u64) -> Result<Arc<Version>> {
        self.check()?;
        let s = self.lock();
        if s.current.rev.session != id {
            return Err(Error::Stale);
        }
        Ok(s.current.clone())
    }
    fn read(&self, revision: Revision) -> Result<Arc<Version>> {
        let v = self.current(revision.session)?;
        if v.rev != revision {
            return Err(Error::Stale);
        }
        Ok(v)
    }
    fn install(
        &self,
        s: &mut State,
        v: Version,
        jobs: Vec<Queued>,
        split: SplitBatch,
    ) -> Result<()> {
        self.check()?;
        let max = v.pool.limits().pending_jobs;
        if jobs.len().saturating_add(s.pending.len()) > max {
            return Err(Error::limit(
                "pending_jobs",
                (jobs.len() + s.pending.len()) as u64,
                max as u64,
            ));
        }
        let records = jobs
            .iter()
            .map(|_| {
                v.pool.reserve(
                    storage::Class::Directory,
                    (size_of::<JobInfo>() + size_of::<storage::Charge>()) as u64,
                )
            })
            .collect::<Result<Vec<_>>>()?;
        split.publish()?;
        s.job_storage.extend(records);
        if s.current.rev.session != v.rev.session {
            for control in s.sources.drain(..).filter_map(|weak| weak.upgrade()) {
                control.signal_stop();
            }
        }
        s.current = Arc::new(v);
        for job in jobs {
            let index = s.jobs.len();
            s.jobs.push(job.info.clone());
            s.pending.push_back((index, job));
        }
        self.notify(s);
        Ok(())
    }
    fn edit<T>(
        &self,
        id: u64,
        f: impl FnOnce(&mut Version, &mut Vec<Queued>, &mut SplitBatch) -> Result<(T, bool)>,
    ) -> Result<T> {
        let started = Instant::now();
        let _writer = self.writer.lock().unwrap();
        let elapsed = started.elapsed();
        let current = self.current(id)?;
        let mut v = (*current).clone();
        let mut jobs = Vec::new();
        let mut split = SplitBatch::default();
        let (out, dirty) = f(&mut v, &mut jobs, &mut split)?;
        if dirty {
            let mut s = self.lock();
            s.longest_pause = s.longest_pause.max(elapsed);
            self.install(&mut s, v, jobs, split)?;
        }
        Ok(out)
    }
    fn batch(&self, id: u64, key: SourceKey, seq: u64, batch: Batch<'_>) -> Result<Ack> {
        // Serialize admission with registering a rebuild. Release the writer before
        // sleeping so the rebuilder can always finish, even with a zero delta limit.
        let bytes = match batch {
            Batch::Data { bytes, .. } => bytes.len() as u64 + 64,
            Batch::Finish => 64,
        };
        let start = Instant::now();
        loop {
            let writer = self.writer.lock().unwrap();
            self.check()?;
            let mut s = self.lock();
            if s.current.rev.session != id {
                return Err(Error::Stale);
            }
            let source = s.current.source(key)?;
            if seq > 0 && seq <= source.seq {
                return Ok(Ack { source: key, seq });
            }
            if seq != source.seq.checked_add(1).ok_or(Error::Overflow)?
                || matches!(batch,Batch::Data{offset,..} if offset!=source.raw.end)
            {
                return Err(Error::Sequence {
                    source: key,
                    expected: source.seq + 1,
                    cursor: source.raw.end,
                });
            }
            let full = |s: &State| {
                s.rebuilds.values().any(|(session, delta)| {
                    *session == id
                        && delta.saturating_add(bytes) > self.pool.limits().catch_up_bytes
                })
            };
            if full(&s) {
                s.waiting_for_query += 1;
                self.notify(&mut s);
                drop(writer);
                let mut state = self
                    .changed
                    .wait_while(s, |s| {
                        !self.is_closed() && s.current.rev.session == id && full(s)
                    })
                    .unwrap();
                state.waiting_for_query -= 1;
                continue;
            }
            let mut v = (*s.current).clone();
            s.longest_pause = s.longest_pause.max(start.elapsed());
            drop(s);
            let mut jobs = Vec::new();
            let mut split = SplitBatch::default();
            v.apply(key, seq, batch, &mut jobs, &mut split)?;
            let mut s = self.lock();
            self.install(&mut s, v, jobs, split)?;
            for (session, delta) in s.rebuilds.values_mut() {
                if *session == id {
                    *delta = delta.saturating_add(bytes);
                }
            }
            return Ok(Ack { source: key, seq });
        }
    }
    fn restart(&self, id: u64, key: SourceKey, truncate: bool) -> Result<SourceKey> {
        self.edit(id, |v, jobs, split| {
            let old = v.source(key)?;
            if v.sources
                .keys()
                .any(|k| k.id == key.id && k.generation > key.generation)
            {
                return Err(Error::Stale);
            }
            let name = old.name.clone();
            if truncate {
                v.truncate(key)?;
            } else if !old.ended {
                v.apply(
                    key,
                    old.seq.checked_add(1).ok_or(Error::Overflow)?,
                    Batch::Finish,
                    jobs,
                    split,
                )?;
            }
            let next = SourceKey {
                id: key.id,
                generation: key.generation.checked_add(1).ok_or(Error::Overflow)?,
            };
            v.sources
                .edit(&v.pool, 1)?
                .insert(next, version::Source::new(&name, &v.pool)?);
            v.rev.data += 1;
            Ok((next, true))
        })
    }
}
impl Backend {
    pub fn new(options: Options) -> Result<Self> {
        let pool = Pool::new(options.storage.clone(), options.limits.clone())?;
        let current = Arc::new(Version::empty(next_id()?, &options, pool.clone())?);
        let host = Arc::new(Shared {
            state: Mutex::new(State {
                current,
                notice: 1,
                task: TaskState::Idle,
                open: 0,
                last_saved: None,
                preview: None,
                pending: VecDeque::new(),
                jobs: Vec::new(),
                job_storage: Vec::new(),
                presets: BTreeMap::new(),
                longest_pause: Duration::ZERO,
                waiting_for_query: 0,
                rebuilds: BTreeMap::new(),
                sources: Vec::new(),
            }),
            changed: Condvar::new(),
            writer: Mutex::new(()),
            closed: AtomicBool::new(false),
            workers: Mutex::new(Vec::new()),
            pool,
        });
        let worker = host.clone();
        host.spawn("logbat-triggers", move || jobs::worker(worker))?;
        Ok(Self {
            owner: Arc::new(Owner(host)),
        })
    }
    fn shared(&self) -> &Arc<Shared> {
        &self.owner.0
    }
    pub fn close(&self) {
        self.shared().close();
    }
    pub fn status(&self) -> Status {
        Shared::status(&self.shared().lock())
    }
    pub fn wait_change(&self, after: u64, timeout: Duration) -> Change {
        let host = self.shared();
        let (s, _) = host
            .changed
            .wait_timeout_while(host.lock(), timeout, |s| {
                s.notice <= after && !host.is_closed()
            })
            .unwrap();
        if s.notice > after || host.is_closed() {
            Change::Changed(Shared::status(&s))
        } else {
            Change::Timeout
        }
    }
    pub fn limits(&self) -> Limits {
        self.shared().pool.limits()
    }
    pub fn usage(&self) -> Usage {
        let host = self.shared();
        let mut usage = host.pool.usage();
        let state = host.lock();
        usage.waiting_for_query = state.waiting_for_query;
        usage.queued_jobs = state.pending.len();
        for c in state.sources.iter().filter_map(Weak::upgrade) {
            let status = c.status();
            usage.pending_input_bytes += status.pending_bytes as u64;
            if matches!(status.state, SourceState::Paused | SourceState::Blocked(_)) {
                usage.paused.push(status);
            }
        }
        usage
    }
    pub fn set_limits(&self, limits: Limits) -> Result<()> {
        let h = self.shared();
        h.check()?;
        h.pool.set_limits(limits)?;
        h.notify(&mut h.lock());
        Ok(())
    }
    /// Pin the current version without racing a live writer between status and snapshot.
    pub fn current_snapshot(&self) -> Result<Snapshot> {
        let host = self.shared();
        host.check()?;
        let version = host.lock().current.clone();
        Ok(Snapshot {
            version,
            _pin: host.pool.pin()?,
        })
    }
    pub fn snapshot(&self, r: Revision) -> Result<Snapshot> {
        let host = self.shared();
        let version = host.read(r)?;
        Ok(Snapshot {
            version,
            _pin: host.pool.pin()?,
        })
    }
    pub fn page(&self, r: Revision, start: u64, limits: PageLimits) -> Result<PageResult> {
        self.shared().read(r)?.page(start, limits)
    }
    pub fn locate(&self, row: RowId) -> Result<Location> {
        let v = self.shared().current(row.session)?;
        Snapshot {
            version: v,
            _pin: self.shared().pool.pin()?,
        }
        .locate(row)
    }
    pub fn find_next(&self, r: Revision, after: Option<RowId>) -> Result<Option<DisplayRow>> {
        self.snapshot(r)?.find_next(after)
    }
    pub fn find_prev(&self, r: Revision, before: Option<RowId>) -> Result<Option<DisplayRow>> {
        self.snapshot(r)?.find_prev(before)
    }
    pub fn set_bookmark(&self, row: RowId, on: bool) -> Result<Revision> {
        self.set_bookmarks(row.session, &[row.sequence], on)
    }
    /// Set a group of source row IDs in one revision. An invalid row aborts
    /// the entire edit. Consecutive IDs on the same index page share a write.
    pub fn set_bookmarks(&self, id: u64, sequences: &[u64], on: bool) -> Result<Revision> {
        if sequences.is_empty() {
            return Err(Error::invalid("empty bookmark selection"));
        }
        self.shared().edit(id, |v, _, _| {
            let changed = v.mark_many(sequences, on)?;
            if changed {
                v.rev.view += 1;
            }
            Ok((v.rev, changed))
        })
    }
    pub fn set_scrollback(
        &self,
        id: u64,
        lines: Option<u64>,
        dir: Option<PathBuf>,
    ) -> Result<Revision> {
        self.shared().edit(id, |v, _, split| {
            v.scrollback = lines;
            v.split_dir = dir;
            v.trim(split)?;
            v.rev.data += 1;
            Ok((v.rev, true))
        })
    }
    pub fn add_source(&self, id: u64, name: &str) -> Result<SourceKey> {
        self.shared().edit(id, |v, _, _| {
            let k = v.add_source(name)?;
            v.rev.data += 1;
            Ok((k, true))
        })
    }
    pub fn submit(&self, id: u64, key: SourceKey, seq: u64, batch: Batch<'_>) -> Result<Ack> {
        self.shared().batch(id, key, seq, batch)
    }
    pub fn restart_source(&self, id: u64, key: SourceKey, truncate: bool) -> Result<SourceKey> {
        self.shared().restart(id, key, truncate)
    }
    pub fn save_preset(&self, r: Revision, name: &str) -> Result<()> {
        let host = self.shared();
        let v = host.read(r)?;
        let view = &v.plan.settings.view;
        let bytes = v
            .plan
            .rules
            .iter()
            .map(|r| size_of::<FieldRule>() + r.pattern.len())
            .sum::<usize>()
            + view.show.len()
            + view.hide.len()
            + name.len()
            + size_of::<ViewSpec>()
            + view
                .columns
                .iter()
                .map(|(_, s)| s.len() + size_of::<(usize, String)>())
                .sum::<usize>()
            + view
                .packages
                .iter()
                .map(|s| s.len() + size_of::<String>())
                .sum::<usize>();
        let charge = host.pool.reserve(storage::Class::Directory, bytes as u64)?;
        host.lock()
            .presets
            .insert(name.into(), (view.clone(), v.plan.rules.clone(), charge));
        Ok(())
    }
    pub fn load_preset(&self, id: u64, request: u64, name: &str) -> Result<Revision> {
        let (view, rules) = self
            .shared()
            .lock()
            .presets
            .get(name)
            .map(|(view, rules, _)| (view.clone(), rules.clone()))
            .ok_or_else(|| Error::invalid("unknown preset"))?;
        self.set_read_filter(id, request, view, rules)
    }
    pub fn add_rule(&self, id: u64, name: &str, pattern: &str, action: Action) -> Result<u64> {
        self.add_rule_impl(id, name, pattern, action, None)
    }
    /// Install and arm an interactive trigger in a single published revision.
    pub fn add_trigger(
        &self,
        id: u64,
        name: &str,
        pattern: &str,
        action: Action,
        mode: TriggerMode,
    ) -> Result<u64> {
        if name.trim().is_empty() || pattern.is_empty() {
            return Err(Error::invalid("empty trigger name or pattern"));
        }
        self.add_rule_impl(id, name, pattern, action, Some(mode))
    }
    fn add_rule_impl(
        &self,
        id: u64,
        name: &str,
        pattern: &str,
        action: Action,
        mode: Option<TriggerMode>,
    ) -> Result<u64> {
        self.shared().edit(id, |v, _, _| {
            let rule = next_id()?;
            v.rev.view += 1;
            let matcher_budget = if mode.is_some_and(|m| m.regex || !m.case_sensitive) {
                v.pool.limits().regex_bytes
            } else {
                0
            };
            let bytes = size_of::<Rule>()
                + matcher_budget
                + name.len()
                + pattern.len()
                + match &action {
                    Action::Shell(s) => s.len(),
                    Action::Record => 0,
                };
            let budget = Arc::new(v.pool.reserve(storage::Class::Directory, bytes as u64)?);
            let matcher = if let Some(m) = mode.filter(|m| m.regex || !m.case_sensitive) {
                let expression = if m.regex {
                    pattern.to_string()
                } else {
                    regex::escape(pattern)
                };
                Some(Arc::new(
                    regex::RegexBuilder::new(&expression)
                        .case_insensitive(!m.case_sensitive)
                        .size_limit(matcher_budget / 2)
                        .dfa_size_limit(matcher_budget / 2)
                        .build()
                        .map_err(|e| Error::invalid(e.to_string()))?,
                ))
            } else {
                None
            };
            Arc::make_mut(&mut v.rules).insert(
                rule,
                Rule {
                    _allocation: budget,
                    id: rule,
                    version: 0,
                    name: name.into(),
                    pattern: pattern.into(),
                    action,
                    enabled: mode.is_some(),
                    mode,
                    matcher,
                    effective: v.rev,
                },
            );
            Ok((rule, true))
        })
    }
    pub fn enable_rule(&self, id: u64, rule: u64, on: bool) -> Result<Revision> {
        self.shared().edit(id, |v, _, _| {
            let r = Arc::make_mut(&mut v.rules)
                .get_mut(&rule)
                .ok_or_else(|| Error::invalid("unknown rule"))?;
            if r.enabled == on {
                return Ok((v.rev, false));
            }
            v.rev.view += 1;
            r.version += 1;
            r.effective = v.rev;
            r.enabled = on;
            Ok((v.rev, true))
        })
    }
    pub fn delete_rule(&self, id: u64, rule: u64) -> Result<Revision> {
        self.shared().edit(id, |v, _, _| {
            Arc::make_mut(&mut v.rules)
                .remove(&rule)
                .ok_or_else(|| Error::invalid("unknown rule"))?;
            v.rev.view += 1;
            Ok((v.rev, true))
        })
    }
    pub fn rules(&self, id: u64) -> Result<Vec<Rule>> {
        Ok(self.shared().current(id)?.rules.values().cloned().collect())
    }
    pub fn jobs(&self) -> Vec<JobInfo> {
        self.shared().lock().jobs.clone()
    }
    /// Count all jobs but copy only the latest window for an interactive client.
    pub fn latest_jobs(&self, limit: usize) -> (usize, Vec<JobInfo>) {
        let s = self.shared().lock();
        let count = s.jobs.len();
        (count, s.jobs[count.saturating_sub(limit)..].to_vec())
    }
    /// Transfer completed history to the caller and release its session allocation.
    pub fn take_jobs(&self) -> Result<Vec<JobInfo>> {
        let mut s = self.shared().lock();
        if s.jobs
            .iter()
            .any(|j| matches!(j.state, JobState::Running | JobState::Queued))
        {
            return Err(Error::Busy);
        }
        s.job_storage = Vec::new();
        Ok(std::mem::take(&mut s.jobs))
    }
}
fn request_check(v: &mut Version, key: (u8, Option<SourceKey>), request: u64) -> Result<()> {
    if v.requests.get(&key).is_some_and(|old| *old >= request) {
        return Err(Error::Stale);
    }
    v.requests.insert(key, request);
    Ok(())
}
