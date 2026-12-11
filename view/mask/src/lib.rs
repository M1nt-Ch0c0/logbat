//! 过滤竞速：级别位图。
//!
//! `set_rows` 按 `V D I W E F` 各做一张位图，没有级别的行单独记。
//! `set_view` 把不低于阈值的级别位图和「没有级别」的位图并起来，排除其余行，
//! 只在剩下的行里做显示、隐藏、列条件和包名，不再逐行判断级别。

#![deny(unsafe_code)]

use std::collections::HashMap;
use std::path::Path;

use logbat_view::{LogRow, View, ViewSpec};
use regex::bytes::Regex;

const META: &[u8] = b".[]{}()*+?^$\\";

enum TermKind {
    Lit { needle: Vec<u8>, fold: bool },
    Regex(Regex),
}

struct Term {
    kind: TermKind,
}

struct Query {
    terms: Vec<Term>,
}

struct Compiled {
    show: Query,
    hide: Query,
    columns: Vec<(usize, Query)>,
    packages: Vec<Vec<u8>>,
    fold: bool,
    min_rank: Option<u8>,
}

struct ProcName {
    raw: Vec<u8>,
    fold: Vec<u8>,
}

struct Store {
    nrows: usize,
    line_bytes: Vec<u8>,
    line_fold: Vec<u8>,
    line_off: Vec<usize>,
    field_bytes: Vec<u8>,
    field_off: Vec<usize>,
    row_fields: Vec<usize>,
    pids: Vec<Option<u32>>,
    /// 下标 1..=6 对应 `V D I W E F`。0 不用。
    rank_bits: [Vec<u64>; 7],
    /// 没有级别的行。有级别但字节不是 `VDIWEF` 的行不在任何位图里。
    no_level: Vec<u64>,
    procs: HashMap<u32, ProcName>,
}

pub struct Mask {
    store: Store,
    /// `set_view` 里并出来的「级别够或没有级别」位图。
    mask: Vec<u64>,
    spec: ViewSpec,
    compiled: Compiled,
    kept: Vec<u64>,
    cursor: Option<u64>,
    find: Query,
    presets: HashMap<String, ViewSpec>,
    scratch: Vec<u8>,
}

impl Mask {
    fn recompute(&mut self) {
        self.kept.clear();
        let nrows = self.store.nrows;
        if nrows == 0 {
            return;
        }
        let min_rank = self.compiled.min_rank;
        if let Some(min_rank) = min_rank {
            fill_mask(&self.store, min_rank, &mut self.mask);
        }
        let mask = min_rank.map(|_| self.mask.as_slice());
        if self.compiled.columns.is_empty()
            && self.compiled.packages.is_empty()
            && lits_only(&self.compiled.show)
            && lits_only(&self.compiled.hide)
        {
            scan_lits(
                nrows,
                mask,
                &self.store,
                &self.compiled.show,
                &self.compiled.hide,
                self.compiled.fold,
                &mut self.kept,
            );
        } else {
            scan_general(
                nrows,
                mask,
                &self.store,
                &self.compiled,
                &mut self.kept,
                &mut self.scratch,
            );
        }
    }
}

fn fill_mask(store: &Store, min_rank: u8, mask: &mut Vec<u64>) {
    mask.clear();
    mask.extend_from_slice(&store.no_level);
    for rank in usize::from(min_rank)..=6 {
        for (dst, src) in mask.iter_mut().zip(store.rank_bits[rank].iter()) {
            *dst |= *src;
        }
    }
}

fn lits_only(query: &Query) -> bool {
    query
        .terms
        .iter()
        .all(|term| matches!(term.kind, TermKind::Lit { .. }))
}

fn lone_needle(query: &Query) -> Option<&[u8]> {
    match query.terms.as_slice() {
        [Term {
            kind: TermKind::Lit { needle, .. },
        }] => Some(needle.as_slice()),
        _ => None,
    }
}

fn scan_lits(
    nrows: usize,
    mask: Option<&[u64]>,
    store: &Store,
    show: &Query,
    hide: &Query,
    fold: bool,
    kept: &mut Vec<u64>,
) {
    let bytes = if fold {
        store.line_fold.as_slice()
    } else {
        store.line_bytes.as_slice()
    };
    let off = store.line_off.as_slice();
    if show.terms.is_empty() && hide.terms.is_empty() {
        push_level_rows(nrows, mask, kept);
        return;
    }
    if let (Some(show_needle), Some(hide_needle)) = (lone_needle(show), lone_needle(hide)) {
        scan_show_hide(nrows, mask, bytes, off, show_needle, hide_needle, kept);
        return;
    }
    for_rows(nrows, mask, |idx| {
        let hay = &bytes[off[idx]..off[idx + 1]];
        if lits_keep(show, hide, hay) {
            kept.push(idx as u64);
        }
    });
}

