//! 正则竞速方案：用 HIR 判断能不能只做字面量搜索。
//!
//! 纯字面量（含固定次数的字面量重复、字面量交替）走 `memchr::memmem` 或
//! `aho-corasick`。能抽出「命中里一定出现」的字面量时，先筛行，再对候选行
//! `regex::bytes` 确认。抽不出就退回正则。单线程，不启用 memchr 的 avx512。

mod extract;

use aho_corasick::{AhoCorasick, MatchKind};
use logbat_regex::Rex;
use logbat_types::ByteSpan;
use memchr::memmem::Finder;
use regex::bytes::Regex;
use regex::bytes::RegexBuilder;
use regex_syntax::hir::Hir;
use regex_syntax::ParserBuilder;

use extract::{byte_possible, class_repetition, extract, literal_gaps, MiddleGap};
#[cfg(test)]
use extract::FoldMode;

pub struct PrefilterRex {
    plan: Plan,
}

enum Plan {
    /// 每个 haystack 都能命中（例如 `a*`、空模式）。
    All,
    /// 没有任何一行能命中。
    None,
    /// 命中等价于某个字面量（或其中之一）出现。
    Exact(Engine),
    /// 字面量之间只有字节类重复。先筛字面量，再按距离确认，不再跑正则。
    Gaps {
        engine: Engine,
        also: Vec<Vec<u8>>,
        parts: Vec<Vec<u8>>,
        gaps: Vec<MiddleGap>,
        fold: bool,
    },
    /// 先找必现字面量，再确认。
    Filter {
        engine: Engine,
        also: Vec<Vec<Vec<u8>>>,
        fold: bool,
        re: Regex,
        min_len: usize,
    },
    /// 整段是字节类重复。逐行找一段足够长的连续字节，不再进正则引擎。
    ClassRun { bits: Box<[u8; 256]>, min: usize },
    /// 没有可用字面量。
    Scan {
        re: Regex,
        min_len: usize,
        /// 模式吃不进 CR/LF、也没有锚点，整文件 `find_iter` 与逐行等价。
        whole: bool,
    },
}

enum Engine {
    /// 大小写敏感的单个字面量。`Finder` 借用 needle，搜索时再造。
    Mem(Vec<u8>),
    /// 少量大小写敏感字面量。各自 memmem 再按行号去重，比 Aho 的空转更快。
    MemMany(Vec<Vec<u8>>),
    Ci(Vec<u8>),
    Aho(AhoCorasick),
}

impl Engine {
    fn try_build(needles: &[Vec<u8>], fold: bool) -> Option<Self> {
        if needles.is_empty() || needles.iter().any(|n| n.is_empty()) {
            return None;
        }
        if !fold && needles.len() == 1 {
            return Some(Engine::Mem(needles[0].clone()));
        }
        if !fold && needles.len() <= 4 {
            return Some(Engine::MemMany(needles.to_vec()));
        }
        if needles.len() == 1 && fold {
            return Some(Engine::Ci(needles[0].clone()));
        }
        let ac = AhoCorasick::builder()
            .ascii_case_insensitive(fold)
            .match_kind(MatchKind::LeftmostFirst)
            .build(needles)
            .ok()?;
        Some(Engine::Aho(ac))
    }
}

impl Rex for PrefilterRex {
    fn compile(pattern: &str, case_insensitive: bool) -> Result<Self, String> {
        let re = RegexBuilder::new(pattern)
            .unicode(false)
            .case_insensitive(case_insensitive)
            .build()
            .map_err(|err| {
                let text = err.to_string();
                if text.is_empty() {
                    "invalid pattern".to_string()
                } else {
                    text
                }
            })?;
        let hir = ParserBuilder::new()
            .utf8(false)
            .unicode(false)
            .case_insensitive(case_insensitive)
            .dot_matches_new_line(false)
            .build()
            .parse(pattern);
        let plan = match hir {
            Ok(hir) => build_plan(hir, re),
            Err(_) => Plan::Scan {
                re,
                min_len: 0,
                whole: false,
            },
        };
        Ok(Self { plan })
    }

