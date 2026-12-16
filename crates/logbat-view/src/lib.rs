//! 过滤竞速。接口约定见 `docs/kernel.md` 第 9 节。

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::time::Instant;

use logbat_types::{sample_from_elapsed, write_report, Machine};
use regex::bytes::Regex;

const META: &[u8] = b".[]{}()*+?^$\\";
pub const RACE_LINES: u32 = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogRow {
    pub line: Vec<u8>,
    pub fields: Vec<Vec<u8>>,
    pub level: Option<u8>,
    pub pid: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewSpec {
    pub show: String,
    pub hide: String,
    pub case_insensitive: bool,
    pub columns: Vec<(usize, String)>,
    pub packages: Vec<String>,
    pub min_level: Option<u8>,
}

impl Default for ViewSpec {
    fn default() -> Self {
        Self {
            show: String::new(),
            hide: String::new(),
            case_insensitive: false,
            columns: Vec::new(),
            packages: Vec::new(),
            min_level: None,
        }
    }
}

enum Term {
    Literal { needle: Vec<u8>, fold: bool },
    Regex(Regex),
}

pub struct Query {
    terms: Vec<Term>,
}

pub struct CompiledView {
    show: Query,
    hide: Query,
    columns: Vec<(usize, Query)>,
    packages: Vec<Vec<u8>>,
    fold: bool,
    min_rank: Option<u8>,
}

pub fn compile_view(spec: &ViewSpec) -> Result<CompiledView, String> {
    compile_view_limited(spec, None)
}
pub fn compile_view_limited(spec: &ViewSpec, limit: Option<usize>) -> Result<CompiledView, String> {
    let min_rank = match spec.min_level {
        None => None,
        Some(byte) => Some(rank(byte).ok_or_else(|| format!("bad level {}", byte as char))?),
    };
    let fold = spec.case_insensitive;
    let packages = spec
        .packages
        .iter()
        .map(|name| {
            if fold {
                ascii_lower(name.as_bytes())
            } else {
                name.as_bytes().to_vec()
            }
        })
        .collect();
    let mut columns = Vec::with_capacity(spec.columns.len());
    for (idx, text) in &spec.columns {
        columns.push((*idx, compile_query_limited(text, fold, limit)?));
    }
    Ok(CompiledView {
        show: compile_query_limited(&spec.show, fold, limit)?,
        hide: compile_query_limited(&spec.hide, fold, limit)?,
        columns,
        packages,
        fold,
        min_rank,
    })
}

pub fn compile_query(text: &str, fold: bool) -> Result<Query, String> {
    compile_query_limited(text, fold, None)
}
pub fn regex_terms(text: &str) -> usize {
    text.split('|')
        .filter(|part| part.bytes().any(|b| META.contains(&b)))
        .count()
}
pub fn compile_query_limited(
    text: &str,
    fold: bool,
    limit: Option<usize>,
) -> Result<Query, String> {
    let mut terms = Vec::new();
    if text.is_empty() {
        return Ok(Query { terms });
    }
    for piece in text.split('|') {
        if piece.is_empty() {
            continue;
        }
        if piece.bytes().any(|b| META.contains(&b)) {
            let mut builder = regex::bytes::RegexBuilder::new(piece);
            if let Some(bytes) = limit {
                builder.size_limit(bytes / 2).dfa_size_limit(bytes / 2);
            }
            let re = builder
                .unicode(false)
                .case_insensitive(fold)
                .build()
                .map_err(|err| err.to_string())?;
            terms.push(Term::Regex(re));
        } else if fold {
            terms.push(Term::Literal {
                needle: ascii_lower(piece.as_bytes()),
                fold: true,
            });
        } else {
            terms.push(Term::Literal {
                needle: piece.as_bytes().to_vec(),
                fold: false,
            });
        }
    }
    Ok(Query { terms })
}

fn query_hit(query: &Query, hay: &[u8]) -> bool {
    if query.terms.is_empty() {
        return false;
    }
    query.terms.iter().any(|term| term_hit(term, hay))
}

fn term_hit(term: &Term, hay: &[u8]) -> bool {
    match term {
        Term::Literal {
            needle,
            fold: false,
        } => find_sub(hay, needle),
        Term::Literal { needle, fold: true } => hay
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle)),
        Term::Regex(re) => re.is_match(hay),
    }
}

fn find_sub(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|window| window == needle)
}

