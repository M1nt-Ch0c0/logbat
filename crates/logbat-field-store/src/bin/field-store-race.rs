//! Run with `cargo run --release -p logbat-field-store --bin field-store-race`.
//! Same scanner, compiled delimiter plan and query engine for both data layouts.

use std::time::Instant;
use logbat_field_store::{ColumnFilter, FieldStore, RawLines};
use logbat_format::{compile, race_line, split_line, Compiled, FormatSpec, Row};

// This control retains the original stream for reformatting, and owns display strings.
struct Owned {
    raw: RawLines,
    format: Compiled,
    rows: Vec<Row>,
    filter: Option<ColumnFilter>,
    kept: Vec<usize>,
}

impl Owned {
    fn new(spec: &FormatSpec) -> Self {
        Self {
            raw: RawLines::default(), format: compile(spec).unwrap(),
            rows: Vec::new(), filter: None, kept: Vec::new(),
        }
    }

    fn index_from(&mut self, first: usize) {
        self.rows.truncate(first);
        self.kept.truncate(self.kept.partition_point(|&id| id < first));
        for id in first..self.raw.len() {
            let line = self.raw.line(id).unwrap();
            let mut fields = Vec::new();
            let meta = self.format.visit_fields(line, |r| {
                fields.push(String::from_utf8_lossy(&line[r]).into_owned())
            });
            let row = Row { fields, level: meta.level, pid: meta.pid };
            if self.filter.as_ref().is_none_or(|f| {
                row.fields.get(f.column).is_some_and(|text| f.matches(text.as_bytes()))
            }) {
                self.kept.push(id);
            }
            self.rows.push(row);
        }
    }

    fn set_format(&mut self, spec: &FormatSpec) -> Result<(), String> {
        self.format = compile(spec)?;
        self.index_from(0);
        Ok(())
    }
}

trait Engine {
    fn append(&mut self, bytes: &[u8]);
    fn set_filter(&mut self, col: usize, pattern: &str) -> Result<(), String>;
    fn kept(&self) -> &[usize];
    fn window(&self, start: usize, count: usize) -> Vec<Row>;
    fn retained_bytes(&self) -> usize;
}

impl Engine for Owned {
    fn append(&mut self, bytes: &[u8]) {
        let first = self.raw.append(bytes);
        self.index_from(first);
    }

    fn set_filter(&mut self, col: usize, pattern: &str) -> Result<(), String> {
        let filter = ColumnFilter::new(col, pattern)?;
        self.kept.clear();
        self.kept.extend(self.rows.iter().enumerate().filter_map(|(id, row)| {
            row.fields.get(col).is_some_and(|f| filter.matches(f.as_bytes())).then_some(id)
        }));
        self.filter = Some(filter);
        Ok(())
    }

    fn kept(&self) -> &[usize] { &self.kept }

    fn window(&self, start: usize, count: usize) -> Vec<Row> {
        self.kept.get(start..).unwrap_or_default().iter().take(count)
            .map(|&id| self.rows[id].clone()).collect()
    }

    fn retained_bytes(&self) -> usize {
        self.raw.retained_bytes() + self.kept.capacity() * size_of::<usize>()
            + self.rows.capacity() * size_of::<Row>()
            + self.rows.iter().map(|row| {
                row.fields.capacity() * size_of::<String>()
                    + row.fields.iter().map(String::capacity).sum::<usize>()
            }).sum::<usize>()
    }
}

impl Engine for FieldStore {
    fn append(&mut self, bytes: &[u8]) { self.append(bytes) }
    fn set_filter(&mut self, col: usize, pattern: &str) -> Result<(), String> { self.set_filter(col, pattern) }
    fn kept(&self) -> &[usize] { self.kept() }
    fn window(&self, start: usize, count: usize) -> Vec<Row> { self.window(start, count) }
    fn retained_bytes(&self) -> usize { self.retained_bytes() }
}

fn input() -> (Vec<u8>, Vec<u8>) {
    let mut bytes = Vec::new();
    let mut split = 0;
    for i in 0..100_800 {
        if i % 101 == 0 {
            bytes.extend_from_slice(b"bad\xff bytes");
        } else {
            bytes.extend_from_slice(race_line(i).as_bytes());
        }
        if i % 2 == 1 { bytes.push(b'\r'); }
        if i == 99_999 { split = bytes.len(); }
        bytes.push(b'\n');
    }
    let tail = bytes.split_off(split);
    (bytes, tail)
}

const QUERIES: [(usize, &str); 3] = [(4, "^[WEF]$"), (5, "^Tag[13579]"), (6, "message [0-9]*7$")];