    fn hits(&self, file: &[u8], lines: &[ByteSpan], out: &mut Vec<u32>) -> Result<(), String> {
        out.clear();
        match &self.plan {
            Plan::All => {
                out.extend(0..lines.len() as u32);
            }
            Plan::None => {}
            Plan::Exact(engine) => {
                scan_engine(file, lines, engine, |idx, _| {
                    out.push(idx);
                    true
                });
            }
            Plan::Gaps {
                engine,
                also,
                parts,
                gaps,
                fold,
            } => {
                let fold = *fold;
                scan_engine(file, lines, engine, |idx, hay| {
                    if also.iter().any(|needle| !contains_one(hay, needle, fold)) {
                        return false;
                    }
                    if match_gaps(hay, parts, gaps, fold) {
                        out.push(idx);
                    }
                    true
                });
            }
            Plan::Filter {
                engine,
                also,
                fold,
                re,
                min_len,
            } => {
                let fold = *fold;
                let min_len = *min_len;
                scan_engine(file, lines, engine, |idx, hay| {
                    if hay.len() < min_len {
                        return false;
                    }
                    if !also.iter().all(|alts| contains_alts(hay, alts, fold)) {
                        return false;
                    }
                    if re.is_match(hay) {
                        out.push(idx);
                    }
                    true
                });
            }
            Plan::ClassRun { bits, min } => scan_class(file, lines, bits, *min, out),
            Plan::Scan { re, min_len, whole } => {
                if *whole {
                    scan_whole(file, lines, re, out);
                } else {
                    scan_lines(file, lines, re, *min_len, out);
                }
            }
        }
        Ok(())
    }
}

impl PrefilterRex {
    /// `literal` / `prefilter` / `scan-line` / `scan-file` / `all` / `none`。
    pub fn route(&self) -> &'static str {
        match self.plan {
            Plan::All => "all",
            Plan::None => "none",
            Plan::Exact(_) => "literal",
            Plan::Gaps { .. } => "gap",
            Plan::Filter { .. } => "prefilter",
            Plan::ClassRun { .. } => "scan-class",
            Plan::Scan { whole: false, .. } => "scan-line",
            Plan::Scan { whole: true, .. } => "scan-file",
        }
    }
}

fn build_plan(hir: Hir, re: Regex) -> Plan {
    // `None` 表示语言为空，任何一行都不可能命中。
    let Some(min_len) = hir.properties().minimum_len() else {
        return Plan::None;
    };
    let info = extract(&hir);
    if info.never {
        return Plan::None;
    }
    if info.always {
        return Plan::All;
    }
    let folded = info.fold.search_folded();
    if let Some(alts) = info.exact.as_ref() {
        if alts.iter().any(|alt| alt.is_empty()) {
            return Plan::All;
        }
        if info.trust_exact {
            if let Some(engine) = Engine::try_build(alts, folded) {
                return Plan::Exact(engine);
            }
        } else if shortest(alts) >= 2 {
            if let Some(engine) = Engine::try_build(alts, folded) {
                return Plan::Filter {
                    engine,
                    also: Vec::new(),
                    fold: folded,
                    re,
                    min_len,
                };
            }
        }
    }
    if let Some(plan) = plan_gaps(&hir) {
        return plan;
    }
    if let Some(alts) = info.best.as_ref() {
        if shortest(alts) >= 2 && alts.iter().all(|alt| !alt.is_empty()) {
            if let Some(engine) = Engine::try_build(alts, folded) {
                return Plan::Filter {
                    engine,
                    also: info.also,
                    fold: folded,
                    re,
                    min_len,
                };
            }
        }
    }
    if look_empty(&hir) {
        if let Some((bits, min)) = class_repetition(&hir) {
            return Plan::ClassRun { bits, min };
        }
    }
    let whole = min_len > 0
        && look_empty(&hir)
        && !byte_possible(&hir, b'\n')
        && !byte_possible(&hir, b'\r');
    Plan::Scan {
        re,
        min_len,
        whole,
    }
}

fn plan_gaps(hir: &Hir) -> Option<Plan> {
    let parsed = literal_gaps(hir)?;
    let folded = parsed.fold.search_folded();
    if parsed.gaps.is_empty() {
        let engine = Engine::try_build(&parsed.parts, folded)?;
        return Some(Plan::Exact(engine));
    }
    let primary = parsed
        .parts
        .iter()
        .max_by_key(|part| part.len())?
        .clone();
    if primary.len() < 2 {
        return None;
    }
    let also: Vec<Vec<u8>> = parsed
        .parts
        .iter()
        .filter(|part| part.as_slice() != primary.as_slice() && part.len() >= 2)
        .cloned()
        .collect();
    let engine = Engine::try_build(&[primary], folded)?;
    Some(Plan::Gaps {
        engine,
        also,
        parts: parsed.parts,
        gaps: parsed.gaps,
        fold: folded,
    })
}

