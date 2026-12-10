//! 先筛字面量。显示、隐藏、列条件里的纯子串用 `memchr` 在行缓冲里找候选。
//! 某一段是正则时，只对字面量候选或抽得出必现字节的行跑正则；抽不出就只扫无法先筛的行。
//! 全部都是子串时不编译正则。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use logbat_view::{LogRow, View, ViewSpec};
use memchr::memmem::Finder;
use regex::bytes::Regex;

const META: &[u8] = b".[]{}()*+?^$\\";

pub struct Prefilter {
    lines: Lines,
    processes: HashMap<u32, String>,
    spec: ViewSpec,
    compiled: Compiled,
    kept: Vec<u64>,
    cursor: Option<u64>,
    find: Query,
    presets: HashMap<String, ViewSpec>,
}

struct Lines {
    raw: Vec<u8>,
    fold: Vec<u8>,
    ends: Vec<usize>,
    /// 0 没有级别，1..=6 是 V D I W E F，255 是别的字节。
    ranks: Vec<u8>,
    pids: Vec<u32>,
    has_pid: Vec<u8>,
    field_index: Vec<usize>,
    field_ends: Vec<usize>,
    field_bytes: Vec<u8>,
}

impl Lines {
    fn empty() -> Self {
        Self {
            raw: Vec::new(),
            fold: Vec::new(),
            ends: Vec::new(),
            ranks: Vec::new(),
            pids: Vec::new(),
            has_pid: Vec::new(),
            field_index: vec![0],
            field_ends: Vec::new(),
            field_bytes: Vec::new(),
        }
    }

    fn n(&self) -> usize {
        self.ends.len()
    }

    fn span(&self, i: usize) -> (usize, usize) {
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        (start, self.ends[i])
    }

    fn raw_line(&self, i: usize) -> &[u8] {
        let (s, e) = self.span(i);
        &self.raw[s..e]
    }

    fn fold_line(&self, i: usize) -> &[u8] {
        let (s, e) = self.span(i);
        &self.fold[s..e]
    }

    fn field(&self, row: usize, idx: usize) -> Option<&[u8]> {
        let start = self.field_index[row];
        let end = self.field_index[row + 1];
        if idx >= end - start {
            return None;
        }
        let f = start + idx;
        let fs = if f == 0 { 0 } else { self.field_ends[f - 1] };
        let fe = self.field_ends[f];
        Some(&self.field_bytes[fs..fe])
    }
}

struct Compiled {
    show: Query,
    hide: Query,
    columns: Vec<(usize, Query)>,
    packages: Vec<Vec<u8>>,
    fold: bool,
    min_rank: Option<u8>,
}

struct Query {
    pieces: Vec<Piece>,
}

enum Piece {
    Lit(Lit),
    Re(ReTerm),
}

struct Lit {
    finder: Finder<'static>,
    len: usize,
    fold: bool,
}

struct ReTerm {
    re: Regex,
    needs: Vec<Lit>,
    fold: bool,
}

impl Lit {
    fn new(needle: &[u8], fold: bool) -> Self {
        let len = needle.len();
        let finder = Finder::new(needle).into_owned();
        Self { finder, len, fold }
    }
}

impl Query {
    fn empty() -> Self {
        Self { pieces: Vec::new() }
    }

    fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }
}

impl ReTerm {
    fn matches(&self, raw: &[u8], folded: &[u8]) -> bool {
        let pre = if self.fold { folded } else { raw };
        for need in &self.needs {
            if need.finder.find(pre).is_none() {
                return false;
            }
        }
        self.re.is_match(raw)
    }
}

impl Compiled {
    fn identity() -> Self {
        Self {
            show: Query::empty(),
            hide: Query::empty(),
            columns: Vec::new(),
            packages: Vec::new(),
            fold: false,
            min_rank: None,
        }
    }

    fn compile(spec: &ViewSpec) -> Result<Self, String> {
        let min_rank = match spec.min_level {
            None => None,
            Some(byte) => Some(level_rank(byte).ok_or_else(|| format!("bad level {}", byte as char))?),
        };
        let fold = spec.case_insensitive;
        let show = compile_query(&spec.show, fold)?;
        let hide = compile_query(&spec.hide, fold)?;
        let mut columns = Vec::with_capacity(spec.columns.len());
        for (idx, text) in &spec.columns {
            columns.push((*idx, compile_query(text, fold)?));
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
            show,
            hide,
            columns,
            packages,
            fold,
            min_rank,
        })
    }
}

