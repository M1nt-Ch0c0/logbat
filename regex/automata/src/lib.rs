//! 行内容上的正则搜索。引擎是 `regex_automata::meta::Regex`，不重写匹配。
//!
//! `unicode` 关掉，大小写不敏感只折叠 ASCII。每一行是独立 haystack，终结符不在里面。
//! 没有锚点、环视、词边界，最短匹配至少 1 字节，且语言里不含 LF 时：
//! 有可用字面前缀就对整个文件做 `search`（穿不过 `\n`，一行命中后跳到行尾；
//! 若匹配多吃了 CRLF 的 CR，再用该行 `is_match` 复核）。没有字面前缀时用密集
//! DFA 逐行早停。其余模式逐行 `is_match`。

use std::cell::RefCell;

use logbat_regex::Rex;
use logbat_types::ByteSpan;
use regex_automata::{
    dfa::{dense, Automaton},
    meta::Regex,
    util::{primitives::StateID, syntax},
    Anchored, Input, MatchKind,
};
use regex_syntax::hir::{Class, ClassBytes, ClassUnicode, Hir, HirKind};

pub struct AutomataRex {
    re: Regex,
    cache: RefCell<regex_automata::meta::Cache>,
    mode: Mode,
}

enum Mode {
    /// 能匹配空串，且没有零宽断言：每一行都命中。
    All,
    /// 语言为空，没有命中。
    Empty,
    /// 与逐行 `is_match` 等价的整段搜索。
    Bulk,
    /// 没有可用字面前缀时，密集 DFA 逐行扫描，见到匹配就停。
    Scan(ScanDfa),
    /// 锚点、词边界、环视，或匹配里可能含 LF。
    Line,
}

struct ScanDfa {
    dfa: dense::DFA<Vec<u32>>,
    start: StateID,
}

impl Rex for AutomataRex {
    fn compile(pattern: &str, case_insensitive: bool) -> Result<Self, String> {
        let syntax_config = syntax::Config::new()
            .utf8(false)
            .unicode(false)
            .case_insensitive(case_insensitive)
            .multi_line(false)
            .dot_matches_new_line(false)
            .crlf(false);
        let re = Regex::builder()
            .syntax(syntax_config)
            .configure(
                Regex::config()
                    .utf8_empty(false)
                    .match_kind(MatchKind::LeftmostFirst),
            )
            .build(pattern)
            .map_err(|err| {
                let text = err.to_string();
                if text.is_empty() {
                    "invalid pattern".to_string()
                } else {
                    text
                }
            })?;
        let mode = match parse_hir(pattern, case_insensitive) {
            Ok(hir) => mode_of(&hir, pattern, syntax_config),
            Err(_) => Mode::Line,
        };
        let cache = re.create_cache();
        Ok(Self {
            re,
            cache: RefCell::new(cache),
            mode,
        })
    }

    fn hits(&self, file: &[u8], lines: &[ByteSpan], out: &mut Vec<u32>) -> Result<(), String> {
        out.clear();
        match self.mode {
            Mode::All => {
                let n = u32::try_from(lines.len())
                    .map_err(|_| "line count exceeds u32".to_string())?;
                out.extend(0..n);
            }
            Mode::Empty => {}
            Mode::Bulk => hits_bulk(&self.re, &mut self.cache.borrow_mut(), file, lines, out),
            Mode::Scan(ref scan) => {
                hits_scan(scan, &self.re, &mut self.cache.borrow_mut(), file, lines, out);
            }
            Mode::Line => hits_line(&self.re, &mut self.cache.borrow_mut(), file, lines, out),
        }
        Ok(())
    }
}

fn parse_hir(pattern: &str, case_insensitive: bool) -> Result<Hir, regex_syntax::Error> {
    let mut builder = regex_syntax::ParserBuilder::new();
    builder
        .utf8(false)
        .unicode(false)
        .case_insensitive(case_insensitive)
        .multi_line(false)
        .dot_matches_new_line(false)
        .crlf(false);
    builder.build().parse(pattern)
}

fn mode_of(hir: &Hir, pattern: &str, syntax_config: syntax::Config) -> Mode {
    let props = hir.properties();
    if !props.look_set().is_empty() {
        return Mode::Line;
    }
    match props.minimum_len() {
        Some(0) => Mode::All,
        None => Mode::Empty,
        Some(_) => {
            let mut bytes = ByteUse::default();
            consumes(hir, &mut bytes);
            if bytes.lf {
                Mode::Line
            } else if has_useful_prefix(hir) {
                Mode::Bulk
            } else {
                build_scan(pattern, syntax_config)
                    .map(Mode::Scan)
                    .unwrap_or(Mode::Bulk)
            }
        }
    }
}

fn has_useful_prefix(hir: &Hir) -> bool {
    let seq = regex_syntax::hir::literal::Extractor::new().extract(hir);
    let Some(lits) = seq.literals() else {
        return false;
    };
    if lits.is_empty() {
        return false;
    }
    let min = lits.iter().map(|lit| lit.as_bytes().len()).min().unwrap_or(0);
    let n = lits.len();
    // 短而且密的前缀（例如两位数字）挡不住多少字节，整段预过滤反而更慢。
    (min >= 2 && n <= 16) || (min >= 4 && n <= 64)
}