fn push_level_rows(nrows: usize, mask: Option<&[u64]>, kept: &mut Vec<u64>) {
    if let Some(words) = mask {
        for (wi, mut word) in words.iter().copied().enumerate() {
            let base = (wi * 64) as u64;
            while word != 0 {
                kept.push(base + u64::from(word.trailing_zeros()));
                word &= word - 1;
            }
        }
    } else {
        kept.extend(0..nrows as u64);
    }
}

fn scan_show_hide(
    nrows: usize,
    mask: Option<&[u64]>,
    bytes: &[u8],
    off: &[usize],
    show: &[u8],
    hide: &[u8],
    kept: &mut Vec<u64>,
) {
    if let Some(words) = mask {
        for (wi, mut word) in words.iter().copied().enumerate() {
            let base = wi * 64;
            while word != 0 {
                let idx = base + word.trailing_zeros() as usize;
                word &= word - 1;
                let hay = &bytes[off[idx]..off[idx + 1]];
                if contains_bytes(hay, show) && !contains_bytes(hay, hide) {
                    kept.push(idx as u64);
                }
            }
        }
    } else {
        for idx in 0..nrows {
            let hay = &bytes[off[idx]..off[idx + 1]];
            if contains_bytes(hay, show) && !contains_bytes(hay, hide) {
                kept.push(idx as u64);
            }
        }
    }
}

fn lits_keep(show: &Query, hide: &Query, hay: &[u8]) -> bool {
    if !show.terms.is_empty() && !show.terms.iter().any(|term| lit_contains(term, hay)) {
        return false;
    }
    !hide.terms.iter().any(|term| lit_contains(term, hay))
}

fn lit_contains(term: &Term, hay: &[u8]) -> bool {
    match &term.kind {
        TermKind::Lit { needle, .. } => contains_bytes(hay, needle),
        TermKind::Regex(_) => false,
    }
}

fn scan_general(
    nrows: usize,
    mask: Option<&[u64]>,
    store: &Store,
    compiled: &Compiled,
    kept: &mut Vec<u64>,
    scratch: &mut Vec<u8>,
) {
    for_rows(nrows, mask, |idx| {
        if row_keep(store, compiled, idx, scratch) {
            kept.push(idx as u64);
        }
    });
}

fn for_rows(nrows: usize, mask: Option<&[u64]>, mut f: impl FnMut(usize)) {
    if let Some(words) = mask {
        for (wi, mut word) in words.iter().copied().enumerate() {
            let base = wi * 64;
            while word != 0 {
                let idx = base + word.trailing_zeros() as usize;
                word &= word - 1;
                f(idx);
            }
        }
    } else {
        for idx in 0..nrows {
            f(idx);
        }
    }
}

fn row_keep(store: &Store, compiled: &Compiled, idx: usize, scratch: &mut Vec<u8>) -> bool {
    if !compiled.show.terms.is_empty() && !query_hit_line(&compiled.show, store, idx) {
        return false;
    }
    if query_hit_line(&compiled.hide, store, idx) {
        return false;
    }
    for (col, query) in &compiled.columns {
        let Some(field) = field_at(store, idx, *col) else {
            return false;
        };
        if !query_hit_field(query, field, scratch) {
            return false;
        }
    }
    if compiled.packages.is_empty() {
        return true;
    }
    let Some(pid) = store.pids[idx] else {
        return false;
    };
    let Some(proc_name) = store.procs.get(&pid) else {
        return false;
    };
    let got = if compiled.fold {
        proc_name.fold.as_slice()
    } else {
        proc_name.raw.as_slice()
    };
    compiled.packages.iter().any(|want| want.as_slice() == got)
}

fn query_hit_line(query: &Query, store: &Store, idx: usize) -> bool {
    if query.terms.is_empty() {
        return false;
    }
    let start = store.line_off[idx];
    let end = store.line_off[idx + 1];
    let raw = &store.line_bytes[start..end];
    let folded = &store.line_fold[start..end];
    query.terms.iter().any(|term| term_hit(term, raw, folded))
}