impl Prefilter {
    fn recompute(&mut self) {
        self.kept = select(&self.lines, &self.compiled, &self.processes);
    }
}

impl View for Prefilter {
    fn open() -> Self {
        Self {
            lines: Lines::empty(),
            processes: HashMap::new(),
            spec: ViewSpec::default(),
            compiled: Compiled::identity(),
            kept: Vec::new(),
            cursor: None,
            find: Query::empty(),
            presets: HashMap::new(),
        }
    }

    fn set_rows(&mut self, rows: &[LogRow]) {
        let bytes: usize = rows.iter().map(|row| row.line.len()).sum();
        let mut lines = Lines {
            raw: Vec::with_capacity(bytes),
            fold: Vec::with_capacity(bytes),
            ends: Vec::with_capacity(rows.len()),
            ranks: Vec::with_capacity(rows.len()),
            pids: Vec::with_capacity(rows.len()),
            has_pid: Vec::with_capacity(rows.len()),
            field_index: Vec::with_capacity(rows.len() + 1),
            field_ends: Vec::new(),
            field_bytes: Vec::new(),
        };
        lines.field_index.push(0);
        for row in rows {
            lines.raw.extend_from_slice(&row.line);
            lines
                .fold
                .extend(row.line.iter().copied().map(ascii_lower_byte));
            lines.ends.push(lines.raw.len());
            lines.ranks.push(match row.level {
                None => 0,
                Some(byte) => level_rank(byte).unwrap_or(255),
            });
            match row.pid {
                Some(pid) => {
                    lines.has_pid.push(1);
                    lines.pids.push(pid);
                }
                None => {
                    lines.has_pid.push(0);
                    lines.pids.push(0);
                }
            }
            for field in &row.fields {
                lines.field_bytes.extend_from_slice(field);
                lines.field_ends.push(lines.field_bytes.len());
            }
            lines.field_index.push(lines.field_ends.len());
        }
        self.lines = lines;
        self.recompute();
    }

    fn set_processes(&mut self, map: &[(u32, String)]) {
        self.processes.clear();
        for (pid, name) in map {
            self.processes.insert(*pid, name.clone());
        }
        self.recompute();
    }

    fn set_view(&mut self, spec: &ViewSpec) -> Result<(), String> {
        let compiled = Compiled::compile(spec)?;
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
        let find = compile_query(text, case_insensitive)?;
        self.find = find;
        Ok(())
    }

    fn find_next(&mut self) -> Option<u64> {
        if self.find.is_empty() {
            return None;
        }
        let mut i = 0;
        while i < self.kept.len() {
            let idx = self.kept[i];
            i += 1;
            if self.cursor.is_some_and(|cursor| idx <= cursor) {
                continue;
            }
            if query_hit_line(&self.find, &self.lines, idx as usize) {
                self.cursor = Some(idx);
                return Some(idx);
            }
        }
        None
    }