fn look_empty(hir: &Hir) -> bool {
    hir.properties().look_set().is_empty()
}

fn shortest(alts: &[Vec<u8>]) -> usize {
    alts.iter().map(|alt| alt.len()).min().unwrap_or(0)
}

/// `on_line` 看到的是整行。一行只回调一次。
fn scan_engine(file: &[u8], lines: &[ByteSpan], engine: &Engine, mut on_line: impl FnMut(u32, &[u8]) -> bool) {
    match engine {
        Engine::Mem(needle) => {
            let finder = Finder::new(needle.as_slice());
            let n = needle.len();
            scan_from(file, lines, on_line, |pos| {
                let rel = finder.find(&file[pos..])?;
                let start = pos + rel;
                Some((start, start + n))
            });
        }
        Engine::MemMany(needles) => {
            let mut tmp = Vec::new();
            for needle in needles {
                let finder = Finder::new(needle.as_slice());
                let n = needle.len();
                scan_from(file, lines, |idx, _| {
                    tmp.push(idx);
                    true
                }, |pos| {
                    let rel = finder.find(&file[pos..])?;
                    let start = pos + rel;
                    Some((start, start + n))
                });
            }
            tmp.sort_unstable();
            tmp.dedup();
            for idx in tmp {
                let sp = lines[idx as usize];
                let ss = sp.start as usize;
                let ee = sp.end as usize;
                if ee <= file.len() {
                    let _ = on_line(idx, &file[ss..ee]);
                }
            }
        }
        Engine::Ci(needle) => {
            scan_from(file, lines, on_line, |pos| find_ci(file, needle, pos));
        }
        Engine::Aho(ac) => {
            scan_from(file, lines, on_line, |pos| {
                let m = ac.find(&file[pos..])?;
                Some((pos + m.start(), pos + m.end()))
            });
        }
    }
}

fn scan_from(
    file: &[u8],
    lines: &[ByteSpan],
    mut on_line: impl FnMut(u32, &[u8]) -> bool,
    mut find_at: impl FnMut(usize) -> Option<(usize, usize)>,
) {
    let mut pos = 0usize;
    let mut li = 0usize;
    while pos < file.len() {
        let Some((start, end)) = find_at(pos) else {
            break;
        };
        if end <= start {
            pos = start.saturating_add(1);
            if pos == 0 {
                break;
            }
            continue;
        }
        while li < lines.len() && lines[li].end as usize <= start {
            li += 1;
        }
        if li >= lines.len() {
            break;
        }
        let sp = lines[li];
        let ss = sp.start as usize;
        let ee = sp.end as usize;
        if start >= ss && end <= ee && ee <= file.len() {
            let hay = &file[ss..ee];
            let _ = on_line(li as u32, hay);
            pos = ee.max(end);
            if pos <= start {
                break;
            }
            li += 1;
            continue;
        }
        let next = start.saturating_add(1);
        if next <= pos {
            break;
        }
        pos = next;
    }
}

fn scan_whole(file: &[u8], lines: &[ByteSpan], re: &Regex, out: &mut Vec<u32>) {
    let mut li = 0usize;
    let mut covered_until = 0usize;
    for m in re.find_iter(file) {
        let start = m.start();
        let end = m.end();
        if start < covered_until || end <= start {
            continue;
        }
        while li < lines.len() && lines[li].end as usize <= start {
            li += 1;
        }
        if li >= lines.len() {
            break;
        }
        let sp = lines[li];
        let ss = sp.start as usize;
        let ee = sp.end as usize;
        if start >= ss && end <= ee {
            out.push(li as u32);
            covered_until = ee;
            li += 1;
        }
    }
}

fn scan_class(file: &[u8], lines: &[ByteSpan], bits: &[u8; 256], min: usize, out: &mut Vec<u32>) {
    for (i, sp) in lines.iter().enumerate() {
        let ss = sp.start as usize;
        let ee = sp.end as usize;
        if ee < ss || ee > file.len() || ee - ss < min {
            continue;
        }
        if has_run(&file[ss..ee], bits, min) {
            out.push(i as u32);
        }
    }
}

fn has_run(hay: &[u8], bits: &[u8; 256], min: usize) -> bool {
    let mut run = 0usize;
    for &byte in hay {
        let mark = bits[byte as usize] as usize;
        run = mark * (run + 1);
        if run >= min {
            return true;
        }
    }
    false
}

