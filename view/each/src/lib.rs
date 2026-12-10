//! 逐行对照。每一行单独看显示、隐藏、列、包名和级别。
//! 规则见仓库根目录 `VIEW.md`。计时路径不调用 `keeps`。

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use logbat_view::{rank, LogRow, View, ViewSpec};
use regex::bytes::Regex;

const META: &[u8] = b".[]{}()*+?^$\\";

enum Term {
    Literal { needle: Vec<u8>, fold: bool },
    Regex(Regex),
}

struct Query {
    terms: Vec<Term>,
}

struct Filter {
    show: Query,
    hide: Query,
    columns: Vec<(usize, Query)>,
    packages: Vec<Vec<u8>>,
    fold: bool,
    min_rank: Option<u8>,
}

pub struct Each {
    rows: Vec<LogRow>,
    processes: HashMap<u32, String>,
    spec: ViewSpec,
    filter: Filter,
    kept: Vec<u64>,
    cursor: Option<u64>,
    find: Query,
    presets: HashMap<String, ViewSpec>,
}

impl Each {
    fn rebuild(&mut self) {
        self.kept.clear();
        for (index, row) in self.rows.iter().enumerate() {
            if row_kept(&self.filter, row, &self.processes) {
                self.kept.push(index as u64);
            }
        }
    }

    fn line_hit(&self, index: u64) -> bool {
        query_hit(&self.find, &self.rows[index as usize].line)
    }
}

impl View for Each {
    fn open() -> Self {
        let spec = ViewSpec::default();
        let filter = Filter::compile(&spec).expect("default view");
        Self {
            rows: Vec::new(),
            processes: HashMap::new(),
            spec,
            filter,
            kept: Vec::new(),
            cursor: None,
            find: compile_query("", false).expect("empty find"),
            presets: HashMap::new(),
        }
    }

    fn set_rows(&mut self, rows: &[LogRow]) {
        self.rows = rows.to_vec();
        self.rebuild();
    }

    fn set_processes(&mut self, map: &[(u32, String)]) {
        self.processes.clear();
        for (pid, name) in map {
            self.processes.insert(*pid, name.clone());
        }
        self.rebuild();
    }

    fn set_view(&mut self, spec: &ViewSpec) -> Result<(), String> {
        let filter = Filter::compile(spec)?;
        self.spec = spec.clone();
        self.filter = filter;
        self.rebuild();
        Ok(())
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
        let found = self.kept.iter().copied().find(|index| {
            self.cursor.is_none_or(|cursor| *index > cursor) && self.line_hit(*index)
        });
        if found.is_some() {
            self.cursor = found;
        }
        found
    }

