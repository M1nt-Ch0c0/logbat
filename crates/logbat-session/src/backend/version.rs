pub(super) mod field_rule;
pub(super) mod reading;
use super::index::{Editor, OffsetIndex, Raw, Record, Rows, SLOTS};
use super::storage::{Charge, Class, Pool};
use super::*;
use field_rule::{Condition, Matcher};
use logbat_types::ScanState;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

// Decide once when compiling an immutable view, including empty field rules.
#[derive(PartialEq, Eq)]
enum FilterInput {
    All,
    RawAndLevel,
    Fields,
}

pub(super) struct Plan {
    filter_input: FilterInput,
    pub settings: Settings,
    pub rules: Vec<FieldRule>,
    pub custom: Option<Arc<CustomFormat>>,
    conditions: Vec<Condition>,
    format: logbat_format::Compiled,
    view: logbat_view::CompiledView,
    find: logbat_view::Query,
    _programs: Charge,
    _settings: Charge,
}
impl Plan {
    fn visit_fields(
        &self,
        bytes: &[u8],
        mut emit: impl FnMut(std::ops::Range<usize>),
    ) -> logbat_format::FieldMetadata {
        let named = &self.settings.format;
        let Some(seps) = &named.legacy_separators else {
            return self.format.visit_fields(bytes, emit);
        };
        let Ok(text) = std::str::from_utf8(bytes) else {
            return self.format.visit_fields(bytes, emit);
        };
        let mut meta = logbat_format::FieldMetadata {
            valid_utf8: true,
            level: None,
            pid: None,
        };
        let mut start = 0;
        for i in 0..named.columns.len() {
            let cut = if i + 1 < named.columns.len() {
                seps.iter()
                    .filter_map(|s| text[start..].find(s).map(|at| (start + at, s.len())))
                    .min_by_key(|p| p.0)
            } else {
                None
            };
            let end = cut.map_or(text.len(), |p| p.0);
            let field = &text[start..end];
            let trimmed = field.trim();
            let left = start + (field.len() - field.trim_start().len());
            emit(left..left + trimmed.len());
            if named.spec.level_at == Some(i) {
                meta.level = match trimmed.as_bytes() {
                    [b] if logbat_view::rank(*b).is_some() => Some(*b),
                    _ => None,
                };
            }
            if named.spec.pid_at == Some(i) {
                meta.pid = trimmed.parse().ok();
            }
            start = cut.map_or(text.len(), |(at, n)| at + n);
        }
        meta
    }
    pub fn new(settings: Settings, pool: &Arc<Pool>) -> Result<Arc<Self>> {
        Self::with_rules(settings, &[], pool)
    }
    pub fn with_rules(
        settings: Settings,
        rules: &[FieldRule],
        pool: &Arc<Pool>,
    ) -> Result<Arc<Self>> {
        Self::with_schema(settings, rules, None, pool)
    }
    pub fn message_column(&self) -> usize {
        self.custom
            .as_ref()
            .map_or(self.settings.format.columns.len() - 1, |f| f.message_at)
    }
    pub fn with_schema(
        settings: Settings,
        rules: &[FieldRule],
        custom: Option<Arc<CustomFormat>>,
        pool: &Arc<Pool>,
    ) -> Result<Arc<Self>> {
        settings.format.validate()?;
        if let Some(schema) = &custom {
            if schema.named()? != settings.format {
                return Err(Error::invalid("custom format and saved columns disagree"));
            }
        }
        let message_column = custom
            .as_ref()
            .map_or(settings.format.columns.len() - 1, |f| f.message_at);
        let expr = pool.limits().regex_bytes;
        let spec = &settings.format.spec;
        let (split_size, format_regexes) = match &spec.split {
            Split::Plain => (0, 0),
            Split::Regex { pattern, .. } => (pattern.len(), 1),
            Split::Steps { patterns } => (patterns.iter().map(String::len).sum(), patterns.len()),
        };
        let mut count = format_regexes;
        let mut bytes = size_of::<Self>() + split_size + spec.name.len();
        for s in settings
            .format
            .columns
            .iter()
            .chain(settings.view.packages.iter())
            .chain(settings.format.legacy_separators.iter().flatten())
        {
            bytes = bytes
                .checked_add(s.len() + size_of::<String>())
                .ok_or(Error::Overflow)?;
        }
        for s in [
            &settings.find.text,
            &settings.view.show,
            &settings.view.hide,
        ]
        .into_iter()
        .chain(settings.view.columns.iter().map(|(_, s)| s))
        {
            count += logbat_view::regex_terms(s);
            bytes = bytes
                .checked_add(s.len() * 2 + s.split('|').count() * size_of::<String>())
                .ok_or(Error::Overflow)?;
        }
        if let Some(schema) = &custom {
            bytes = bytes
                .checked_add(size_of::<CustomFormat>())
                .ok_or(Error::Overflow)?;
            for s in std::iter::once(&schema.name)
                .chain(std::iter::once(&schema.delimiter))
                .chain(schema.columns.iter())
                .chain(schema.levels.keys())
            {
                bytes = bytes
                    .checked_add(s.capacity() + size_of::<String>() + size_of::<usize>())
                    .ok_or(Error::Overflow)?;
            }
        }
        for rule in rules {
            count += usize::from(rule.regex && !rule.pattern.is_empty());
            // Folded Unicode patterns expand into at most three characters per input scalar.
            bytes = bytes
                .checked_add(size_of::<FieldRule>() + size_of::<Condition>())
                .and_then(|n| n.checked_add(rule.pattern.len()))
                .ok_or(Error::Overflow)?;
            bytes = bytes
                .checked_add(Matcher::heap_bytes(
                    &rule.pattern,
                    rule.regex,
                    rule.case_sensitive,
                )?)
                .ok_or(Error::Overflow)?;
        }
        let programs = pool.reserve(
            Class::EngineReservation,
            count.checked_mul(expr).ok_or(Error::Overflow)? as u64,
        )?;
        let stored = pool.reserve(Class::Directory, bytes as u64)?;
        let format =
            logbat_format::compile_limited(&settings.format.spec, Some(expr)).map_err(|error| {
                if custom.as_deref().is_some_and(|f| f.delimiter_regex) {
                    Error::invalid(format!("invalid delimiter regex: {error}"))
                } else {
                    Error::invalid(error)
                }
            })?;
        let conditions = rules
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.pattern.is_empty())
            .map(|(i, r)| Condition::compile(i, r, &settings.format, message_column, expr))
            .collect::<Result<Vec<_>>>()?;
        let spec = &settings.view;
        let filter_input = if conditions.is_empty() && *spec == ViewSpec::default() {
            FilterInput::All
        } else if spec.columns.is_empty()
            && spec.packages.is_empty()
            && (spec.min_level.is_none() || custom.is_none())
            && rules
                .iter()
                .all(|r| r.field == ReadField::Raw || r.pattern.is_empty())
        {
            FilterInput::RawAndLevel
        } else {
            FilterInput::Fields
        };
        Ok(Arc::new(Self {
            filter_input,
            conditions,
            rules: rules.to_vec(),
            custom,
            format,
            view: logbat_view::compile_view_limited(&settings.view, Some(expr))
                .map_err(Error::invalid)?,
            find: logbat_view::compile_query_limited(
                &settings.find.text,
                settings.find.case_insensitive,
                Some(expr),
            )
            .map_err(Error::invalid)?,
            settings,
            _programs: programs,
            _settings: stored,
        }))
    }
}
#[derive(Clone)]
pub(super) struct Source {
    pub name: Arc<str>,
    pub raw: Raw,
    pub offsets: OffsetIndex,
    pub seq: u64,
    pub ended: bool,
    pub separator: bool,
    pub tail: Option<(u64, Record)>,
    pub cr: bool,
    pub processes: Arc<HashMap<u32, String>>,
    _allocation: Arc<Charge>,
    process_charge: Option<Arc<Charge>>,
}
impl Source {
    pub fn set_processes(
        &mut self,
        table: Arc<HashMap<u32, String>>,
        pool: &Arc<Pool>,
    ) -> Result<()> {
        if Arc::ptr_eq(&self.processes, &table) {
            return Ok(());
        }
        let bytes = table
            .values()
            .try_fold(
                (table.capacity() * size_of::<(u32, String)>()) as u64,
                |n, s| n.checked_add(s.capacity() as u64),
            )
            .ok_or(Error::Overflow)?;
        self.process_charge = Some(Arc::new(pool.reserve(Class::Directory, bytes)?));
        self.processes = table;
        Ok(())
    }
    pub fn new(name: &str, pool: &Arc<Pool>) -> Result<Self> {
        Ok(Self {
            name: name.into(),
            raw: Raw::default(),
            offsets: OffsetIndex::default(),
            seq: 0,
            ended: false,
            separator: false,
            tail: None,
            cr: false,
            processes: Arc::default(),
            process_charge: None,
            _allocation: Arc::new(pool.reserve(
                Class::Directory,
                (size_of::<Arc<str>>() + name.len()) as u64,
            )?),
        })
    }
}