fn term_hit(term: &Term, raw: &[u8], folded: &[u8]) -> bool {
    match &term.kind {
        TermKind::Lit { needle, fold: false } => contains_bytes(raw, needle),
        TermKind::Lit { needle, fold: true } => contains_bytes(folded, needle),
        TermKind::Regex(re) => re.is_match(raw),
    }
}

fn query_hit_field(query: &Query, field: &[u8], scratch: &mut Vec<u8>) -> bool {
    if query.terms.is_empty() {
        return false;
    }
    let needs_fold = query
        .terms
        .iter()
        .any(|term| matches!(term.kind, TermKind::Lit { fold: true, .. }));
    if needs_fold {
        scratch.clear();
        scratch.extend(field.iter().copied().map(ascii_lower_byte));
    }
    query.terms.iter().any(|term| match &term.kind {
        TermKind::Lit { needle, fold: false } => contains_bytes(field, needle),
        TermKind::Lit { needle, fold: true } => contains_bytes(scratch, needle),
        TermKind::Regex(re) => re.is_match(field),
    })
}

fn field_at(store: &Store, row: usize, col: usize) -> Option<&[u8]> {
    let start = store.row_fields[row];
    let end = store.row_fields[row + 1];
    let fi = start.checked_add(col)?;
    if fi >= end {
        return None;
    }
    let byte_start = store.field_off[fi];
    let byte_end = store.field_off[fi + 1];
    Some(&store.field_bytes[byte_start..byte_end])
}

#[inline(always)]
fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    let m = needle.len();
    let n = hay.len();
    if m == 0 || n < m {
        return false;
    }
    let last = m - 1;
    let n0 = needle[0];
    let nl = needle[last];
    let max = n - m;
    let mut i = 0;
    while i <= max {
        if hay[i] == n0
            && hay[i + last] == nl
            && (m <= 2 || hay[i + 1..i + last] == needle[1..last])
        {
            return true;
        }
        i += 1;
    }
    false
}

#[inline(always)]
fn ascii_lower_byte(byte: u8) -> u8 {
    match byte {
        b'A'..=b'Z' => byte + 32,
        _ => byte,
    }
}

fn ascii_lower(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().copied().map(ascii_lower_byte).collect()
}

fn compile_spec(spec: &ViewSpec) -> Result<Compiled, String> {
    let min_rank = match spec.min_level {
        None => None,
        Some(byte) => Some(
            logbat_view::rank(byte).ok_or_else(|| format!("bad level {}", byte as char))?,
        ),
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
        columns.push((*idx, compile_query(text, fold)?));
    }
    Ok(Compiled {
        show: compile_query(&spec.show, fold)?,
        hide: compile_query(&spec.hide, fold)?,
        columns,
        packages,
        fold,
        min_rank,
    })
}

fn compile_query(text: &str, fold: bool) -> Result<Query, String> {
    let mut terms = Vec::new();
    if text.is_empty() {
        return Ok(Query { terms });
    }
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
            terms.push(Term {
                kind: TermKind::Regex(re),
            });
        } else if fold {
            terms.push(Term {
                kind: TermKind::Lit {
                    needle: ascii_lower(piece.as_bytes()),
                    fold: true,
                },
            });
        } else {
            terms.push(Term {
                kind: TermKind::Lit {
                    needle: piece.as_bytes().to_vec(),
                    fold: false,
                },
            });
        }
    }
    Ok(Query { terms })
}

fn empty_store() -> Store {
    Store {
        nrows: 0,
        line_bytes: Vec::new(),
        line_fold: Vec::new(),
        line_off: vec![0],
        field_bytes: Vec::new(),
        field_off: vec![0],
        row_fields: vec![0],
        pids: Vec::new(),
        rank_bits: std::array::from_fn(|_| Vec::new()),
        no_level: Vec::new(),
        procs: HashMap::new(),
    }
}

impl View for Mask {
    fn open() -> Self {
        let spec = ViewSpec::default();
        let compiled = compile_spec(&spec).expect("default view");
        Self {
            store: empty_store(),
            mask: Vec::new(),
            spec,
            compiled,
            kept: Vec::new(),
            cursor: None,
            find: Query { terms: Vec::new() },
            presets: HashMap::new(),
            scratch: Vec::new(),
        }
    }