fn build_scan(pattern: &str, syntax_config: syntax::Config) -> Option<ScanDfa> {
    let dfa = dense::DFA::builder()
        .syntax(syntax_config)
        .build(pattern)
        .ok()?;
    let start = dfa.universal_start_state(Anchored::No)?;
    Some(ScanDfa { dfa, start })
}

#[derive(Default)]
struct ByteUse {
    lf: bool,
    cr: bool,
}

fn consumes(hir: &Hir, out: &mut ByteUse) {
    if out.lf && out.cr {
        return;
    }
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => {}
        HirKind::Literal(lit) => {
            out.lf |= lit.0.contains(&b'\n');
            out.cr |= lit.0.contains(&b'\r');
        }
        HirKind::Class(Class::Bytes(class)) => mark_bytes(class, out),
        HirKind::Class(Class::Unicode(class)) => mark_unicode(class, out),
        HirKind::Capture(capture) => consumes(&capture.sub, out),
        HirKind::Repetition(rep) => {
            if rep.max != Some(0) {
                consumes(&rep.sub, out);
            }
        }
        HirKind::Concat(subs) | HirKind::Alternation(subs) => {
            for sub in subs {
                consumes(sub, out);
                if out.lf && out.cr {
                    return;
                }
            }
        }
    }
}

fn mark_bytes(class: &ClassBytes, out: &mut ByteUse) {
    for range in class.ranges() {
        if range.start() <= b'\n' && b'\n' <= range.end() {
            out.lf = true;
        }
        if range.start() <= b'\r' && b'\r' <= range.end() {
            out.cr = true;
        }
    }
}

fn mark_unicode(class: &ClassUnicode, out: &mut ByteUse) {
    for range in class.ranges() {
        if range.start() <= '\n' && '\n' <= range.end() {
            out.lf = true;
        }
        if range.start() <= '\r' && '\r' <= range.end() {
            out.cr = true;
        }
    }
}

fn hits_scan(
    scan: &ScanDfa,
    re: &Regex,
    cache: &mut regex_automata::meta::Cache,
    file: &[u8],
    lines: &[ByteSpan],
    out: &mut Vec<u32>,
) {
    let dfa = &scan.dfa;
    for (i, span) in lines.iter().enumerate() {
        let h = &file[span.start as usize..span.end as usize];
        let matched = match scan_line(dfa, scan.start, h) {
            Some(yes) => yes,
            None => re.is_match_with(cache, &Input::new(h)),
        };
        if matched {
            out.push(i as u32);
        }
    }
}

/// `Some` 是这一行的匹配结果。`None` 表示 DFA 遇到 quit，调用方改走 meta。
fn scan_line(dfa: &dense::DFA<Vec<u32>>, start: StateID, line: &[u8]) -> Option<bool> {
    let mut state = start;
    for &b in line {
        state = dfa.next_state(state, b);
        if dfa.is_match_state(state) {
            return Some(true);
        }
        if dfa.is_dead_state(state) {
            return Some(false);
        }
        if dfa.is_quit_state(state) {
            return None;
        }
    }
    state = dfa.next_eoi_state(state);
    Some(dfa.is_match_state(state))
}

fn hits_line(
    re: &Regex,
    cache: &mut regex_automata::meta::Cache,
    file: &[u8],
    lines: &[ByteSpan],
    out: &mut Vec<u32>,
) {
    for (i, span) in lines.iter().enumerate() {
        let start = span.start as usize;
        let end = span.end as usize;
        let input = Input::new(&file[start..end]);
        if re.is_match_with(cache, &input) {
            out.push(i as u32);
        }
    }
}

/// 匹配不能含 LF，因此穿不过行终结符。落在某一行内容里的匹配就是该行的命中。
/// 一行只需要知道有没有命中，所以确认后从该行结尾继续搜。
/// 若匹配多吃了 CRLF 里的 CR，改用该行内容复核，避免把终结符算进命中。
fn hits_bulk(
    re: &Regex,
    cache: &mut regex_automata::meta::Cache,
    file: &[u8],
    lines: &[ByteSpan],
    out: &mut Vec<u32>,
) {
    if lines.is_empty() || file.is_empty() {
        return;
    }
    let mut li = 0usize;
    let mut pos = 0usize;
    while pos < file.len() && li < lines.len() {
        let input = Input::new(file).range(pos..file.len());
        let Some(m) = re.search_with(cache, &input) else {
            break;
        };
        let start = m.start() as u64;
        let end = m.end() as u64;
        if m.end() <= pos {
            pos += 1;
            continue;
        }
        while li < lines.len() && lines[li].end <= start {
            li += 1;
        }
        if li == lines.len() {
            break;
        }
        let span = lines[li];
        if start < span.start {
            pos = span.start as usize;
            continue;
        }
        let matched = if end <= span.end {
            true
        } else {
            let line = Input::new(&file[span.start as usize..span.end as usize]);
            re.is_match_with(cache, &line)
        };
        if matched {
            out.push(li as u32);
        }
        let next = span.end as usize;
        pos = if next > pos { next } else { pos + 1 };
        li += 1;
    }
}
