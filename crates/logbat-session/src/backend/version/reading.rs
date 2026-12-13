//! Desktop reading operations on one immutable snapshot.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadScope {
    Full,
    Filtered,
    FilteredWithBookmarks,
    Bookmarks,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadContent {
    Raw,
    Message,
}

/// Ranks in a reading pane remain valid for its snapshot's lifetime. A merged
/// pane indexes only the additional bookmarks, never a copy of every match.
pub struct ReadPane<'a> {
    snapshot: &'a Snapshot,
    scope: ReadScope,
    bookmarks: Vec<(u64, u64)>, // (pane position, row sequence), sorted on both axes
    _charge: Charge,
}

impl Snapshot {
    pub fn field_rules(&self) -> &[FieldRule] {
        &self.version.plan.rules
    }
    pub fn custom_format(&self) -> Option<&CustomFormat> {
        self.version.plan.custom.as_deref()
    }
    /// Evaluate a candidate filter against this pinned snapshot only. The
    /// preview keeps the active input format and never changes the live view.
    pub fn preview_read_filter(mut self, view: ViewSpec, rules: &[FieldRule]) -> Result<Self> {
        let draft = Arc::make_mut(&mut self.version);
        let mut settings = draft.plan.settings.clone();
        settings.view = view;
        settings.bookmarks_only = false;
        draft.plan = Plan::with_schema(settings, rules, draft.plan.custom.clone(), &draft.pool)?;
        draft.rebuild(None, || Ok(()))?;
        Ok(self)
    }
    /// Parse the first available physical rows with the candidate format. The draft
    /// shares the snapshot's immutable source data and never publishes a revision.
    pub fn preview_format(
        &self,
        named: NamedFormat,
        custom: Option<CustomFormat>,
        limits: PageLimits,
    ) -> Result<PageResult> {
        let mut draft = (*self.version).clone();
        let custom = custom.map(Arc::new);
        let format = match &custom {
            Some(f) => f.named()?,
            None => named,
        };
        draft.plan = Plan::with_schema(
            Settings {
                format,
                ..Default::default()
            },
            &[],
            custom,
            &draft.pool,
        )?;
        draft.page_using(0, limits, true, ReadScope::Full, |n| {
            draft.rows.id_at(n, false)
        })
    }
    pub fn message_column(&self) -> usize {
        self.version.plan.message_column()
    }
    pub fn display_level(&self, row: &DisplayRow) -> Option<u8> {
        if self.version.is_separator(row.source) {
            return Some(b'E');
        }
        let plan = &self.version.plan;
        let value = row.columns.get(plan.settings.format.spec.level_at?)?;
        plan.custom
            .as_ref()
            .and_then(|s| s.levels.get(value).copied())
            .or_else(|| match value.as_bytes() {
                [b] if logbat_view::rank(*b).is_some() => Some(*b),
                _ => None,
            })
    }
    pub fn read_pane(&self, scope: ReadScope) -> Result<ReadPane<'_>> {
        let v = &self.version;
        let mut bookmarks = Vec::new();
        let mut charge = v.pool.reserve(Class::Working, 0)?;
        if v.rows.bookmark_count != 0
            && matches!(
                scope,
                ReadScope::FilteredWithBookmarks | ReadScope::Bookmarks
            )
        {
            v.rows.visit_pages(|number, page| {
                for slot in page.marks.indices() {
                    if scope == ReadScope::FilteredWithBookmarks && page.kept.has(slot) {
                        continue;
                    }
                    if bookmarks.len() == bookmarks.capacity() {
                        let increment = bookmarks.capacity().max(1);
                        charge.grow((increment * size_of::<(u64, u64)>()) as u64)?;
                        bookmarks.reserve_exact(increment);
                    }
                    let seq = number * SLOTS as u64 + slot as u64;
                    let mut position = bookmarks.len() as u64;
                    if scope == ReadScope::FilteredWithBookmarks {
                        position += v.rows.kept_before(seq);
                    }
                    bookmarks.push((position, seq));
                }
                Ok(())
            })?;
        }
        Ok(ReadPane {
            snapshot: self,
            scope,
            bookmarks,
            _charge: charge,
        })
    }
}