fn oracle(bytes: &[u8], spec: &FormatSpec, query: Option<(usize, &str)>) -> (Vec<usize>, Vec<Row>) {
    let format = compile(spec).unwrap();
    let filter = query.map(|(col, pattern)| ColumnFilter::new(col, pattern).unwrap());
    let mut ids = Vec::new();
    let mut rows = Vec::new();
    for (id, physical) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        let line = physical.strip_suffix(b"\n").map_or(physical, |s| s.strip_suffix(b"\r").unwrap_or(s));
        let row = split_line(&format, line);
        if filter.as_ref().is_none_or(|f| row.fields.get(f.column).is_some_and(|s| f.matches(s.as_bytes()))) {
            ids.push(id);
            rows.push(row);
        }
    }
    (ids, rows)
}

fn verify(engine: &impl Engine, ids: &[usize], rows: &[Row]) {
    assert_eq!(engine.kept(), ids);
    for (page, chunk) in rows.chunks(200).enumerate() {
        assert_eq!(engine.window(page * 200, 200), chunk);
    }
    assert!(engine.window(ids.len(), usize::MAX).is_empty());
}

fn preflight(base: &[u8], tail: &[u8]) {
    let spec = FormatSpec::threadtime();
    let mut spans = FieldStore::new(&spec).unwrap();
    let mut owned = Owned::new(&spec);
    spans.append(base);
    owned.append(base);
    let check = |bytes: &[u8], spec: &FormatSpec, query, spans: &FieldStore, owned: &Owned| {
        let (ids, rows) = oracle(bytes, spec, query);
        verify(spans, &ids, &rows);
        verify(owned, &ids, &rows);
    };
    check(base, &spec, None, &spans, &owned);
    spans.set_filter(4, QUERIES[0].1).unwrap();
    owned.set_filter(4, QUERIES[0].1).unwrap();
    spans.append(tail);
    owned.append(tail);
    let all = [base, tail].concat();
    check(&all, &spec, Some(QUERIES[0]), &spans, &owned);
    for (col, pattern) in QUERIES {
        spans.set_filter(col, pattern).unwrap();
        owned.set_filter(col, pattern).unwrap();
        check(&all, &spec, Some((col, pattern)), &spans, &owned);
    }
    for e in [&mut spans as &mut dyn Engine, &mut owned as &mut dyn Engine] {
        assert!(e.set_filter(0, "(").is_err());
    }
    check(&all, &spec, Some(QUERIES[2]), &spans, &owned);
    let compact = FormatSpec::regex("body", r"\s+", 2, None, None);
    spans.set_format(&compact).unwrap();
    owned.set_format(&compact).unwrap();
    check(&all, &compact, Some(QUERIES[2]), &spans, &owned);
    spans.set_filter(1, "Tag").unwrap();
    owned.set_filter(1, "Tag").unwrap();
    let invalid = FormatSpec::regex("bad", "(", 2, None, None);
    assert!(spans.set_format(&invalid).is_err());
    assert!(owned.set_format(&invalid).is_err());
    check(&all, &compact, Some((1, "Tag")), &spans, &owned);
}

fn sample(mut engine: impl Engine, base: &[u8], tail: &[u8], pair: usize, order: usize, name: &str) {
    let start = Instant::now();
    engine.append(base);
    let load_ns = start.elapsed().as_nanos();

    let start = Instant::now();
    engine.set_filter(QUERIES[0].0, QUERIES[0].1).unwrap();
    let mut filter_ns = start.elapsed().as_nanos();

    let start = Instant::now();
    engine.append(tail);
    let append_ns = start.elapsed().as_nanos();

    let mut window_ns = 0;
    for (i, (col, pattern)) in QUERIES.into_iter().enumerate() {
        if i > 0 {
            let start = Instant::now();
            engine.set_filter(col, pattern).unwrap();
            filter_ns += start.elapsed().as_nanos();
        }
        let n = engine.kept().len();
        let start = Instant::now();
        for pos in [0, n / 2, n.saturating_sub(200)] {
            std::hint::black_box(engine.window(pos, 200));
        }
        window_ns += start.elapsed().as_nanos();
    }
    let total = load_ns + append_ns + filter_ns + window_ns;
    println!("{pair},{order},{name},{},100800,{},{load_ns},{append_ns},{filter_ns},{window_ns},{total},{}",
        base.len() + tail.len(), engine.kept().len(), engine.retained_bytes());
}

fn main() {
    let (base, tail) = input();
    preflight(&base, &tail);
    println!("pair,order,engine,source_bytes,rows,kept,load_ns,append_ns,filter_ns,window_ns,total_ns,retained_bytes");
    let spec = FormatSpec::threadtime();
    for pair in 1..=4 {
        for order in 1..=2 {
            if (order + pair) % 2 == 0 {
                sample(FieldStore::new(&spec).unwrap(), &base, &tail, pair, order, "spans");
            } else {
                sample(Owned::new(&spec), &base, &tail, pair, order, "owned");
            }
        }
    }
}
