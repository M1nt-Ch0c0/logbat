//! In-memory append, reformat, column filtering and windowed rendering.
//! Offsets index a single resident stream and remain valid when its buffer grows.

use std::ops::Range;
use logbat_format::{compile, Compiled, FieldMetadata, FormatSpec, Row};
use logbat_scan::scan_dispatch;
use logbat_types::{LineSpan, ScanState};
use regex::bytes::{Regex, RegexBuilder};

/// Original stream and physical line boundaries, including a visible partial tail.
#[derive(Default)]
pub struct RawLines {
    bytes: Vec<u8>,
    lines: Vec<LineSpan>,
}

impl RawLines {
    /// Return the first row that changed. A previous partial tail is scanned again.
    pub fn append(&mut self, extra: &[u8]) -> usize {
        if extra.is_empty() {
            return self.lines.len();
        }
        let mut from = self.bytes.len();
        if let Some(last) = self.lines.last().filter(|line| line.terminator_len == 0) {
            from = last.content.start as usize;
            self.lines.pop();
        }
        let first = self.lines.len();
        self.bytes.extend_from_slice(extra);
        scan_dispatch(from as u64, &self.bytes[from..], ScanState::default(), true, &mut self.lines);
        first
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn line(&self, index: usize) -> Option<&[u8]> {
        let span = self.lines.get(index)?.content;
        Some(&self.bytes[span.start as usize..span.end as usize])
    }

    pub fn retained_bytes(&self) -> usize {
        self.bytes.capacity() + self.lines.capacity() * size_of::<LineSpan>()
    }
}

struct IndexedRow {
    first_field: usize,
    meta: FieldMetadata,
}

/// A single case-sensitive byte regular expression applied to one displayed column.
/// A missing column cannot match. Invalid UTF-8 is matched as its lossy display text.
pub struct ColumnFilter {
    pub column: usize,
    pattern: Regex,
}

impl ColumnFilter {
    pub fn new(column: usize, pattern: &str) -> Result<Self, String> {
        let pattern = RegexBuilder::new(pattern).unicode(false).build().map_err(|e| e.to_string())?;
        Ok(Self { column, pattern })
    }

    pub fn matches(&self, field: &[u8]) -> bool {
        self.pattern.is_match(field)
    }
}

pub struct FieldStore {
    raw: RawLines,
    format: Compiled,
    rows: Vec<IndexedRow>,
    fields: Vec<Range<usize>>,
    filter: Option<ColumnFilter>,
    kept: Vec<usize>,
}

impl FieldStore {
    pub fn new(spec: &FormatSpec) -> Result<Self, String> {
        Ok(Self {
            raw: RawLines::default(), format: compile(spec)?,
            rows: Vec::new(), fields: Vec::new(), filter: None, kept: Vec::new(),
        })
    }

    pub fn append(&mut self, extra: &[u8]) {
        let first = self.raw.append(extra);
        if !extra.is_empty() {
            self.reindex_from(first);
        }
    }

    fn reindex_from(&mut self, first: usize) {
        if let Some(row) = self.rows.get(first) {
            self.fields.truncate(row.first_field);
        }
        self.rows.truncate(first);
        self.kept.truncate(self.kept.partition_point(|&id| id < first));
        for id in first..self.raw.len() {
            let first_field = self.fields.len();
            let line = self.raw.line(id).unwrap();
            let meta = self.format.visit_fields(line, |field| self.fields.push(field));
            self.rows.push(IndexedRow { first_field, meta });
            if self.matches(id) {
                self.kept.push(id);
            }
        }
    }

    pub fn set_format(&mut self, spec: &FormatSpec) -> Result<(), String> {
        self.format = compile(spec)?;
        self.reindex_from(0);
        Ok(())
    }

    pub fn set_filter(&mut self, column: usize, pattern: &str) -> Result<(), String> {
        self.filter = Some(ColumnFilter::new(column, pattern)?);
        self.kept.clear();
        for id in 0..self.rows.len() {
            if self.matches(id) {
                self.kept.push(id);
            }
        }
        Ok(())
    }

    pub fn clear_filter(&mut self) {
        self.filter = None;
        self.kept.clear();
        self.kept.extend(0..self.rows.len());
    }

    fn fields(&self, id: usize) -> &[Range<usize>] {
        let end = self.rows.get(id + 1).map_or(self.fields.len(), |row| row.first_field);
        &self.fields[self.rows[id].first_field..end]
    }

    fn matches(&self, id: usize) -> bool {
        let Some(filter) = &self.filter else { return true; };
        let Some(range) = self.fields(id).get(filter.column) else { return false; };
        let bytes = &self.raw.line(id).unwrap()[range.clone()];
        if self.rows[id].meta.valid_utf8 {
            filter.matches(bytes)
        } else {
            filter.matches(String::from_utf8_lossy(bytes).as_bytes())
        }
    }

    pub fn raw(&self) -> &RawLines {
        &self.raw
    }

    pub fn kept(&self) -> &[usize] {
        &self.kept
    }

    /// Materialize at most `count` visible rows. Offsets are in the filtered view.
    pub fn window(&self, start: usize, count: usize) -> Vec<Row> {
        self.kept.get(start..).unwrap_or_default().iter().take(count).map(|&id| {
            let line = self.raw.line(id).unwrap();
            let row = &self.rows[id];
            let fields = self.fields(id).iter().map(|r| String::from_utf8_lossy(&line[r.clone()]).into_owned()).collect();
            Row { fields, level: row.meta.level, pid: row.meta.pid }
        }).collect()
    }

    /// Capacity of the long-lived source, physical/field indexes and current kept IDs.
    /// Excludes allocator metadata, regex programs, inputs, output windows and temporary work.
    pub fn retained_bytes(&self) -> usize {
        self.raw.retained_bytes()
            + self.rows.capacity() * size_of::<IndexedRow>()
            + self.fields.capacity() * size_of::<Range<usize>>()
            + self.kept.capacity() * size_of::<usize>()
    }
}