impl ReadPane<'_> {
    pub fn len(&self) -> u64 {
        match self.scope {
            ReadScope::Full => self.snapshot.len(false),
            ReadScope::Filtered => self.snapshot.len(true),
            ReadScope::FilteredWithBookmarks => {
                self.snapshot.len(true) + self.bookmarks.len() as u64
            }
            ReadScope::Bookmarks => self.bookmarks.len() as u64,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn id_at(&self, pos: u64) -> Option<u64> {
        let rows = &self.snapshot.version.rows;
        match self.scope {
            ReadScope::Full => rows.id_at(pos, false),
            ReadScope::Filtered => rows.id_at(pos, true),
            ReadScope::Bookmarks => self.bookmarks.get(usize::try_from(pos).ok()?).map(|b| b.1),
            ReadScope::FilteredWithBookmarks => {
                match self.bookmarks.binary_search_by_key(&pos, |b| b.0) {
                    Ok(i) => Some(self.bookmarks[i].1),
                    Err(i) => rows.id_at(pos - i as u64, true),
                }
            }
        }
    }

    pub fn rank_of(&self, row: RowId) -> Result<Option<u64>> {
        let v = &self.snapshot.version;
        if row.session != v.rev.session {
            return Err(Error::Stale);
        }
        Ok(match self.scope {
            ReadScope::Full => v.rows.rank(row.sequence, false),
            ReadScope::Filtered => v.rows.rank(row.sequence, true),
            _ => match self.bookmarks.binary_search_by_key(&row.sequence, |b| b.1) {
                Ok(i) => Some(self.bookmarks[i].0),
                Err(i) if self.scope == ReadScope::FilteredWithBookmarks => {
                    v.rows.rank(row.sequence, true).map(|rank| rank + i as u64)
                }
                Err(_) => None,
            },
        })
    }

    pub fn page(&self, start: u64, limits: PageLimits) -> Result<PageResult> {
        self.snapshot
            .version
            .page_using(start, limits, true, self.scope, |p| self.id_at(p))
    }

    pub fn find_next(&self, after: Option<RowId>) -> Result<Option<DisplayRow>> {
        self.find_matching(after, true, |bytes| {
            self.snapshot.version.plan.find.matches(bytes)
        })
    }

    pub fn find_prev(&self, before: Option<RowId>) -> Result<Option<DisplayRow>> {
        self.find_matching(before, false, |bytes| {
            self.snapshot.version.plan.find.matches(bytes)
        })
    }

    /// Match an entire literal or regex with the same Unicode and budget rules as a field filter.
    pub fn find_text(
        &self,
        cursor: Option<RowId>,
        forward: bool,
        pattern: &str,
        regex: bool,
        case_sensitive: bool,
    ) -> Result<Option<DisplayRow>> {
        let id = self.find_text_id(cursor, forward, pattern, regex, case_sensitive)?;
        self.display_found(id)
    }
    pub fn find_text_id(
        &self,
        cursor: Option<RowId>,
        forward: bool,
        pattern: &str,
        regex: bool,
        case_sensitive: bool,
    ) -> Result<Option<RowId>> {
        if pattern.is_empty() {
            return Err(Error::invalid("empty find expression"));
        }
        let pool = &self.snapshot.version.pool;
        let limit = pool.limits().regex_bytes;
        let _regex = pool.reserve(
            Class::EngineReservation,
            if regex { limit as u64 } else { 0 },
        )?;
        let _working = pool.reserve(
            Class::Working,
            Matcher::heap_bytes(pattern, regex, case_sensitive)? as u64,
        )?;
        let matcher = Matcher::compile(pattern, regex, case_sensitive, limit)?;
        self.find_matching_id(cursor, forward, |raw| matcher.matches(pattern, raw))
    }

    /// Search raw line bytes in this pane, exclusively after/before the cursor.
    pub fn find_matching(
        &self,
        cursor: Option<RowId>,
        forward: bool,
        predicate: impl FnMut(&[u8]) -> bool,
    ) -> Result<Option<DisplayRow>> {
        let id = self.find_matching_id(cursor, forward, predicate)?;
        self.display_found(id)
    }

    fn display_found(&self, id: Option<RowId>) -> Result<Option<DisplayRow>> {
        let v = &self.snapshot.version;
        id.map(|id| {
            let r = v.rows.at(id.sequence)?.ok_or(Error::Stale)?;
            v.render_with(
                id.sequence,
                r,
                v.pool.limits().page_bytes,
                &mut Reader::default(),
                true,
            )
            .map(|(row, _, _)| row)
        })
        .transpose()
    }
    pub(super) fn find_matching_id(
        &self,
        cursor: Option<RowId>,
        forward: bool,
        mut predicate: impl FnMut(&[u8]) -> bool,
    ) -> Result<Option<RowId>> {
        let v = &self.snapshot.version;
        let rank = cursor
            .map(|id| self.rank_of(id)?.ok_or(Error::Stale))
            .transpose()?;
        let start = if forward {
            rank.map_or(0, |p| p + 1)
        } else if let Some(pos) = rank.unwrap_or(self.len()).checked_sub(1) {
            pos
        } else {
            return Ok(None);
        };
        let mut reader = Reader {
            backwards: !forward,
            ..Reader::default()
        };
        let mut result = None;
        v.rows.scan(
            start,
            forward,
            self.scope,
            |pos| self.id_at(pos),
            |id, r| {
                if reader.with_line(v, r, |b| Ok(predicate(b)))? {
                    result = Some(v.row_id(id));
                    return Ok(false);
                }
                Ok(true)
            },
        )?;
        Ok(result)
    }

    /// Text exports append LF after each selected row. Message mode takes the
    /// last declared column; a malformed record falls back to its whole text.
    pub fn export_to(&self, content: ReadContent, mut writer: impl Write) -> Result<()> {
        if content == ReadContent::Raw {
            match self.scope {
                ReadScope::Full => return self.snapshot.export_to(Selection::All, writer),
                ReadScope::Filtered => return self.snapshot.export_to(Selection::Filtered, writer),
                _ => {}
            }
        }
        let v = &self.snapshot.version;
        let mut reader = Reader::default();
        // Reuse each index page for all selected rows, including spilled logs.
        v.rows.scan(
            0,
            true,
            self.scope,
            |pos| self.id_at(pos),
            |_, record| {
                if content == ReadContent::Raw && v.is_separator(record.source) {
                    return Ok(true);
                }
                let mut write = |bytes: &[u8]| {
                    writer
                        .write_all(bytes)
                        .map_err(|e| Error::io("<writer>", e))
                };
                if content == ReadContent::Raw {
                    v.source(record.source)?
                        .raw
                        .visit(record.start, record.end, &mut write)?;
                } else {
                    reader.with_line(v, record, |b| {
                        let mut range = 0..b.len();
                        let mut count = 0;
                        v.visit_row_fields(record, b, |field| {
                            if count == v.plan.message_column() {
                                range = field;
                            }
                            count += 1;
                        });
                        if count != v.plan.settings.format.columns.len() {
                            range = 0..b.len();
                        }
                        for chunk in b[range].utf8_chunks() {
                            write(chunk.valid().as_bytes())?;
                            if !chunk.invalid().is_empty() {
                                write("�".as_bytes())?;
                            }
                        }
                        Ok(())
                    })?;
                }
                write(b"\n")?;
                Ok(true)
            },
        )
    }
}

impl ReadPane<'_> {
    /// Read the identity, original byte length and bookmark without formatting a long line.
    pub fn row_info(&self, position: u64) -> Result<(RowId, u64, bool)> {
        let seq = self
            .id_at(position)
            .ok_or_else(|| Error::invalid("row outside pane"))?;
        let v = &self.snapshot.version;
        let record = v.rows.at(seq)?.ok_or(Error::Stale)?;
        Ok((v.row_id(seq), record.end - record.start, v.rows.marked(seq)))
    }
}

impl Snapshot {
    /// Return at most 64 KiB of original bytes, independent of the parser's single-line budget.
    /// Offsets are relative to the beginning of the row and exclude line terminators.
    pub fn line_bytes(&self, row: RowId, offset: u64, limit: usize) -> Result<(u64, Vec<u8>)> {
        let v = &self.version;
        if row.session != v.rev.session {
            return Err(Error::Stale);
        }
        if limit == 0 || limit > 65536 {
            return Err(Error::invalid("line byte limit must be 1–65536"));
        }
        let record = v.rows.at(row.sequence)?.ok_or(Error::Stale)?;
        let len = record.end - record.start;
        if offset > len {
            return Err(Error::invalid("offset exceeds line length"));
        }
        let count = (len - offset).min(limit as u64);
        let start = record.start + offset;
        let _charge = v.pool.reserve(Class::Working, count)?;
        let mut bytes = Vec::with_capacity(count as usize);
        v.source(record.source)?
            .raw
            .visit(start, start + count, |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            })?;
        Ok((len, bytes))
    }
}