    fn find_prev(&mut self) -> Option<u64> {
        if self.find.is_empty() {
            return None;
        }
        let mut i = self.kept.len();
        while i > 0 {
            i -= 1;
            let idx = self.kept[i];
            if self.cursor.is_some_and(|cursor| idx < cursor)
                && query_hit_line(&self.find, &self.lines, idx as usize)
            {
                self.cursor = Some(idx);
                return Some(idx);
            }
        }
        None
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

fn select(lines: &Lines, compiled: &Compiled, processes: &HashMap<u32, String>) -> Vec<u64> {
    let n = lines.n();
    if n == 0 {
        return Vec::new();
    }
    let show_hits = if compiled.show.is_empty() {
        None
    } else {
        Some(collect_or(lines, &compiled.show))
    };
    let hide_bits = if compiled.hide.is_empty() {
        None
    } else {
        let mut bits = Bits::new(n);
        for id in collect_or(lines, &compiled.hide) {
            bits.set(id);
        }
        Some(bits)
    };
    let allowed = matching_pids(processes, &compiled.packages, compiled.fold);
    let mut kept = Vec::new();
    let mut push = |id: u32| {
        if hide_bits.as_ref().is_some_and(|bits| bits.test(id)) {
            return;
        }
        if !level_ok(compiled.min_rank, lines.ranks[id as usize]) {
            return;
        }
        if let Some(set) = &allowed {
            if lines.has_pid[id as usize] == 0 || !set.contains(&lines.pids[id as usize]) {
                return;
            }
        }
        if !columns_ok(lines, &compiled.columns, id as usize) {
            return;
        }
        kept.push(u64::from(id));
    };
    match show_hits {
        None => {
            for id in 0..n as u32 {
                push(id);
            }
        }
        Some(ids) => {
            for id in ids {
                push(id);
            }
        }
    }
    kept
}

fn level_ok(min_rank: Option<u8>, rank: u8) -> bool {
    let Some(min) = min_rank else {
        return true;
    };
    match rank {
        0 => true,
        255 => false,
        got => got >= min,
    }
}

fn columns_ok(lines: &Lines, columns: &[(usize, Query)], row: usize) -> bool {
    for (idx, query) in columns {
        let Some(field) = lines.field(row, *idx) else {
            return false;
        };
        if !query_hit_field(query, field) {
            return false;
        }
    }
    true
}

fn matching_pids(
    processes: &HashMap<u32, String>,
    packages: &[Vec<u8>],
    fold: bool,
) -> Option<HashSet<u32>> {
    if packages.is_empty() {
        return None;
    }
    let mut set = HashSet::new();
    for (pid, name) in processes {
        let got = if fold {
            ascii_lower(name.as_bytes())
        } else {
            name.as_bytes().to_vec()
        };
        if packages.iter().any(|want| want == &got) {
            set.insert(*pid);
        }
    }
    Some(set)
}

/// 或条件。字面量段先扫整段缓冲；正则只在还没被字面量命中、或者必现字节已经出现的行上确认。
fn collect_or(lines: &Lines, query: &Query) -> Vec<u32> {
    let mut hits = Vec::new();
    let mut literal_groups = 0usize;
    let mut regexes: Vec<&ReTerm> = Vec::new();
    for piece in &query.pieces {
        match piece {
            Piece::Lit(lit) => {
                literal_groups += 1;
                let buf = if lit.fold { &lines.fold } else { &lines.raw };
                scan_lit(buf, &lines.ends, &lit.finder, lit.len, &mut hits);
            }
            Piece::Re(re) => regexes.push(re),
        }
    }
    if literal_groups > 1 {
        hits.sort_unstable();
        hits.dedup();
    }
    if regexes.is_empty() {
        return hits;
    }
    let mut members = Bits::new(lines.n());
    for &id in &hits {
        members.set(id);
    }
    if regexes.iter().all(|re| !re.needs.is_empty()) {
        let mut candidates = Vec::new();
        for re in &regexes {
            if let Some(ids) = lines_with_all(lines, &re.needs) {
                for id in ids {
                    if !members.test(id) {
                        candidates.push(id);
                    }
                }
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        for id in candidates {
            let raw = lines.raw_line(id as usize);
            let folded = lines.fold_line(id as usize);
            if regexes.iter().any(|re| re.matches(raw, folded)) {
                hits.push(id);
            }
        }
    } else {
        for i in 0..lines.n() {
            let id = i as u32;
            if members.test(id) {
                continue;
            }
            let raw = lines.raw_line(i);
            let folded = lines.fold_line(i);
            if regexes.iter().any(|re| re.matches(raw, folded)) {
                hits.push(id);
            }
        }
    }
    hits.sort_unstable();
    hits.dedup();
    hits
}

fn lines_with_all(lines: &Lines, needs: &[Lit]) -> Option<Vec<u32>> {
    let mut ordered: Vec<&Lit> = needs.iter().collect();
    ordered.sort_by_key(|lit| std::cmp::Reverse(lit.len));
    let mut current: Option<Vec<u32>> = None;
    for lit in ordered {
        let buf = if lit.fold { &lines.fold } else { &lines.raw };
        let mut found = Vec::new();
        scan_lit(buf, &lines.ends, &lit.finder, lit.len, &mut found);
        current = Some(match current {
            None => found,
            Some(prev) => intersect_sorted(&prev, &found),
        });
        if current.as_ref().is_some_and(|ids| ids.is_empty()) {
            return Some(Vec::new());
        }
    }
    current
}

fn intersect_sorted(left: &[u32], right: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(left.len().min(right.len()));
    let mut i = 0;
    let mut j = 0;
    while i < left.len() && j < right.len() {
        match left[i].cmp(&right[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push(left[i]);
                i += 1;
                j += 1;
            }
        }
    }
    out
}

fn scan_lit(buf: &[u8], ends: &[usize], finder: &Finder, len: usize, out: &mut Vec<u32>) {
    if len == 0 || ends.is_empty() || buf.is_empty() {
        return;
    }
    let mut pos = 0usize;
    let mut hint = 0usize;
    while pos < buf.len() {
        let Some(rel) = finder.find(&buf[pos..]) else {
            break;
        };
        let start = pos + rel;
        if start >= buf.len() {
            break;
        }
        while hint < ends.len() && ends[hint] <= start {
            hint += 1;
        }
        if hint >= ends.len() {
            break;
        }
        let line_start = if hint == 0 { 0 } else { ends[hint - 1] };
        let line_end = ends[hint];
        if start >= line_start && start + len <= line_end {
            out.push(hint as u32);
            pos = line_end;
            hint += 1;
            continue;
        }
        let next = start + 1;
        if next <= pos {
            break;
        }
        pos = next;
    }
}

fn query_hit_line(query: &Query, lines: &Lines, idx: usize) -> bool {
    if query.is_empty() || idx >= lines.n() {
        return false;
    }
    let raw = lines.raw_line(idx);
    let folded = lines.fold_line(idx);
    for piece in &query.pieces {
        let hit = match piece {
            Piece::Lit(lit) => {
                let hay = if lit.fold { folded } else { raw };
                lit.len > 0 && lit.finder.find(hay).is_some()
            }
            Piece::Re(re) => re.matches(raw, folded),
        };
        if hit {
            return true;
        }
    }
    false
}

fn query_hit_field(query: &Query, field: &[u8]) -> bool {
    if query.is_empty() {
        return false;
    }
    let mut folded: Vec<u8> = Vec::new();
    let mut have_fold = false;
    for piece in &query.pieces {
        let hit = match piece {
            Piece::Lit(lit) => {
                if lit.fold {
                    if !have_fold {
                        folded = ascii_lower(field);
                        have_fold = true;
                    }
                    lit.len > 0 && lit.finder.find(&folded).is_some()
                } else {
                    lit.len > 0 && lit.finder.find(field).is_some()
                }
            }
            Piece::Re(re) => {
                if re.fold && !have_fold {
                    folded = ascii_lower(field);
                    have_fold = true;
                }
                let pre: &[u8] = if re.fold { &folded } else { field };
                re.needs.iter().all(|need| need.finder.find(pre).is_some()) && re.re.is_match(field)
            }
        };
        if hit {
            return true;
        }
    }
    false
}

fn compile_query(text: &str, fold: bool) -> Result<Query, String> {
    let mut pieces = Vec::new();
    if text.is_empty() {
        return Ok(Query { pieces });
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
            let needs = required_literals(piece, fold);
            pieces.push(Piece::Re(ReTerm { re, needs, fold }));
        } else {
            let needle = if fold {
                ascii_lower(piece.as_bytes())
            } else {
                piece.as_bytes().to_vec()
            };
            pieces.push(Piece::Lit(Lit::new(&needle, fold)));
        }
    }
    Ok(Query { pieces })
}

fn level_rank(byte: u8) -> Option<u8> {
    match byte {
        b'V' => Some(1),
        b'D' => Some(2),
        b'I' => Some(3),
        b'W' => Some(4),
        b'E' => Some(5),
        b'F' => Some(6),
        _ => None,
    }
}

fn ascii_lower_byte(byte: u8) -> u8 {
    match byte {
        b'A'..=b'Z' => byte + 32,
        other => other,
    }
}

fn ascii_lower(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().copied().map(ascii_lower_byte).collect()
}

fn ascii_lower_inplace(bytes: &mut [u8]) {
    for byte in bytes {
        *byte = ascii_lower_byte(*byte);
    }
}

struct Bits {
    words: Vec<u64>,
}

impl Bits {
    fn new(n: usize) -> Self {
        Self {
            words: vec![0; n.div_ceil(64)],
        }
    }

    fn set(&mut self, id: u32) {
        let id = id as usize;
        self.words[id / 64] |= 1u64 << (id % 64);
    }

    fn test(&self, id: u32) -> bool {
        let id = id as usize;
        let word = id / 64;
        word < self.words.len() && self.words[word] & (1u64 << (id % 64)) != 0
    }
}

/// 从正则里抽出「命中则一定出现」的字节串。解析不了、或这段可以匹配空串时返回空，调用方改扫无法先筛的行。
fn required_literals(pattern: &str, fold: bool) -> Vec<Lit> {
    let Some(node) = parse_pattern(pattern.as_bytes()) else {
        return Vec::new();
    };
    if node.nullable {
        return Vec::new();
    }
    let mut needs = Vec::new();
    for mut part in node.parts {
        if part.is_empty() {
            continue;
        }
        if fold {
            ascii_lower_inplace(&mut part);
        }
        needs.push(Lit::new(&part, fold));
    }
    needs
}

struct Node {
    parts: Vec<Vec<u8>>,
    nullable: bool,
    pure: Option<Vec<u8>>,
}

fn lit_node(bytes: Vec<u8>) -> Node {
    Node {
        parts: vec![bytes.clone()],
        nullable: false,
        pure: Some(bytes),
    }
}

fn gap_node() -> Node {
    Node {
        parts: Vec::new(),
        nullable: false,
        pure: None,
    }
}

fn anchor_node() -> Node {
    Node {
        parts: Vec::new(),
        nullable: true,
        pure: Some(Vec::new()),
    }
}

fn concat(a: Node, b: Node) -> Node {
    if a.nullable && a.parts.is_empty() && a.pure.as_ref().is_some_and(|part| part.is_empty()) {
        return b;
    }
    if b.nullable && b.parts.is_empty() && b.pure.as_ref().is_some_and(|part| part.is_empty()) {
        return a;
    }
    if let (Some(left), Some(right)) = (&a.pure, &b.pure) {
        if !a.nullable && !b.nullable {
            let mut merged = Vec::with_capacity(left.len() + right.len());
            merged.extend_from_slice(left);
            merged.extend_from_slice(right);
            return lit_node(merged);
        }
    }
    let mut parts = Vec::new();
    if !a.nullable {
        parts.extend(a.parts);
    }
    if !b.nullable {
        parts.extend(b.parts);
    }
    Node {
        parts,
        nullable: a.nullable && b.nullable,
        pure: None,
    }
}

fn quantify(node: Node, min: u32) -> Node {
    if min == 0 || node.nullable {
        return Node {
            parts: Vec::new(),
            nullable: true,
            pure: None,
        };
    }
    if let Some(lit) = node.pure {
        if min == 1 {
            return lit_node(lit);
        }
        if lit.len().saturating_mul(min as usize) > 128 {
            return Node {
                parts: vec![lit],
                nullable: false,
                pure: None,
            };
        }
        let mut repeated = Vec::with_capacity(lit.len() * min as usize);
        for _ in 0..min {
            repeated.extend_from_slice(&lit);
        }
        return lit_node(repeated);
    }
    Node {
        parts: node.parts,
        nullable: false,
        pure: None,
    }
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

fn parse_pattern(bytes: &[u8]) -> Option<Node> {
    let mut parser = Parser { s: bytes, i: 0 };
    let node = parser.parse_branch()?;
    if parser.i != parser.s.len() {
        return None;
    }
    Some(node)
}

impl<'a> Parser<'a> {
    fn eof(&self) -> bool {
        self.i >= self.s.len()
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.i += 1;
        Some(byte)
    }

    fn parse_branch(&mut self) -> Option<Node> {
        let mut acc = anchor_node();
        while !self.eof() && self.peek() != Some(b')') {
            let atom = self.parse_atom()?;
            let min = self.parse_quant()?;
            acc = concat(acc, quantify(atom, min));
        }
        Some(acc)
    }

    fn parse_atom(&mut self) -> Option<Node> {
        match self.bump()? {
            b'^' | b'$' => Some(anchor_node()),
            b'.' => Some(gap_node()),
            b'(' => self.parse_group(),
            b'[' => self.parse_class(),
            b'\\' => self.parse_escape(),
            b'*' | b'+' | b'?' => None,
            byte => Some(lit_node(vec![byte])),
        }
    }

    fn parse_group(&mut self) -> Option<Node> {
        if self.peek() == Some(b'?') {
            self.bump();
            if self.bump()? != b':' {
                return None;
            }
        }
        let inner = self.parse_branch()?;
        if self.bump()? != b')' {
            return None;
        }
        Some(inner)
    }

    fn parse_class(&mut self) -> Option<Node> {
        if self.peek() == Some(b'^') {
            self.bump();
        }
        let mut first = true;
        loop {
            let byte = self.bump()?;
            if byte == b']' && !first {
                break;
            }
            first = false;
            if byte == b'\\' && self.bump().is_none() {
                return None;
            }
        }
        Some(gap_node())
    }

    fn parse_escape(&mut self) -> Option<Node> {
        match self.bump()? {
            b'a' => Some(lit_node(vec![0x07])),
            b'f' => Some(lit_node(vec![0x0c])),
            b't' => Some(lit_node(vec![b'\t'])),
            b'n' => Some(lit_node(vec![b'\n'])),
            b'r' => Some(lit_node(vec![b'\r'])),
            b'v' => Some(lit_node(vec![0x0b])),
            b'A' | b'z' | b'Z' | b'b' | b'B' => Some(anchor_node()),
            b'd' | b'D' | b's' | b'S' | b'w' | b'W' => Some(gap_node()),
            byte @ (b'\\' | b'.' | b'|' | b'?' | b'*' | b'+' | b'(' | b')' | b'[' | b']'
            | b'{' | b'}' | b'^' | b'$' | b'-') => Some(lit_node(vec![byte])),
            b'x' => self.parse_hex(),
            _ => None,
        }
    }

    fn parse_hex(&mut self) -> Option<Node> {
        if self.peek() == Some(b'{') {
            self.bump();
            let start = self.i;
            while self.peek().is_some_and(|byte| byte.is_ascii_hexdigit()) {
                self.bump();
            }
            if self.bump()? != b'}' || self.i - 1 == start {
                return None;
            }
            let digits = std::str::from_utf8(&self.s[start..self.i - 1]).ok()?;
            let value = u32::from_str_radix(digits, 16).ok()?;
            if value > 0xff {
                return None;
            }
            return Some(lit_node(vec![value as u8]));
        }
        let hi = hex_val(self.bump()?)?;
        let lo = hex_val(self.bump()?)?;
        Some(lit_node(vec![(hi << 4) | lo]))
    }

    fn parse_quant(&mut self) -> Option<u32> {
        let min = match self.peek() {
            Some(b'*') => {
                self.bump();
                0
            }
            Some(b'+') => {
                self.bump();
                1
            }
            Some(b'?') => {
                self.bump();
                0
            }
            Some(b'{') => self.parse_brace()?,
            _ => return Some(1),
        };
        if matches!(self.peek(), Some(b'?' | b'+')) {
            self.bump();
        }
        Some(min)
    }

    fn parse_brace(&mut self) -> Option<u32> {
        self.bump();
        if self.peek() == Some(b',') {
            self.bump();
            let _max = self.parse_number()?;
            if self.bump()? != b'}' {
                return None;
            }
            return Some(0);
        }
        let min = self.parse_number()?;
        if self.peek() == Some(b'}') {
            self.bump();
            return Some(min);
        }
        if self.bump()? != b',' {
            return None;
        }
        if self.peek() == Some(b'}') {
            self.bump();
            return Some(min);
        }
        let max = self.parse_number()?;
        if self.bump()? != b'}' || max < min {
            return None;
        }
        Some(min)
    }

    fn parse_number(&mut self) -> Option<u32> {
        let start = self.i;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.bump();
        }
        if self.i == start {
            return None;
        }
        std::str::from_utf8(&self.s[start..self.i]).ok()?.parse().ok()
    }
}

fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_view::{check_view, compile_view, keeps};

    fn assert_same(rows: &[LogRow], spec: &ViewSpec) {
        let mut view = Prefilter::open();
        view.set_rows(rows);
        view.set_processes(&[(7, "App".into()), (7, "app".into()), (8, "Other".into())]);
        view.set_view(spec).unwrap();
        let compiled = compile_view(spec).unwrap();
        let mut processes = HashMap::new();
        processes.insert(7, "app".to_string());
        processes.insert(8, "Other".to_string());
        let expect: Vec<u64> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| keeps(&compiled, row, &processes))
            .map(|(i, _)| i as u64)
            .collect();
        assert_eq!(view.kept(), expect.as_slice(), "spec={spec:?}");
    }

    fn row(line: &str, fields: &[&str], level: Option<u8>, pid: Option<u32>) -> LogRow {
        LogRow {
            line: line.as_bytes().to_vec(),
            fields: fields.iter().map(|field| field.as_bytes().to_vec()).collect(),
            level,
            pid,
        }
    }

    #[test]
    fn official_check() {
        let dir = std::env::temp_dir().join(format!("view-prefilter-{}", std::process::id()));
        check_view::<Prefilter>(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_oracle() {
        let rows = vec![
            row("Caught window hello", &["Tag", "hello"], Some(b'I'), Some(7)),
            row("Caught alpha", &["Tag", "nope"], Some(b'D'), Some(7)),
            row("other", &["Tag"], None, None),
            row("caught tail hello", &["Tag", "hello"], Some(b'W'), Some(8)),
            row("caf\u{e9}", &[], Some(b'E'), Some(7)),
            row("", &["", "foo.bar"], Some(b'X'), Some(9)),
            row("fooXbar foobar", &["abc"], Some(b'F'), Some(8)),
            row("foo", &["ABC"], Some(b'V'), None),
            row("bar", &[], None, Some(8)),
            row("aa tail", &["zz"], Some(b'I'), Some(7)),
            row("color colour", &[], Some(b'I'), Some(7)),
            row("start foo", &[], Some(b'I'), Some(1)),
            row("foo end", &[], Some(b'D'), Some(7)),
            LogRow {
                line: b"Foo\nBar and FOO-BAR".to_vec(),
                fields: vec![b"AbC".to_vec()],
                level: Some(b'E'),
                pid: Some(7),
            },
        ];
        let specs = [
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
                show: "foo.bar|bar".into(),
                hide: "alpha".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "foo?bar".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "a+".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "a*".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "a{2}".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "(?:foo)bar".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "foo\\.bar".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "foo\\dbar".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "Foo.Bar".into(),
                case_insensitive: true,
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "^foo".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "foo$".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "colou?r".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: ".*".into(),
                hide: "alpha|nope".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                hide: "a*".into(),
                ..ViewSpec::default()
            },
            ViewSpec {
                columns: vec![(0, "Tag".into()), (1, "hel.o".into())],
                min_level: Some(b'I'),
                ..ViewSpec::default()
            },
            ViewSpec {
                columns: vec![(0, "abc".into())],
                case_insensitive: true,
                ..ViewSpec::default()
            },
            ViewSpec {
                columns: vec![(3, "x".into())],
                ..ViewSpec::default()
            },
            ViewSpec {
                packages: vec!["App".into()],
                ..ViewSpec::default()
            },
            ViewSpec {
                packages: vec!["App".into(), "Other".into()],
                case_insensitive: true,
                min_level: Some(b'W'),
                ..ViewSpec::default()
            },
            ViewSpec {
                min_level: Some(b'I'),
                ..ViewSpec::default()
            },
            ViewSpec {
                show: "|||foo||".into(),
                hide: String::new(),
                ..ViewSpec::default()
            },
            ViewSpec::default(),
        ];
        for spec in specs {
            assert_same(&rows, &spec);
        }
        let mut raced = Vec::new();
        for index in 0..4000 {
            raced.push(logbat_view::race_row(index));
        }
        assert_same(
            &raced,
            &ViewSpec {
                show: "Caught".into(),
                hide: "alpha".into(),
                min_level: Some(b'I'),
                ..ViewSpec::default()
            },
        );
        assert_same(
            &raced,
            &ViewSpec {
                show: "caught|WINDOW".into(),
                hide: "ALPHA".into(),
                case_insensitive: true,
                min_level: Some(b'E'),
                ..ViewSpec::default()
            },
        );
    }

    #[test]
    fn literal_does_not_cross_lines() {
        let rows = vec![
            row("abc", &[], None, None),
            row("def", &[], None, None),
            row("xxab", &[], Some(b'I'), None),
            row("cyy", &[], Some(b'D'), None),
            row("Cau", &[], None, None),
            row("ght", &[], None, None),
            row("tailCaught", &[], Some(b'W'), None),
        ];
        assert_same(
            &rows,
            &ViewSpec {
                show: "cd".into(),
                ..ViewSpec::default()
            },
        );
        assert_same(
            &rows,
            &ViewSpec {
                show: "abc".into(),
                ..ViewSpec::default()
            },
        );
        assert_same(
            &rows,
            &ViewSpec {
                show: "Caught".into(),
                hide: "yy".into(),
                min_level: Some(b'I'),
                ..ViewSpec::default()
            },
        );
    }
}