    fn set_rows(&mut self, rows: &[LogRow]) {
        let n = rows.len();
        let nwords = n.div_ceil(64);
        let mut line_bytes = Vec::new();
        let mut line_fold = Vec::new();
        let mut line_off = Vec::with_capacity(n + 1);
        line_off.push(0);
        let mut field_bytes = Vec::new();
        let mut field_off = Vec::new();
        field_off.push(0);
        let mut row_fields = Vec::with_capacity(n + 1);
        row_fields.push(0);
        let mut pids = Vec::with_capacity(n);
        let mut rank_bits: [Vec<u64>; 7] = std::array::from_fn(|_| vec![0u64; nwords]);
        let mut no_level = vec![0u64; nwords];

        for (i, row) in rows.iter().enumerate() {
            line_bytes.extend_from_slice(&row.line);
            line_fold.extend(row.line.iter().copied().map(ascii_lower_byte));
            line_off.push(line_bytes.len());
            for field in &row.fields {
                field_bytes.extend_from_slice(field);
                field_off.push(field_bytes.len());
            }
            row_fields.push(field_off.len() - 1);
            pids.push(row.pid);
            let bit = 1u64 << (i % 64);
            let word = i / 64;
            match row.level {
                None => no_level[word] |= bit,
                Some(level) => {
                    if let Some(rank) = logbat_view::rank(level) {
                        rank_bits[rank as usize][word] |= bit;
                    }
                }
            }
        }

        self.store.nrows = n;
        self.store.line_bytes = line_bytes;
        self.store.line_fold = line_fold;
        self.store.line_off = line_off;
        self.store.field_bytes = field_bytes;
        self.store.field_off = field_off;
        self.store.row_fields = row_fields;
        self.store.pids = pids;
        self.store.rank_bits = rank_bits;
        self.store.no_level = no_level;
        self.mask.clear();
        self.mask.reserve(nwords);
        self.kept.clear();
        self.kept.reserve(n);
        self.recompute();
    }

    fn set_processes(&mut self, map: &[(u32, String)]) {
        self.store.procs.clear();
        for (pid, name) in map {
            let raw = name.as_bytes().to_vec();
            let fold = ascii_lower(&raw);
            self.store.procs.insert(*pid, ProcName { raw, fold });
        }
        self.recompute();
    }

    fn set_view(&mut self, spec: &ViewSpec) -> Result<(), String> {
        let compiled = compile_spec(spec)?;
        self.spec = spec.clone();
        self.compiled = compiled;
        self.recompute();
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
        if self.find.terms.is_empty() {
            return None;
        }
        let start = self.cursor.map_or(0, |cursor| self.kept.partition_point(|&id| id <= cursor));
        let found = self.kept[start..].iter().copied().find(|&idx| query_hit_line(&self.find, &self.store, idx as usize))?;
        self.cursor = Some(found);
        Some(found)
    }

    fn find_prev(&mut self) -> Option<u64> {
        if self.find.terms.is_empty() {
            return None;
        }
        let cursor = self.cursor?;
        let end = self.kept.partition_point(|&id| id < cursor);
        let found = self.kept[..end].iter().rev().copied().find(|&idx| query_hit_line(&self.find, &self.store, idx as usize))?;
        self.cursor = Some(found);
        Some(found)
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
        logbat_view::write_view_file(path, &self.spec, bookmarks)
    }