fn ascii_lower(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .map(|b| match b {
            b'A'..=b'Z' => b + 32,
            _ => *b,
        })
        .collect()
}

pub fn rank(level: u8) -> Option<u8> {
    match level {
        b'V' => Some(1),
        b'D' => Some(2),
        b'I' => Some(3),
        b'W' => Some(4),
        b'E' => Some(5),
        b'F' => Some(6),
        _ => None,
    }
}

/// 裁判对答案用的。方案的计时路径不要调用它。
pub fn keeps(view: &CompiledView, row: &LogRow, processes: &HashMap<u32, String>) -> bool {
    keeps_fields(
        view,
        &row.line,
        |i| row.fields.get(i).map(Vec::as_slice),
        row.level,
        row.pid
            .and_then(|pid| processes.get(&pid))
            .map(String::as_str),
    )
}

/// Apply the same predicate to borrowed display fields of a single source row.
pub fn keeps_fields<'a>(
    view: &CompiledView,
    raw: &[u8],
    field: impl Fn(usize) -> Option<&'a [u8]>,
    level: Option<u8>,
    process: Option<&str>,
) -> bool {
    (view.show.terms.is_empty() || query_hit(&view.show, raw))
        && !query_hit(&view.hide, raw)
        && view
            .columns
            .iter()
            .all(|(i, q)| field(*i).is_some_and(|bytes| query_hit(q, bytes)))
        && (view.packages.is_empty()
            || process.is_some_and(|p| {
                view.packages.iter().any(|name| {
                    if view.fold {
                        p.as_bytes().eq_ignore_ascii_case(name)
                    } else {
                        p.as_bytes() == name
                    }
                })
            }))
        && view
            .min_rank
            .is_none_or(|min| level.is_none_or(|b| rank(b).is_some_and(|r| r >= min)))
}

impl Query {
    pub fn matches(&self, bytes: &[u8]) -> bool {
        query_hit(self, bytes)
    }