#[derive(Default, Clone)]
pub(super) struct Sources {
    map: Arc<BTreeMap<SourceKey, Source>>,
    directory: Option<Arc<Charge>>,
}
impl std::ops::Deref for Sources {
    type Target = BTreeMap<SourceKey, Source>;
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}
impl Sources {
    pub fn edit(
        &mut self,
        pool: &Arc<Pool>,
        additional: usize,
    ) -> Result<&mut BTreeMap<SourceKey, Source>> {
        let entry = (size_of::<Source>() + size_of::<SourceKey>() + 3 * size_of::<usize>()) as u64;
        if Arc::strong_count(&self.map) != 1 || self.directory.is_none() {
            let size = (self.map.len() + additional) as u64 * entry;
            self.directory = Some(Arc::new(pool.reserve(Class::Directory, size)?));
        } else if additional > 0 {
            Arc::get_mut(self.directory.as_mut().unwrap())
                .unwrap()
                .grow(additional as u64 * entry)?;
        }
        Ok(Arc::make_mut(&mut self.map))
    }
}
/// One bounded sequential read window, shared by the rows of a single scan.
#[derive(Default)]
pub(super) struct Reader {
    cache: Option<(SourceKey, u64, Vec<u8>, Charge)>,
    backwards: bool,
}
impl Reader {
    pub fn with_line<T>(
        &mut self,
        v: &Version,
        row: Record,
        f: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let limits = v.pool.limits();
        let len = row.end - row.start;
        if len > limits.parse_line {
            return Err(Error::LineLimit {
                source: row.source,
                start: row.start,
                end: row.end,
                limit: limits.parse_line,
            });
        }
        self.with_raw(
            &v.pool,
            row.source,
            &v.source(row.source)?.raw,
            row.start,
            row.end,
            f,
        )
    }
    pub fn with_raw<T>(
        &mut self,
        pool: &Arc<Pool>,
        key: SourceKey,
        raw: &Raw,
        start: u64,
        end: u64,
        f: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let len = end.checked_sub(start).ok_or(Error::Overflow)?;
        if start < raw.base || end > raw.end {
            return Err(Error::MissingRange { start, end });
        }
        if len == 0 {
            return f(&[]);
        }
        if let Some(bytes) = raw.slice(start, end) {
            return f(&bytes);
        }
        if let Some((cached, base, bytes, _)) = &self.cache {
            if key == *cached && start >= *base && end - *base <= bytes.len() as u64 {
                return f(&bytes[(start - base) as usize..(end - base) as usize]);
            }
        }
        self.cache = None;
        // Preload toward the next record. A reverse search otherwise reloads
        // a forward window on every row when the source has spilled to disk.
        let available = if self.backwards {
            end - raw.base
        } else {
            raw.end - start
        };
        let wanted = (pool.limits().read_window as u64).min(available).max(len);
        let (size, charge) = match pool.reserve(Class::Working, wanted) {
            Ok(charge) => (wanted, charge),
            Err(_) if wanted > len => (len, pool.reserve(Class::Working, len)?),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::with_capacity(usize::try_from(size).map_err(|_| Error::Overflow)?);
        let base = if self.backwards { end - size } else { start };
        raw.visit(base, base + size, |b| {
            bytes.extend_from_slice(b);
            Ok(())
        })?;
        let result = f(&bytes[(start - base) as usize..(end - base) as usize]);
        self.cache = Some((key, base, bytes, charge));
        result
    }
}

#[derive(Clone)]
pub(super) struct Version {
    pub rev: Revision,
    pub lineage: String,
    pub archive: Option<ArchiveRef>,
    pub lease: Option<Arc<std::fs::File>>,
    pub pool: Arc<Pool>,
    pub rows: Rows,
    pub sources: Sources,
    pub has_separators: bool,
    pub next_source: u64,
    pub plan: Arc<Plan>,
    pub scrollback: Option<u64>,
    pub split_dir: Option<PathBuf>,
    pub rules: Arc<BTreeMap<u64, Rule>>,
    pub unresolved: Arc<Vec<Bookmark>>,
    pub requests: BTreeMap<(u8, Option<SourceKey>), u64>,
}
pub(super) fn identity() -> Result<String> {
    let mut b = [0; 16];
    getrandom::fill(&mut b).map_err(|e| Error::invalid(e.to_string()))?;
    Ok(b.iter().map(|v| format!("{v:02x}")).collect())
}
impl Version {
    pub fn empty(id: u64, options: &Options, pool: Arc<Pool>) -> Result<Self> {
        let plan = Plan::new(options.settings.clone(), &pool)?;
        Self::empty_with_plan(id, options, pool, plan)
    }
    pub fn empty_with_plan(
        id: u64,
        options: &Options,
        pool: Arc<Pool>,
        plan: Arc<Plan>,
    ) -> Result<Self> {
        Ok(Self {
            rev: Revision {
                session: id,
                data: 0,
                view: 0,
            },
            lineage: identity()?,
            archive: None,
            lease: None,
            pool,
            rows: Rows::default(),
            sources: Sources::default(),
            has_separators: false,
            next_source: 1,
            plan,
            scrollback: options.scrollback,
            split_dir: options.split_dir.clone(),
            rules: Arc::default(),
            unresolved: Arc::default(),
            requests: BTreeMap::new(),
        })
    }
    pub fn source(&self, key: SourceKey) -> Result<&Source> {
        self.sources.get(&key).ok_or(Error::Stale)
    }
    pub fn add_source(&mut self, name: &str) -> Result<SourceKey> {
        let key = SourceKey {
            id: self.next_source,
            generation: 1,
        };
        self.next_source = self.next_source.checked_add(1).ok_or(Error::Overflow)?;
        self.sources
            .edit(&self.pool, 1)?
            .insert(key, Source::new(name, &self.pool)?);
        Ok(key)
    }
    pub fn row_id(&self, id: u64) -> RowId {
        RowId {
            session: self.rev.session,
            sequence: id,
        }
    }
    pub fn read_line<T>(&self, row: Record, f: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
        Reader::default().with_line(self, row, f)
    }
    pub(super) fn is_separator(&self, key: SourceKey) -> bool {
        self.has_separators && self.sources.get(&key).is_some_and(|s| s.separator)
    }
    fn visit_row_fields(
        &self,
        row: Record,
        bytes: &[u8],
        mut emit: impl FnMut(std::ops::Range<usize>),
    ) -> logbat_format::FieldMetadata {
        if self.is_separator(row.source) {
            for i in 0..self.plan.settings.format.columns.len() {
                emit(if i == self.plan.message_column() {
                    0..bytes.len()
                } else {
                    0..0
                });
            }
            return logbat_format::FieldMetadata {
                level: Some(b'E'),
                pid: None,
                valid_utf8: true,
            };
        }
        self.plan.visit_fields(bytes, emit)
    }
    fn keeps_bytes(&self, row: Record, bytes: &[u8]) -> Result<bool> {
        let spec = &self.plan.settings.view;
        // Raw conditions do not need field offsets. Level-only views need
        // metadata, except for custom mappings that inspect the level text.
        if self.plan.filter_input == FilterInput::RawAndLevel {
            if !self
                .plan
                .conditions
                .iter()
                .all(|r| r.accepts(&self.plan, bytes, &[]))
            {
                return Ok(false);
            }
            let level = spec
                .min_level
                .and_then(|_| self.visit_row_fields(row, bytes, |_| {}).level);
            return Ok(logbat_view::keeps_fields(
                &self.plan.view,
                bytes,
                |_| None,
                level,
                None,
            ));
        }
        let field_capacity = self.plan.settings.format.columns.len() + 1;
        let mut scratch = self.pool.reserve(
            Class::Working,
            (field_capacity * size_of::<std::ops::Range<usize>>()) as u64,
        )?;
        let mut fields = Vec::with_capacity(field_capacity);
        let mut meta = self.visit_row_fields(row, bytes, |r| fields.push(r));
        if let Some(custom) = &self.plan.custom {
            if fields.len() != custom.columns.len() {
                meta.level = None;
                meta.pid = None
            } else if let Some(text) = custom
                .level_at
                .and_then(|i| std::str::from_utf8(&bytes[fields[i].clone()]).ok())
            {
                if let Some(rank) = custom.levels.get(text) {
                    meta.level = Some(*rank);
                }
            }
        }
        if !self
            .plan
            .conditions
            .iter()
            .all(|r| r.accepts(&self.plan, bytes, &fields))
        {
            return Ok(false);
        }
        if !meta.valid_utf8 && !spec.columns.is_empty() {
            scratch.grow(bytes.len() as u64 * 3)?;
        }
        let invalid =
            (!meta.valid_utf8 && !spec.columns.is_empty()).then(|| String::from_utf8_lossy(bytes));
        let process = meta
            .pid
            .and_then(|p| self.sources[&row.source].processes.get(&p));
        Ok(logbat_view::keeps_fields(
            &self.plan.view,
            bytes,
            |i| {
                fields
                    .get(i)
                    .map(|r| invalid.as_ref().map_or(&bytes[r.clone()], |s| s.as_bytes()))
            },
            meta.level,
            process.map(String::as_str),
        ))
    }
    pub(super) fn keeps(
        &self,
        row: Record,
        marked: bool,
        batch: Option<(u64, &[u8])>,
    ) -> Result<bool> {
        self.keeps_with(row, marked, batch, &mut Reader::default())
    }
    fn keeps_with(
        &self,
        row: Record,
        marked: bool,
        batch: Option<(u64, &[u8])>,
        reader: &mut Reader,
    ) -> Result<bool> {
        if self.plan.settings.bookmarks_only && !marked {
            return Ok(false);
        }
        if self.plan.filter_input == FilterInput::All {
            return Ok(true);
        }
        if let Some((start, bytes)) = batch {
            if row.start >= start {
                // Reader::with_line enforces this limit on the non-batch path.
                let limit = self.pool.limits().parse_line;
                if row.end - row.start > limit {
                    return Err(Error::LineLimit {
                        source: row.source,
                        start: row.start,
                        end: row.end,
                        limit,
                    });
                }
                return self.keeps_bytes(
                    row,
                    &bytes[(row.start - start) as usize..(row.end - start) as usize],
                );
            }
        }
        reader.with_line(self, row, |b| self.keeps_bytes(row, b))
    }
    pub fn rebuild(
        &mut self,
        only: Option<SourceKey>,
        check: impl Fn() -> Result<()>,
    ) -> Result<()> {
        let old = self.rows.clone();
        let mut reader = Reader::default();
        let unfiltered = only.is_none() && self.plan.filter_input == FilterInput::All;
        old.visit_pages(|n, p| {
            check()?;
            let mut next = p.clone();
            if unfiltered {
                next.kept = if self.plan.settings.bookmarks_only {
                    p.marks.clone()
                } else {
                    p.live.clone()
                };
            } else {
                p.visit(&p.live, |i, r| {
                    if only.is_none_or(|k| r.source == k) {
                        next.kept
                            .set(i, self.keeps_with(r, p.marks.has(i), None, &mut reader)?);
                    }
                    Ok(())
                })?;
            }
            if next.kept == p.kept {
                return Ok(());
            }
            self.rows.set_page(n, next, &self.pool)
        })
    }
    pub fn mark(&mut self, id: u64, on: bool) -> Result<bool> {
        self.mark_many(&[id], on)
    }
    pub fn mark_many(&mut self, ids: &[u64], on: bool) -> Result<bool> {
        let mut changed = false;
        let mut reader = Reader::default();
        for group in ids.chunk_by(|a, b| a / SLOTS as u64 == b / SLOTS as u64) {
            let n = group[0] / SLOTS as u64;
            let mut page = self.rows.tree.get(n).ok_or(Error::Stale)?.clone();
            let mut dirty = false;
            for &id in group {
                let i = id as usize % SLOTS;
                if !page.live.has(i) {
                    return Err(Error::Stale);
                }
                if page.marks.has(i) == on {
                    continue;
                }
                page.marks.set(i, on);
                if self.plan.settings.bookmarks_only {
                    let kept = self.keeps_with(page.at(i)?, on, None, &mut reader)?;
                    page.kept.set(i, kept);
                }
                dirty = true;
            }
            if dirty {
                self.rows.set_page(n, page, &self.pool)?;
                changed = true;
            }
        }
        Ok(changed)
    }
    pub fn apply(
        &mut self,
        key: SourceKey,
        seq: u64,
        batch: Batch<'_>,
        jobs: &mut Vec<Queued>,
        split: &mut SplitBatch,
    ) -> Result<bool> {
        let source = self.source(key)?;
        if seq != 0 && seq <= source.seq {
            return Ok(false);
        }
        let expected = source.seq.checked_add(1).ok_or(Error::Overflow)?;
        let cursor = source.raw.end;
        if expected != seq || matches!(batch,Batch::Data{offset,..} if offset!=cursor) {
            return Err(Error::Sequence {
                source: key,
                expected,
                cursor,
            });
        }
        if source.ended {
            return Err(Error::Ended(key));
        }
        let tail = source.tail;
        let cr = source.cr;
        let data = match batch {
            Batch::Data { bytes, .. } => bytes,
            Batch::Finish => &[],
        };
        let limits = self.pool.limits();
        if data.len() > limits.batch {
            return Err(Error::limit(
                "batch",
                data.len() as u64,
                limits.batch as u64,
            ));
        }
        let end = cursor
            .checked_add(data.len() as u64)
            .ok_or(Error::Overflow)?;
        let _work = self.pool.reserve(
            Class::Working,
            (SLOTS * 33 + data.len().min(1024) * size_of::<logbat_types::LineSpan>()) as u64,
        )?;
        self.sources
            .edit(&self.pool, 0)?
            .get_mut(&key)
            .unwrap()
            .raw
            .append(data, &self.pool)?;
        let mut edit = Editor::new(&self.rows);
        let mut prior = tail;
        let mut pending = tail;
        let mut offsets = self.source(key)?.offsets.clone();
        // Extend contiguous ID runs once per batch, even for millions of short lines.
        let mut run: Option<(u64, u64, u64)> = None;
        let mut add = |start, end, term, sealed| -> Result<()> {
            let existing = prior.take();
            let id = existing.map_or(edit.rows.next, |(id, _)| id);
            let row = Record {
                source: key,
                start,
                end,
                term,
                sealed,
            };
            let added = row.after() - existing.map_or(start, |(_, r)| r.after());
            match &mut run {
                Some((_, last, bytes)) if last.checked_add(1) == Some(id) => {
                    *last = id;
                    *bytes += added;
                }
                _ => {
                    if let Some((first, last, bytes)) = run.take() {
                        offsets.extend_run(first, last, bytes, &self.pool)?;
                    }
                    run = Some((id, id, added));
                }
            }
            let retained = existing.is_none() || self.rows.rank(id, false).is_some();
            if retained {
                let kept = self.keeps(row, self.rows.marked(id), Some((cursor, data)))?;
                edit.put(id, row, kept, &self.pool)?;
            }
            if sealed {
                if !self.is_separator(row.source) {
                    self.enqueue(id, row, jobs)?;
                }
                if !retained {
                    split.write(self, row)?;
                }
                pending = None;
            } else {
                pending = Some((id, row));
            }
            Ok(())
        };
        if !data.is_empty() {
            let mut state = ScanState::new(tail.map(|(_, r)| r.start), cr);
            let mut base = cursor;
            let mut spans = Vec::new();
            for chunk in data.chunks(1024) {
                spans.clear();
                state = logbat_scan::scan_dispatch(base, chunk, state, false, &mut spans);
                for span in &spans {
                    add(
                        span.content.start,
                        span.content.end,
                        span.terminator_len,
                        true,
                    )?;
                }
                base += chunk.len() as u64;
            }
            if let Some(start) = state.partial_start {
                add(start, end, 0, false)?;
            }
        } else if matches!(batch, Batch::Finish) {
            if let Some((_, r)) = tail {
                add(r.start, r.end, 0, true)?;
            }
        }
        if let Some((first, last, bytes)) = run {
            offsets.extend_run(first, last, bytes, &self.pool)?;
        }
        edit.flush(&self.pool)?;
        self.rows = edit.rows;
        let source = self.sources.edit(&self.pool, 0)?.get_mut(&key).unwrap();
        source.seq = seq;
        source.tail = pending;
        source.ended = matches!(batch, Batch::Finish);
        source.offsets = offsets;
        if let Some(b) = data.last() {
            source.cr = *b == b'\r';
        }
        if let Some((id, _)) = tail {
            if pending.map(|(tail, _)| tail) != Some(id) && self.rows.rank(id, false).is_none() {
                let floor = source.tail.map_or(end, |(_, r)| r.start);
                // Only reclaim through the old tail: this batch can also introduce live rows.
                let first_lf = data
                    .iter()
                    .position(|b| *b == b'\n')
                    .map_or(end, |i| cursor + i as u64 + 1);
                source.raw.discard_before(floor.min(first_lf), &self.pool)?;
                source
                    .offsets
                    .discard_before(floor.min(first_lf), &self.pool)?;
            }
        }
        self.trim(split)?;
        self.rev.data = self.rev.data.checked_add(1).ok_or(Error::Overflow)?;
        Ok(true)
    }
    pub fn trim(&mut self, split: &mut SplitBatch) -> Result<()> {
        let Some(limit) = self.scrollback else {
            return Ok(());
        };
        while self.rows.len(false) > limit {
            let (n, old, _) = self.rows.tree.select(0, 0).unwrap();
            let mut page = old.clone();
            let take = (self.rows.len(false) - limit).min(SLOTS as u64) as usize;
            let mut floors = BTreeMap::<SourceKey, u64>::new();
            for i in old.live.indices().take(take) {
                let r = old.at(i)?;
                if r.sealed {
                    split.write(self, r)?;
                    floors.insert(r.source, r.after());
                }
                page.live.set(i, false);
                page.kept.set(i, false);
                page.marks.set(i, false);
            }
            self.rows.set_page(n, page, &self.pool)?;
            for (key, floor) in floors {
                let s = self.sources.edit(&self.pool, 0)?.get_mut(&key).unwrap();
                s.raw.discard_before(floor, &self.pool)?;
                s.offsets.discard_before(floor, &self.pool)?;
            }
        }
        Ok(())
    }
    pub fn truncate(&mut self, key: SourceKey) -> Result<()> {
        let old = self.rows.clone();
        old.visit_pages(|n, p| {
            let mut next = p.clone();
            p.visit(&p.live, |i, r| {
                if r.source == key {
                    next.live.set(i, false);
                    next.kept.set(i, false);
                    next.marks.set(i, false);
                }
                Ok(())
            })?;
            self.rows.set_page(n, next, &self.pool)
        })?;
        let s = self
            .sources
            .edit(&self.pool, 0)?
            .get_mut(&key)
            .ok_or(Error::Stale)?;
        s.raw = Raw::starting(s.raw.end);
        s.offsets = OffsetIndex::starting(s.raw.end);
        s.tail = None;
        s.ended = true;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct SplitBatch {
    file: Option<tempfile::NamedTempFile>,
}
impl SplitBatch {
    fn write(&mut self, v: &Version, r: Record) -> Result<()> {
        let Some(dir) = &v.split_dir else {
            return Ok(());
        };
        if v.is_separator(r.source) {
            return Ok(());
        }
        if self.file.is_none() {
            std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
            self.file = Some(tempfile::NamedTempFile::new_in(dir).map_err(|e| Error::io(dir, e))?);
        }
        let file = self.file.as_mut().unwrap();
        v.source(r.source)?.raw.visit(r.start, r.end, |b| {
            file.write_all(b).map_err(|e| Error::io(dir, e))
        })?;
        file.write_all(b"\n").map_err(|e| Error::io(dir, e))
    }
    pub fn publish(self) -> Result<()> {
        if let Some(file) = self.file {
            let target = file
                .path()
                .with_file_name(format!("part-{}.log", identity()?));
            file.as_file()
                .sync_all()
                .map_err(|e| Error::io(&target, e))?;
            file.persist_noclobber(&target)
                .map_err(|e| Error::io(&target, e.error))?;
        }
        Ok(())
    }
}

pub struct Snapshot {
    pub(super) version: Arc<Version>,
    pub(super) _pin: super::storage::Pin,
}
impl Snapshot {
    pub fn revision(&self) -> Revision {
        self.version.rev
    }
    pub fn settings(&self) -> &Settings {
        &self.version.plan.settings
    }
    pub fn sources(&self) -> Vec<(SourceKey, String)> {
        self.version
            .sources
            .iter()
            .filter(|(_, s)| !s.separator)
            .map(|(k, s)| (*k, s.name.to_string()))
            .collect()
    }
    pub fn len(&self, filtered: bool) -> u64 {
        self.version.rows.len(filtered)
    }
    pub fn locate(&self, row: RowId) -> Result<Location> {
        let v = &self.version;
        if row.session != v.rev.session {
            return Err(Error::Stale);
        }
        Ok(
            match (
                v.rows.rank(row.sequence, false),
                v.rows.rank(row.sequence, true),
            ) {
                (Some(raw), Some(position)) => Location::Visible { raw, position },
                (Some(raw), None) => Location::Filtered { raw },
                _ => Location::Removed,
            },
        )
    }
    pub fn row_at(&self, position: u64, filtered: bool) -> Result<DisplayRow> {
        let v = &self.version;
        let id = v
            .rows
            .id_at(position, filtered)
            .ok_or_else(|| Error::invalid("row out of range"))?;
        v.render(id, v.rows.at(id)?.unwrap(), v.pool.limits().page_bytes)
            .map(|(r, _)| r)
    }
    pub fn line_text(&self, row: RowId) -> Result<String> {
        let v = &self.version;
        if row.session != v.rev.session {
            return Err(Error::Stale);
        }
        v.read_line(v.rows.at(row.sequence)?.ok_or(Error::Stale)?, |b| {
            Ok(String::from_utf8_lossy(b).into_owned())
        })
    }
    pub fn bookmarks(&self) -> Result<Vec<RowId>> {
        let v = &self.version;
        let mut ids = Vec::new();
        v.rows.visit_pages(|n, p| {
            ids.extend(
                p.marks
                    .indices()
                    .map(|i| v.row_id(n * SLOTS as u64 + i as u64)),
            );
            Ok(())
        })?;
        Ok(ids)
    }
    pub fn row_at_offset(&self, source: SourceKey, offset: u64) -> Result<Option<RowId>> {
        let v = &self.version;
        Ok(v.source(source)?
            .offsets
            .locate(offset, &v.rows)?
            .map(|id| v.row_id(id)))
    }
    pub fn page(&self, start: u64, limits: PageLimits) -> Result<PageResult> {
        self.version.page(start, limits)
    }
    pub fn find_next(&self, after: Option<RowId>) -> Result<Option<DisplayRow>> {
        self.find(after, true)
    }
    pub fn find_prev(&self, before: Option<RowId>) -> Result<Option<DisplayRow>> {
        self.find(before, false)
    }
    fn find(&self, cursor: Option<RowId>, forward: bool) -> Result<Option<DisplayRow>> {
        let v = &self.version;
        let pane = self.read_pane(ReadScope::Filtered)?;
        let hit = pane.find_matching_id(cursor, forward, |b| v.plan.find.matches(b))?;
        hit.map(|id| {
            let r = v.rows.at(id.sequence)?.ok_or(Error::Stale)?;
            v.render(id.sequence, r, v.pool.limits().page_bytes)
                .map(|(row, _)| row)
        })
        .transpose()
    }
    pub fn export_to(&self, selection: Selection, mut writer: impl Write) -> Result<()> {
        self.version.export(
            selection,
            || Ok(()),
            |b| writer.write_all(b).map_err(|e| Error::io("<writer>", e)),
        )
    }
}

impl Version {
    pub fn export(
        &self,
        selection: Selection,
        check: impl Fn() -> Result<()>,
        mut write: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        if let Selection::Source(key) = selection {
            let src = &self.source(key)?.raw;
            return src.visit(0, src.end, write);
        }
        let mut span: Option<(SourceKey, u64, u64)> = None;
        let mut flush = |span: &mut Option<(SourceKey, u64, u64)>, lf: bool| -> Result<()> {
            if let Some((key, start, end)) = span.take() {
                self.source(key)?.raw.visit(start, end, &mut write)?;
            }
            if lf {
                write(b"\n")?;
            }
            Ok(())
        };
        self.rows.visit_pages(|_, p| {
            check()?;
            p.visit(
                if selection == Selection::Filtered {
                    &p.kept
                } else {
                    &p.live
                },
                |_, r| {
                    if self.is_separator(r.source) {
                        return Ok(());
                    }
                    let end = if r.term == 1 { r.after() } else { r.end };
                    if let Some((_, _, last)) = span
                        .as_mut()
                        .filter(|(key, _, last)| *key == r.source && *last == r.start)
                    {
                        *last = end;
                    } else {
                        flush(&mut span, false)?;
                        span = Some((r.source, r.start, end));
                    }
                    if r.term != 1 {
                        flush(&mut span, true)?;
                    }
                    Ok(())
                },
            )
        })?;
        flush(&mut span, false)
    }
    pub fn page(&self, start: u64, limits: PageLimits) -> Result<PageResult> {
        self.page_using(start, limits, false, ReadScope::Filtered, |position| {
            self.rows.id_at(position, true)
        })
    }
    fn page_using(
        &self,
        start: u64,
        limits: PageLimits,
        normalize_short: bool,
        scope: ReadScope,
        id_at: impl Fn(u64) -> Option<u64>,
    ) -> Result<PageResult> {
        if limits.rows == 0 {
            return Err(Error::invalid("page needs a positive row count"));
        }
        let cap = self.pool.limits();
        let mut remaining = limits.bytes.min(cap.page_bytes);
        let mut rows = Vec::new();
        let mut next = start;
        let mut reader = Reader::default();
        let mut output = self.pool.reserve(Class::Working, 0)?;
        let max_rows = limits.rows.min(cap.page_rows);
        self.rows.scan(start, true, scope, id_at, |id, r| {
            match self.render_with(id, r, remaining, &mut reader, normalize_short) {
                Ok((row, cost, allocation)) => {
                    output.absorb(allocation);
                    remaining -= cost;
                    rows.push(row);
                    next += 1;
                    Ok(rows.len() < max_rows)
                }
                Err(Error::PageLimit { .. } | Error::LineLimit { .. } | Error::Limit { .. })
                    if !rows.is_empty() =>
                {
                    Ok(false)
                }
                Err(e) => Err(e),
            }
        })?;
        if rows.is_empty() {
            Ok(PageResult::End { revision: self.rev })
        } else {
            Ok(PageResult::Page {
                revision: self.rev,
                columns: self.plan.settings.format.columns.clone(),
                rows,
                next,
            })
        }
    }
    fn render(&self, id: u64, r: Record, limit: usize) -> Result<(DisplayRow, usize)> {
        self.render_with(id, r, limit, &mut Reader::default(), false)
            .map(|(r, cost, _)| (r, cost))
    }
    fn render_with(
        &self,
        id: u64,
        r: Record,
        limit: usize,
        reader: &mut Reader,
        normalize_short: bool,
    ) -> Result<(DisplayRow, usize, Charge)> {
        let err = || Error::PageLimit {
            row: self.row_id(id),
            limit,
        };
        reader.with_line(self, r, |bytes| {
            let max = self.plan.settings.format.columns.len() + 1;
            let overhead = size_of::<DisplayRow>()
                + max
                    * (size_of::<String>()
                        + size_of::<Vec<usize>>()
                        + size_of::<std::ops::Range<usize>>());
            // Built-in formats fit on the stack. Wider schemas must reserve
            // scratch space before allocating the range buffer.
            let mut inline = [const { 0..0 }; 8];
            let mut wide;
            let mut reserved = None;
            let ranges = if max <= inline.len() {
                &mut inline[..max]
            } else {
                reserved = Some(self.pool.reserve(Class::Working, overhead as u64)?);
                wide = vec![0..0; max];
                &mut wide[..]
            };
            let mut count = 0;
            let meta = self.visit_row_fields(r, bytes, |field| {
                ranges[count] = field;
                count += 1;
            });
            if normalize_short && count != max - 1 {
                count = max - 1;
                ranges[..count].fill(0..0);
                ranges[self.plan.message_column()] = 0..bytes.len();
            }
            let ranges = &ranges[..count];
            let process = meta
                .pid
                .and_then(|pid| self.sources[&r.source].processes.get(&pid));
            let mut used = process.map_or(0, String::len);
            // Account for all display text before allocating any strings.
            // One reservation per ordinary row replaces one per column.
            for range in ranges {
                let length = if meta.valid_utf8 {
                    range.len()
                } else {
                    bytes[range.clone()]
                        .utf8_chunks()
                        .map(|c| c.valid().len() + usize::from(!c.invalid().is_empty()) * 3)
                        .sum()
                };
                used = used.checked_add(length).ok_or(Error::Overflow)?;
            }
            if used > limit {
                return Err(err());
            }
            let mut allocation = match reserved {
                Some(mut charge) => {
                    charge.grow(used as u64)?;
                    charge
                }
                None => self.pool.reserve(
                    Class::Working,
                    overhead.checked_add(used).ok_or(Error::Overflow)? as u64,
                )?,
            };
            let mut columns = Vec::with_capacity(count);
            if let Ok(text) = std::str::from_utf8(bytes) {
                for range in ranges {
                    columns.push(text[range.clone()].to_owned());
                }
            } else {
                for range in ranges {
                    columns.push(String::from_utf8_lossy(&bytes[range.clone()]).into_owned());
                }
            }
            let mut raw_hits = Vec::new();
            self.plan.find.visit_spans(bytes, |span| {
                if raw_hits.len()
                    >= limit.saturating_sub(used) / size_of::<std::ops::Range<usize>>()
                {
                    return Err(err());
                }
                allocation.grow((size_of::<std::ops::Range<usize>>() * 2) as u64)?;
                raw_hits.push(span);
                Ok(())
            })?;
            raw_hits.sort_unstable_by_key(|r| (r.start, r.end));
            raw_hits.dedup();
            used += raw_hits.len() * size_of::<std::ops::Range<usize>>();
            let mut highlights = Vec::with_capacity(count);
            for range in ranges {
                let mut hits = Vec::new();
                for hit in &raw_hits {
                    let first = range.start.max(hit.start);
                    let end = range.end.min(hit.end);
                    if first >= end {
                        continue;
                    }
                    used = used
                        .checked_add(size_of::<std::ops::Range<usize>>())
                        .ok_or(Error::Overflow)?;
                    if used > limit {
                        return Err(err());
                    }
                    allocation.grow((size_of::<std::ops::Range<usize>>() * 2) as u64)?;
                    hits.push(display_range(
                        &bytes[range.clone()],
                        first - range.start,
                        end - range.start,
                    ));
                }
                highlights.push(hits);
            }
            Ok((
                DisplayRow {
                    id: self.row_id(id),
                    source: r.source,
                    range: r.start..r.end,
                    terminator_len: r.term,
                    sealed: r.sealed,
                    bookmarked: self.rows.marked(id),
                    columns,
                    process: process.cloned(),
                    raw_hits,
                    highlights,
                },
                used,
                allocation,
            ))
        })
    }
}

// Map raw byte intersections onto complete UTF-8 characters in the lossy display.
fn display_range(bytes: &[u8], start: usize, end: usize) -> std::ops::Range<usize> {
    let mut raw = 0;
    let mut out = 0;
    let mut left = None;
    for chunk in bytes.utf8_chunks() {
        let text = chunk.valid();
        let stop = raw + text.len();
        if left.is_none() && start < stop {
            let mut i = start - raw;
            while !text.is_char_boundary(i) {
                i -= 1;
            }
            left = Some(out + i);
        }
        if end <= stop {
            let mut i = end - raw;
            while !text.is_char_boundary(i) {
                i += 1;
            }
            return left.unwrap_or(out)..out + i;
        }
        raw = stop;
        out += text.len();
        if !chunk.invalid().is_empty() {
            raw += chunk.invalid().len();
            if left.is_none() && start < raw {
                left = Some(out);
            }
            out += '�'.len_utf8();
            if end <= raw {
                return left.unwrap_or(out)..out;
            }
        }
    }
    left.unwrap_or(out)..out
}