    fn find_prev(&mut self) -> Option<u64> {
        let found = self.kept.iter().copied().rev().find(|index| {
            self.cursor.is_some_and(|cursor| *index < cursor) && self.line_hit(*index)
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
        write_view(path, &self.spec, bookmarks)
    }

    fn load_view_file(&mut self, path: &Path) -> Result<Vec<u64>, String> {
        let (spec, marks) = read_view(path)?;
        self.set_view(&spec)?;
        Ok(marks)
    }
}

impl Filter {
    fn compile(spec: &ViewSpec) -> Result<Self, String> {
        let min_rank = match spec.min_level {
            None => None,
            Some(byte) => Some(rank(byte).ok_or_else(|| format!("bad level {}", byte as char))?),
        };
        let fold = spec.case_insensitive;
        let mut columns = Vec::with_capacity(spec.columns.len());
        for (index, text) in &spec.columns {
            columns.push((*index, compile_query(text, fold)?));
        }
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
        Ok(Self {
            show: compile_query(&spec.show, fold)?,
            hide: compile_query(&spec.hide, fold)?,
            columns,
            packages,
            fold,
            min_rank,
        })
    }
}

fn compile_query(text: &str, fold: bool) -> Result<Query, String> {
    let mut terms = Vec::new();
    if !text.is_empty() {
        for piece in text.split('|') {
            if piece.is_empty() {
                continue;
            }
            if piece.bytes().any(|byte| META.contains(&byte)) {
                let re = regex::bytes::RegexBuilder::new(piece)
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
    }
    Ok(Query { terms })
}

fn row_kept(filter: &Filter, row: &LogRow, processes: &HashMap<u32, String>) -> bool {
    if !filter.show.terms.is_empty() && !query_hit(&filter.show, &row.line) {
        return false;
    }
    if query_hit(&filter.hide, &row.line) {
        return false;
    }
    for (index, query) in &filter.columns {
        let Some(field) = row.fields.get(*index) else {
            return false;
        };
        if !query_hit(query, field) {
            return false;
        }
    }
    if !filter.packages.is_empty() {
        let Some(pid) = row.pid else {
            return false;
        };
        let Some(name) = processes.get(&pid) else {
            return false;
        };
        let folded;
        let got: &[u8] = if filter.fold {
            folded = ascii_lower(name.as_bytes());
            &folded
        } else {
            name.as_bytes()
        };
        if !filter.packages.iter().any(|want| want == got) {
            return false;
        }
    }
    if let Some(min) = filter.min_rank {
        if let Some(level) = row.level {
            match rank(level) {
                Some(got) if got >= min => {}
                _ => return false,
            }
        }
    }
    true
}

fn query_hit(query: &Query, hay: &[u8]) -> bool {
    query.terms.iter().any(|term| term_hit(term, hay))
}

fn term_hit(term: &Term, hay: &[u8]) -> bool {
    match term {
        Term::Literal { needle, fold: false } => contains_at(hay, needle, false),
        Term::Literal { needle, fold: true } => contains_at(hay, needle, true),
        Term::Regex(re) => re.is_match(hay),
    }
}

fn contains_at(hay: &[u8], needle: &[u8], fold: bool) -> bool {
    let width = needle.len();
    if width == 0 || hay.len() < width {
        return false;
    }
    hay.windows(width).any(|window| {
        if fold {
            window
                .iter()
                .zip(needle)
                .all(|(hay_byte, needle_byte)| ascii_fold(*hay_byte) == *needle_byte)
        } else {
            window == needle
        }
    })
}

fn ascii_fold(byte: u8) -> u8 {
    match byte {
        b'A'..=b'Z' => byte + 32,
        _ => byte,
    }
}

fn ascii_lower(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().copied().map(ascii_fold).collect()
}

fn write_view(path: &Path, spec: &ViewSpec, bookmarks: &[u64]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let mut file = fs::File::create(path).map_err(|err| err.to_string())?;
    writeln!(file, "show {}", spec.show).map_err(|err| err.to_string())?;
    writeln!(file, "hide {}", spec.hide).map_err(|err| err.to_string())?;
    writeln!(file, "case {}", u8::from(spec.case_insensitive)).map_err(|err| err.to_string())?;
    match spec.min_level {
        Some(level) => writeln!(file, "level {}", level as char).map_err(|err| err.to_string())?,
        None => writeln!(file, "level").map_err(|err| err.to_string())?,
    }
    for (index, text) in &spec.columns {
        writeln!(file, "column {index} {text}").map_err(|err| err.to_string())?;
    }
    for name in &spec.packages {
        writeln!(file, "package {name}").map_err(|err| err.to_string())?;
    }
    let mut marks = bookmarks.to_vec();
    marks.sort_unstable();
    marks.dedup();
    for mark in marks {
        writeln!(file, "bookmark {mark}").map_err(|err| err.to_string())?;
    }
    Ok(())
}

fn read_view(path: &Path) -> Result<(ViewSpec, Vec<u64>), String> {
    let file = fs::File::open(path).map_err(|err| err.to_string())?;
    let mut spec = ViewSpec::default();
    let mut marks = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|err| err.to_string())?;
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
                };
            }
            "level" => {
                spec.min_level = match value.as_bytes() {
                    [] => None,
                    [byte] if rank(*byte).is_some() => Some(*byte),
                    _ => return Err(format!("bad level {value}")),
                };
            }
            "column" => {
                let (index, text) = value
                    .split_once(' ')
                    .ok_or_else(|| format!("bad column {value}"))?;
                let index = index.parse::<usize>().map_err(|err| err.to_string())?;
                spec.columns.push((index, text.to_string()));
            }
            "package" => spec.packages.push(value.to_string()),
            "bookmark" => marks.push(value.parse::<u64>().map_err(|err| err.to_string())?),
            _ => return Err(format!("unknown key {key}")),
        }
    }
    marks.sort_unstable();
    marks.dedup();
    Ok((spec, marks))
}