    /// Literal terms may overlap. Keep byte offsets, including matches inside a UTF-8 scalar.
    pub fn visit_spans<E>(
        &self,
        bytes: &[u8],
        mut emit: impl FnMut(std::ops::Range<usize>) -> Result<(), E>,
    ) -> Result<(), E> {
        for term in &self.terms {
            match term {
                Term::Regex(re) => {
                    for m in re.find_iter(bytes) {
                        emit(m.start()..m.end())?;
                    }
                }
                Term::Literal { needle, fold } => {
                    for (i, w) in bytes.windows(needle.len()).enumerate() {
                        if if *fold {
                            w.eq_ignore_ascii_case(needle)
                        } else {
                            w == needle
                        } {
                            emit(i..i + needle.len())?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn race_row(index: u32) -> LogRow {
    let level = b"VDIWEF"[(index as usize) % 6];
    let mut line = format!("L {index} ");
    if index % 3 == 0 {
        line.push_str("Caught ");
    }
    if index % 5 == 0 {
        line.push_str("alpha ");
    }
    line.push_str("tail");
    LogRow {
        line: line.into_bytes(),
        fields: Vec::new(),
        level: Some(level),
        pid: Some(index % 7),
    }
}

pub trait View: Sized {
    fn open() -> Self;
    fn set_rows(&mut self, rows: &[LogRow]);
    fn set_processes(&mut self, map: &[(u32, String)]);
    fn set_view(&mut self, spec: &ViewSpec) -> Result<(), String>;
    fn kept(&self) -> &[u64];
    fn set_cursor(&mut self, line: Option<u64>);
    fn cursor(&self) -> Option<u64>;
    fn set_find(&mut self, text: &str, case_insensitive: bool) -> Result<(), String>;
    fn find_next(&mut self) -> Option<u64>;
    fn find_prev(&mut self) -> Option<u64>;
    fn save_preset(&mut self, name: &str);
    fn load_preset(&mut self, name: &str) -> Result<(), String>;
    fn save_view_file(&self, path: &Path, bookmarks: &[u64]) -> Result<(), String>;
    fn load_view_file(&mut self, path: &Path) -> Result<Vec<u64>, String>;
}

pub fn check_view<V: View>(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let rows = vec![
        LogRow {
            line: b"Caught window hello".to_vec(),
            fields: vec![b"Tag".to_vec(), b"hello".to_vec()],
            level: Some(b'I'),
            pid: Some(7),
        },
        LogRow {
            line: b"Caught alpha".to_vec(),
            fields: vec![b"Tag".to_vec(), b"nope".to_vec()],
            level: Some(b'D'),
            pid: Some(7),
        },
        LogRow {
            line: b"other".to_vec(),
            fields: vec![b"Tag".to_vec()],
            level: None,
            pid: None,
        },
        LogRow {
            line: b"caught tail hello".to_vec(),
            fields: vec![b"Tag".to_vec(), b"hello".to_vec()],
            level: Some(b'W'),
            pid: Some(8),
        },
        LogRow {
            line: "caf\u{e9}".as_bytes().to_vec(),
            fields: vec![],
            level: Some(b'E'),
            pid: Some(7),
        },
    ];
    let mut view = V::open();
    view.set_rows(&rows);
    view.set_processes(&[(7, "App".into()), (7, "app".into()), (9, "other".into())]);

    view.set_view(&ViewSpec {
        show: "Caught|window".into(),
        hide: "alpha".into(),
        ..ViewSpec::default()
    })?;
    expect_kept(&view, &[0])?;

    view.set_view(&ViewSpec {
        show: "caught".into(),
        case_insensitive: true,
        ..ViewSpec::default()
    })?;
    expect_kept(&view, &[0, 1, 3])?;

    view.set_view(&ViewSpec {
        show: "\u{c9}".into(),
        case_insensitive: true,
        ..ViewSpec::default()
    })?;
    expect_kept(&view, &[])?;

    view.set_view(&ViewSpec {
        columns: vec![(0, "Tag".into()), (1, "hello".into())],
        min_level: Some(b'I'),
        ..ViewSpec::default()
    })?;
    expect_kept(&view, &[0, 3])?;

    view.set_view(&ViewSpec {
        packages: vec!["App".into()],
        ..ViewSpec::default()
    })?;
    expect_kept(&view, &[])?;
    view.set_view(&ViewSpec {
        packages: vec!["App".into()],
        case_insensitive: true,
        ..ViewSpec::default()
    })?;
    expect_kept(&view, &[0, 1, 4])?;

    view.set_view(&ViewSpec {
        min_level: Some(b'I'),
        ..ViewSpec::default()
    })?;
    expect_kept(&view, &[0, 2, 3, 4])?;

    match view.set_view(&ViewSpec {
        show: "(".into(),
        ..ViewSpec::default()
    }) {
        Err(err) if !err.is_empty() => {}
        other => return Err(format!("bad regex: {other:?}")),
    }
    expect_kept(&view, &[0, 2, 3, 4])?;

    view.set_find("hello", false)?;
    view.set_cursor(None);
    if view.find_next() != Some(0) || view.cursor() != Some(0) {
        return Err(format!("find_next {:?}", view.cursor()));
    }
    if view.find_next() != Some(3) {
        return Err("second find_next".into());
    }
    if view.find_next().is_some() {
        return Err("find wrapped".into());
    }
    if view.find_prev() != Some(0) {
        return Err("find_prev".into());
    }
    view.set_cursor(Some(0));
    if view.find_prev().is_some() {
        return Err("find_prev wrapped".into());
    }
    match view.set_find("(", false) {
        Err(err) if !err.is_empty() => {}
        other => return Err(format!("bad find: {other:?}")),
    }
    if view.find_next() != Some(3) {
        return Err("failed find replaced the previous one".into());
    }

    view.save_preset("wide");
    view.set_view(&ViewSpec {
        show: "other".into(),
        ..ViewSpec::default()
    })?;
    expect_kept(&view, &[2])?;
    view.load_preset("wide")?;
    expect_kept(&view, &[0, 2, 3, 4])?;
    match view.load_preset("missing") {
        Err(err) if !err.is_empty() => {}
        other => return Err(format!("missing preset: {other:?}")),
    }
    expect_kept(&view, &[0, 2, 3, 4])?;

    let path = dir.join("view.txt");
    view.save_view_file(&path, &[3, 1, 1])?;
    let saved = fs::read(&path).map_err(|e| e.to_string())?;
    for unrepresentable in ["first\nbookmark 9", "last\r"] {
        view.set_view(&ViewSpec { show: unrepresentable.into(), ..ViewSpec::default() })?;
        if view.save_view_file(&path, &[]).is_ok() {
            return Err("saved a filter that cannot be read back".into());
        }
        if fs::read(&path).map_err(|e| e.to_string())? != saved {
            return Err("failed save replaced the existing view file".into());
        }
    }
    let mut other = V::open();
    other.set_rows(&rows);
    other.set_processes(&[(7, "app".into())]);
    let marks = other.load_view_file(&path)?;
    if marks != vec![1, 3] {
        return Err(format!("bookmarks {marks:?}"));
    }
    expect_kept(&other, &[0, 2, 3, 4])?;
    Ok(())
}

fn expect_kept<V: View>(view: &V, expect: &[u64]) -> Result<(), String> {
    if view.kept() != expect {
        return Err(format!("kept {:?} != {expect:?}", view.kept()));
    }
    Ok(())
}

pub struct ViewScore {
    pub score_ns: u128,
    pub kept: u64,
}

pub fn run_view_race<V: View>(name: &str, dir: &Path) -> Result<ViewScore, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let rows: Vec<LogRow> = (0..RACE_LINES).map(race_row).collect();
    let spec = ViewSpec {
        show: "Caught".into(),
        hide: "alpha".into(),
        min_level: Some(b'I'),
        ..ViewSpec::default()
    };
    let compiled = compile_view(&spec)?;
    let processes = HashMap::new();
    let expect: Vec<u64> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| keeps(&compiled, row, &processes))
        .map(|(i, _)| i as u64)
        .collect();

    let mut view = V::open();
    view.set_rows(&rows);
    let started = Instant::now();
    view.set_view(&spec)?;
    let mut sum = 0u64;
    for idx in view.kept() {
        sum = sum.wrapping_mul(131).wrapping_add(*idx);
    }
    let score_ns = started.elapsed().as_nanos();
    std::hint::black_box(sum);
    if view.kept() != expect.as_slice() {
        return Err(format!(
            "kept {} lines, want {}",
            view.kept().len(),
            expect.len()
        ));
    }
    let score = ViewScore {
        score_ns,
        kept: expect.len() as u64,
    };
    let sample = sample_from_elapsed(
        "view",
        name,
        rows.iter().map(|row| row.line.len() as u64).sum(),
        RACE_LINES as u64,
        1,
        score.score_ns,
        "view",
        &format!("kept={}", score.kept),
    );
    write_report(&dir.join("results.json"), &Machine::current(), &[sample]).map_err(|e| e.to_string())?;
    Ok(score)
}

pub fn write_view_file(path: &Path, spec: &ViewSpec, bookmarks: &[u64]) -> Result<(), String> {
    let mut values = [&spec.show, &spec.hide].into_iter()
        .chain(spec.columns.iter().map(|(_, text)| text))
        .chain(&spec.packages);
    if values.any(|value| value.contains('\n') || value.ends_with('\r')) {
        return Err("view file values must fit on a single line without a trailing CR".into());
    }
    if spec.min_level.is_some_and(|level| rank(level).is_none()) {
        return Err("invalid minimum level".into());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut file = fs::File::create(path).map_err(|e| e.to_string())?;
    writeln!(file, "show {}", spec.show).map_err(|e| e.to_string())?;
    writeln!(file, "hide {}", spec.hide).map_err(|e| e.to_string())?;
    writeln!(file, "case {}", u8::from(spec.case_insensitive)).map_err(|e| e.to_string())?;
    match spec.min_level {
        Some(level) => writeln!(file, "level {}", level as char).map_err(|e| e.to_string())?,
        None => writeln!(file, "level").map_err(|e| e.to_string())?,
    }
    for (idx, text) in &spec.columns {
        writeln!(file, "column {idx} {text}").map_err(|e| e.to_string())?;
    }
    for name in &spec.packages {
        writeln!(file, "package {name}").map_err(|e| e.to_string())?;
    }
    let mut marks = bookmarks.to_vec();
    marks.sort_unstable();
    marks.dedup();
    for mark in marks {
        writeln!(file, "bookmark {mark}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn read_view_file(path: &Path) -> Result<(ViewSpec, Vec<u64>), String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut spec = ViewSpec::default();
    let mut marks = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let (key, value) = match line.split_once(' ') {
            Some((key, value)) => (key, value),
            None => (line.as_str(), ""),
        };
        match key {
            "show" => spec.show = value.to_string(),
            "hide" => spec.hide = value.to_string(),
            "case" => {
                spec.case_insensitive = match value {
                    "0" => false,
                    "1" => true,
                    _ => return Err(format!("bad case {value}")),
                }
            }
            "level" => {
                spec.min_level = match value.as_bytes() {
                    [] => None,
                    [byte] if rank(*byte).is_some() => Some(*byte),
                    _ => return Err(format!("bad level {value}")),
                }
            }
            "column" => {
                let (idx, text) = value.split_once(' ').ok_or_else(|| format!("bad column {value}"))?;
                let idx = idx.parse::<usize>().map_err(|e| e.to_string())?;
                spec.columns.push((idx, text.to_string()));
            }
            "package" => spec.packages.push(value.to_string()),
            "bookmark" => {
                marks.push(value.parse::<u64>().map_err(|e| e.to_string())?);
            }
            _ => return Err(format!("unknown key {key}")),
        }
    }
    marks.sort_unstable();
    marks.dedup();
    Ok((spec, marks))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ref {
        rows: Vec<LogRow>,
        processes: HashMap<u32, String>,
        spec: ViewSpec,
        compiled: CompiledView,
        kept: Vec<u64>,
        cursor: Option<u64>,
        find: Query,
        presets: HashMap<String, ViewSpec>,
    }

    impl Ref {
        fn recompute(&mut self) -> Result<(), String> {
            let compiled = compile_view(&self.spec)?;
            self.kept = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| keeps(&compiled, row, &self.processes))
                .map(|(i, _)| i as u64)
                .collect();
            self.compiled = compiled;
            Ok(())
        }
    }

    impl View for Ref {
        fn open() -> Self {
            let spec = ViewSpec::default();
            let compiled = compile_view(&spec).unwrap();
            Self {
                rows: Vec::new(),
                processes: HashMap::new(),
                spec,
                compiled,
                kept: Vec::new(),
                cursor: None,
                find: compile_query("", false).unwrap(),
                presets: HashMap::new(),
            }
        }
        fn set_rows(&mut self, rows: &[LogRow]) {
            self.rows = rows.to_vec();
            self.kept = (0..self.rows.len() as u64).collect();
            let _ = self.recompute();
        }
        fn set_processes(&mut self, map: &[(u32, String)]) {
            self.processes.clear();
            for (pid, name) in map {
                self.processes.insert(*pid, name.clone());
            }
            let _ = self.recompute();
        }
        fn set_view(&mut self, spec: &ViewSpec) -> Result<(), String> {
            let compiled = compile_view(spec)?;
            self.spec = spec.clone();
            self.compiled = compiled;
            self.recompute()
        }
        fn kept(&self) -> &[u64] {
            &self.kept
        }
        fn set_cursor(&mut self, line: Option<u64>) {
            self.cursor = line;
        }
        fn cursor(&self) -> Option<u64> {
            self.cursor
        }
        fn set_find(&mut self, text: &str, case_insensitive: bool) -> Result<(), String> {
            self.find = compile_query(text, case_insensitive)?;
            Ok(())
        }
        fn find_next(&mut self) -> Option<u64> {
            let found = self.kept.iter().copied().find(|idx| {
                self.cursor.is_none_or(|cursor| *idx > cursor)
                    && query_hit(&self.find, &self.rows[*idx as usize].line)
            });
            if found.is_some() {
                self.cursor = found;
            }
            found
        }
        fn find_prev(&mut self) -> Option<u64> {
            let found = self.kept.iter().copied().rev().find(|idx| {
                self.cursor.is_some_and(|cursor| *idx < cursor)
                    && query_hit(&self.find, &self.rows[*idx as usize].line)
            });
            if found.is_some() {
                self.cursor = found;
            }
            found
        }
        fn save_preset(&mut self, name: &str) {
            self.presets.insert(name.to_string(), self.spec.clone());
        }
        fn load_preset(&mut self, name: &str) -> Result<(), String> {
            let spec = self
                .presets
                .get(name)
                .cloned()
                .ok_or_else(|| format!("missing preset {name}"))?;
            self.set_view(&spec)
        }
        fn save_view_file(&self, path: &Path, bookmarks: &[u64]) -> Result<(), String> {
            write_view_file(path, &self.spec, bookmarks)
        }
        fn load_view_file(&mut self, path: &Path) -> Result<Vec<u64>, String> {
            let (spec, marks) = read_view_file(path)?;
            self.set_view(&spec)?;
            Ok(marks)
        }
    }

    #[test]
    fn oracle_and_race() {
        let dir = std::env::temp_dir().join(format!("logbat-view-{}", std::process::id()));
        check_view::<Ref>(&dir).unwrap();
        let score = run_view_race::<Ref>("ref", &dir).unwrap();
        assert!(score.score_ns > 0);
        assert!(score.kept > 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