    fn load_view_file(&mut self, path: &Path) -> Result<Vec<u64>, String> {
        let (spec, marks) = logbat_view::read_view_file(path)?;
        self.set_view(&spec)?;
        Ok(marks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_view::{compile_view, keeps};

    fn assert_same(mask: &Mask, rows: &[LogRow], procs: &HashMap<u32, String>, spec: &ViewSpec) {
        let compiled = compile_view(spec).unwrap();
        let expect: Vec<u64> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| keeps(&compiled, row, procs))
            .map(|(i, _)| i as u64)
            .collect();
        assert_eq!(mask.kept(), expect.as_slice(), "{spec:?}");
    }

    #[test]
    fn matches_oracle_and_check_view() {
        let dir = std::env::temp_dir().join(format!("logbat-view-mask-{}", std::process::id()));
        logbat_view::check_view::<Mask>(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let mut rows: Vec<LogRow> = (0..128).map(logbat_view::race_row).collect();
        rows.push(LogRow {
            line: b"".to_vec(),
            fields: vec![],
            level: None,
            pid: None,
        });
        rows.push(LogRow {
            line: b"X".to_vec(),
            fields: vec![b"a".to_vec()],
            level: Some(b'X'),
            pid: Some(1),
        });
        rows.push(LogRow {
            line: b"Caught".to_vec(),
            fields: vec![b"Tag".to_vec(), b"hello".to_vec(), b"z".to_vec()],
            level: Some(b'F'),
            pid: Some(1),
        });
        rows.push(LogRow {
            line: "CAF\u{c9}".as_bytes().to_vec(),
            fields: vec![],
            level: Some(b'V'),
            pid: Some(2),
        });
        rows.push(LogRow {
            line: b"alpha ALPHA Alpha".to_vec(),
            fields: vec![b"no".to_vec()],
            level: Some(b'i'),
            pid: Some(3),
        });
        rows.push(LogRow {
            line: b"keep me".to_vec(),
            fields: vec![b"only".to_vec()],
            level: Some(b'E'),
            pid: None,
        });
        rows.push(LogRow {
            line: b"pid zero".to_vec(),
            fields: vec![b"Tag".to_vec()],
            level: None,
            pid: Some(0),
        });

        let proc_list = vec![
            (1u32, "App".to_string()),
            (1, "app".to_string()),
            (2, "Other".to_string()),
            (0, "zero".to_string()),
        ];
        let mut procs = HashMap::new();
        for (pid, name) in &proc_list {
            procs.insert(*pid, name.clone());
        }

        let specs = [
            ViewSpec::default(),
            ViewSpec {
                show: "Caught|window".into(),
                hide: "alpha".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "caught".into(),
                case_insensitive: true,
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "\u{c9}".into(),
                case_insensitive: true,
                ..ViewSpec::default()
            },
            ViewSpec {
                min_level: Some(b'I'),
                ..ViewSpec::default()
            },
            ViewSpec {
                min_level: Some(b'V'),
                ..ViewSpec::default()
            },
            ViewSpec {
                min_level: Some(b'F'),
                ..ViewSpec::default()
            },
            ViewSpec {
                min_level: Some(b'W'),
                show: "tail".into(),
                hide: "alpha".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                columns: vec![(0, "Tag".into()), (1, "hello".into())],
                min_level: Some(b'I'),
                ..ViewSpec::default()
            },
            ViewSpec {
                columns: vec![(0, "".into())],
                ..ViewSpec::default()
            },
            ViewSpec {
                columns: vec![(3, "z".into())],
                ..ViewSpec::default()
            },
            ViewSpec {
                columns: vec![(0, "TAG".into())],
                case_insensitive: true,
                ..ViewSpec::default()
            },
            ViewSpec {
                columns: vec![(0, "T.g".into())],
                ..ViewSpec::default()
            },
            ViewSpec {
                packages: vec!["App".into()],
                ..ViewSpec::default()
            },
            ViewSpec {
                packages: vec!["App".into(), "Other".into()],
                case_insensitive: true,
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "a|b|c".into(),
                hide: "alpha|ALPHA".into(),
                case_insensitive: true,
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "Cau.ht".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "|Caught||window|".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                hide: "alpha".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "L".into(),
                min_level: Some(b'E'),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "caught|window".into(),
                hide: "alp.a".into(),
                case_insensitive: true,
                min_level: Some(b'D'),
                columns: vec![(0, "tag".into())],
                packages: vec!["app".into()],
                ..ViewSpec::default()
            },
        ];

        let mut mask = Mask::open();
        mask.set_rows(&[]);
        assert!(mask.kept().is_empty());
        mask.set_rows(&rows);
        mask.set_processes(&proc_list);
        for spec in &specs {
            mask.set_view(spec).unwrap();
            assert_same(&mask, &rows, &procs, spec);
        }

        let kept_before = mask.kept().to_vec();
        assert!(mask
            .set_view(&ViewSpec {
                show: "(".into(),
                ..ViewSpec::default()
            })
            .is_err());
        assert_eq!(mask.kept(), kept_before.as_slice());
        assert!(mask
            .set_view(&ViewSpec {
                min_level: Some(b'X'),
                ..ViewSpec::default()
            })
            .is_err());
        assert_eq!(mask.kept(), kept_before.as_slice());

        mask.set_find("", false).unwrap();
        mask.set_cursor(None);
        assert!(mask.find_next().is_none());
    }
}