fn scan_lines(file: &[u8], lines: &[ByteSpan], re: &Regex, min_len: usize, out: &mut Vec<u32>) {
    for (i, sp) in lines.iter().enumerate() {
        let ss = sp.start as usize;
        let ee = sp.end as usize;
        if ee < ss || ee > file.len() {
            continue;
        }
        if ee - ss < min_len {
            continue;
        }
        if re.is_match(&file[ss..ee]) {
            out.push(i as u32);
        }
    }
}

fn match_gaps(hay: &[u8], parts: &[Vec<u8>], gaps: &[MiddleGap], fold: bool) -> bool {
    match_from(hay, parts, gaps, fold, 0, 0, None, None)
}

fn match_from(
    hay: &[u8],
    parts: &[Vec<u8>],
    gaps: &[MiddleGap],
    fold: bool,
    idx: usize,
    from: usize,
    max_start: Option<usize>,
    class_from: Option<usize>,
) -> bool {
    let lit = &parts[idx];
    let mut pos = from;
    while let Some(start) = find_lit(hay, lit, pos, fold) {
        if max_start.is_some_and(|max| start > max) {
            return false;
        }
        if let Some(origin) = class_from {
            let bits = &gaps[idx - 1].bits;
            if hay[origin..start].iter().any(|&byte| bits[byte as usize] == 0) {
                return false;
            }
        }
        let end = start + lit.len();
        if idx + 1 == parts.len() {
            return true;
        }
        let gap = &gaps[idx];
        let Some(next_from) = end.checked_add(gap.min) else {
            return false;
        };
        if next_from > hay.len() {
            return false;
        }
        let next_max = gap.max.and_then(|max| end.checked_add(max));
        if match_from(
            hay,
            parts,
            gaps,
            fold,
            idx + 1,
            next_from,
            next_max,
            Some(end),
        ) {
            return true;
        }
        pos = start + 1;
    }
    false
}

fn find_lit(hay: &[u8], needle: &[u8], from: usize, fold: bool) -> Option<usize> {
    let n = needle.len();
    if n == 0 || from > hay.len() || n > hay.len() - from {
        return None;
    }
    if fold {
        return find_ci(hay, needle, from).map(|(start, _)| start);
    }
    let last = hay.len() - n;
    let mut i = from;
    while i <= last {
        let rel = memchr::memchr(needle[0], &hay[i..=last])?;
        let at = i + rel;
        if &hay[at..at + n] == needle {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

fn contains_alts(hay: &[u8], alts: &[Vec<u8>], fold: bool) -> bool {
    alts.iter().any(|needle| contains_one(hay, needle, fold))
}

fn contains_one(hay: &[u8], needle: &[u8], fold: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    if !fold {
        find_lit(hay, needle, 0, false).is_some()
    } else {
        find_ci(hay, needle, 0).is_some()
    }
}

fn find_ci(hay: &[u8], needle: &[u8], from: usize) -> Option<(usize, usize)> {
    let n = needle.len();
    if n == 0 || hay.len() < n || from > hay.len() - n {
        return None;
    }
    let last = hay.len() - n;
    let b0 = needle[0];
    let b1 = ascii_swap(b0);
    let mut i = from;
    while i <= last {
        let rel = if b0 == b1 {
            memchr::memchr(b0, &hay[i..=last])?
        } else {
            memchr::memchr2(b0, b1, &hay[i..=last])?
        };
        let at = i + rel;
        if eq_ci(&hay[at..at + n], needle) {
            return Some((at, at + n));
        }
        i = at + 1;
    }
    None
}

fn ascii_swap(b: u8) -> u8 {
    if b.is_ascii_uppercase() {
        b.to_ascii_lowercase()
    } else if b.is_ascii_lowercase() {
        b.to_ascii_uppercase()
    } else {
        b
    }
}

fn eq_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() == needle.len() && hay.iter().zip(needle).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

#[cfg(test)]
mod fold_mode_smoke {
    use super::FoldMode;

    #[test]
    fn merge_is_lattice() {
        assert_eq!(
            FoldMode::Sensitive.merge(FoldMode::Insensitive),
            FoldMode::Mixed
        );
        assert_eq!(
            FoldMode::Neutral.merge(FoldMode::Insensitive),
            FoldMode::Insensitive
        );
        assert!(FoldMode::Insensitive.search_folded());
        assert!(!FoldMode::Sensitive.search_folded());
    }
}
