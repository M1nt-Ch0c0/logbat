//! 从 HIR 抽出「每个命中里一定出现」的字面量。
//!
//! 只做通用形状：字面量、单字节类、ASCII 大小写对、连接、交替、重复。
//! 看不准就当没有字面量，交给逐行正则。

use regex_syntax::hir::{Class, ClassBytes, Hir, HirKind, Repetition};

const MAX_ALTS: usize = 16;
const MAX_LIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FoldMode {
    /// 没有 ASCII 字母。
    Neutral,
    /// 字母区分大小写。
    Sensitive,
    /// 字母来自 ASCII 大小写对，搜索时要折叠。
    Insensitive,
    /// 同一段里两种都有。筛选可以折叠（超集），但不能当成精确字面量。
    Mixed,
}

impl FoldMode {
    pub(crate) fn merge(self, other: Self) -> Self {
        use FoldMode::*;
        match (self, other) {
            (Mixed, _) | (_, Mixed) => Mixed,
            (Neutral, x) | (x, Neutral) => x,
            (Sensitive, Sensitive) => Sensitive,
            (Insensitive, Insensitive) => Insensitive,
            (Sensitive, Insensitive) | (Insensitive, Sensitive) => Mixed,
        }
    }

    pub(crate) fn search_folded(self) -> bool {
        matches!(self, Self::Insensitive | Self::Mixed)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Extract {
    pub never: bool,
    pub always: bool,
    /// 非空时，语言（在一行里）就是这些串的子串出现。`trust_exact` 为假时只能当筛选。
    pub exact: Option<Vec<Vec<u8>>>,
    pub trust_exact: bool,
    /// 至少一个交替必须作为子串出现。
    pub best: Option<Vec<Vec<u8>>>,
    /// 其余也必须出现的交替（合取）。
    pub also: Vec<Vec<Vec<u8>>>,
    pub fold: FoldMode,
}

impl Extract {
    fn never() -> Self {
        Self {
            never: true,
            always: false,
            exact: None,
            trust_exact: true,
            best: None,
            also: Vec::new(),
            fold: FoldMode::Neutral,
        }
    }

    fn unknown() -> Self {
        Self {
            never: false,
            always: false,
            exact: None,
            trust_exact: true,
            best: None,
            also: Vec::new(),
            fold: FoldMode::Neutral,
        }
    }

    /// 空串。非锚定搜索能在每个 haystack 上命中。
    fn empty() -> Self {
        Self {
            never: false,
            always: true,
            exact: Some(vec![Vec::new()]),
            trust_exact: true,
            best: None,
            also: Vec::new(),
            fold: FoldMode::Neutral,
        }
    }

    fn lit(bytes: Vec<u8>, fold: FoldMode) -> Self {
        if bytes.is_empty() {
            return Self::empty();
        }
        Self {
            never: false,
            always: false,
            exact: Some(vec![bytes.clone()]),
            trust_exact: true,
            best: Some(vec![bytes]),
            also: Vec::new(),
            fold,
        }
    }
}

pub(crate) fn extract(hir: &Hir) -> Extract {
    match hir.kind() {
        HirKind::Empty => Extract::empty(),
        HirKind::Literal(lit) => {
            let bytes = lit.0.as_ref();
            Extract::lit(bytes.to_vec(), fold_of_bytes(bytes))
        }
        HirKind::Class(Class::Bytes(cls)) => from_class(cls),
        HirKind::Class(Class::Unicode(_)) => Extract::unknown(),
        HirKind::Look(_) => Extract::unknown(),
        HirKind::Capture(cap) => extract(&cap.sub),
        HirKind::Concat(subs) => concat_all(subs),
        HirKind::Alternation(subs) => alt_all(subs),
        HirKind::Repetition(rep) => from_rep(rep),
    }
}

fn fold_of_bytes(bytes: &[u8]) -> FoldMode {
    if bytes.iter().any(|b| b.is_ascii_alphabetic()) {
        FoldMode::Sensitive
    } else {
        FoldMode::Neutral
    }
}

fn from_class(cls: &ClassBytes) -> Extract {
    match small_set(cls) {
        Some(v) if v.is_empty() => Extract::never(),
        Some(v) if v.len() == 1 => Extract::lit(v.clone(), fold_of_bytes(&v)),
        Some(v) if v.len() == 2 => {
            if let Some(lower) = case_pair(&v) {
                Extract::lit(vec![lower], FoldMode::Insensitive)
            } else {
                Extract::unknown()
            }
        }
        _ => Extract::unknown(),
    }
}

fn small_set(cls: &ClassBytes) -> Option<Vec<u8>> {
    let mut n = 0usize;
    for r in cls.ranges() {
        if r.start() > r.end() {
            return None;
        }
        n = n.saturating_add(usize::from(r.end() - r.start()) + 1);
        if n > 2 {
            return None;
        }
    }
    let mut out = Vec::with_capacity(n);
    for r in cls.ranges() {
        let mut b = r.start();
        loop {
            out.push(b);
            if b == r.end() {
                break;
            }
            b += 1;
        }
    }
    Some(out)
}

fn case_pair(v: &[u8]) -> Option<u8> {
    if v.len() != 2 {
        return None;
    }
    let (a, b) = (v[0], v[1]);
    if a != b && a.is_ascii_alphabetic() && a.to_ascii_lowercase() == b.to_ascii_lowercase() {
        Some(a.to_ascii_lowercase())
    } else {
        None
    }
}

fn concat_all(subs: &[Hir]) -> Extract {
    if subs.is_empty() {
        return Extract::empty();
    }
    let mut acc = extract(&subs[0]);
    for sub in &subs[1..] {
        acc = concat2(acc, extract(sub));
    }
    acc
}

fn concat2(a: Extract, b: Extract) -> Extract {
    if a.never || b.never {
        return Extract::never();
    }
    let fold = a.fold.merge(b.fold);
    let trust_exact = a.trust_exact && b.trust_exact && fold != FoldMode::Mixed;
    let always = a.always && b.always;
    let exact = match (&a.exact, &b.exact) {
        (Some(x), Some(y)) if trust_exact || fold == FoldMode::Mixed => product(x, y),
        _ => None,
    };
    // Mixed 时保留拼接结果当筛选，但不能跳过确认。
    let trust_exact = trust_exact && exact.is_some();
    let mut reqs = Vec::new();
    push_req(&mut reqs, a.best);
    reqs.extend(a.also);
    push_req(&mut reqs, b.best);
    reqs.extend(b.also);
    let (best, also) = split_best(reqs);
    Extract {
        never: false,
        always,
        exact,
        trust_exact,
        best,
        also,
        fold,
    }
}

fn alt_all(subs: &[Hir]) -> Extract {
    if subs.is_empty() {
        return Extract::never();
    }
    let mut acc = extract(&subs[0]);
    for sub in &subs[1..] {
        acc = alt2(acc, extract(sub));
    }
    acc
}

fn alt2(a: Extract, b: Extract) -> Extract {
    if a.never {
        return b;
    }
    if b.never {
        return a;
    }
    let fold = a.fold.merge(b.fold);
    let always = a.always || b.always;
    if always {
        return Extract {
            never: false,
            always: true,
            exact: None,
            trust_exact: true,
            best: None,
            also: Vec::new(),
            fold,
        };
    }
    let trust_exact = a.trust_exact && b.trust_exact && fold != FoldMode::Mixed;
    let exact = match (a.exact, b.exact) {
        (Some(x), Some(y)) => union_alts(x, y),
        _ => None,
    };
    let best = match (a.best, b.best) {
        (Some(x), Some(y)) => union_alts(x, y),
        _ => None,
    };
    let trust_exact = trust_exact && exact.is_some();
    Extract {
        never: false,
        always: false,
        exact,
        trust_exact,
        best,
        also: Vec::new(),
        fold,
    }
}

fn from_rep(rep: &Repetition) -> Extract {
    let sub = extract(&rep.sub);
    if rep.min == 0 {
        if rep.max == Some(0) {
            return Extract::empty();
        }
        // `*` / `?` / `{0,n}` 可以一次都不走，空匹配对每个 haystack 成立。
        return Extract {
            never: false,
            always: true,
            exact: None,
            trust_exact: true,
            best: None,
            also: Vec::new(),
            fold: sub.fold,
        };
    }
    if sub.never {
        return Extract::never();
    }
    let fold = sub.fold;
    let fixed = rep.max == Some(rep.min);
    let trust_exact = sub.trust_exact && fold != FoldMode::Mixed;
    let exact = if fixed {
        sub.exact
            .as_ref()
            .and_then(|alts| repeat_all(alts, rep.min))
    } else {
        None
    };
    let mut best = sub.best.clone();
    if let Some(alts) = &sub.exact {
        if alts.len() == 1 && rep.min > 1 {
            if let Some(repeated) = repeat_one(&alts[0], rep.min) {
                best = Some(vec![repeated]);
            }
        }
    }
    let (best, mut also) = match best {
        Some(b) => {
            let mut reqs = vec![b];
            reqs.extend(sub.also.iter().cloned());
            split_best(reqs)
        }
        None => (None, sub.also.clone()),
    };
    if best.is_none() {
        also.clear();
    }
    let trust_exact = trust_exact && exact.is_some();
    Extract {
        never: false,
        always: false,
        exact,
        trust_exact,
        best,
        also,
        fold,
    }
}

fn push_req(reqs: &mut Vec<Vec<Vec<u8>>>, req: Option<Vec<Vec<u8>>>) {
    if let Some(req) = req {
        if score(&req) > 0 {
            reqs.push(req);
        }
    }
}

fn split_best(reqs: Vec<Vec<Vec<u8>>>) -> (Option<Vec<Vec<u8>>>, Vec<Vec<Vec<u8>>>) {
    let reqs: Vec<Vec<Vec<u8>>> = reqs.into_iter().filter(|r| score(r) > 0).collect();
    if reqs.is_empty() {
        return (None, Vec::new());
    }
    let mut best_i = 0usize;
    let mut best_s = 0u64;
    for (i, req) in reqs.iter().enumerate() {
        let s = score(req);
        if s > best_s {
            best_s = s;
            best_i = i;
        }
    }
    let mut reqs = reqs;
    let best = reqs.swap_remove(best_i);
    if reqs.len() > 8 {
        reqs.truncate(8);
    }
    (Some(best), reqs)
}

fn score(alts: &[Vec<u8>]) -> u64 {
    if alts.is_empty() || alts.iter().any(|a| a.is_empty()) {
        return 0;
    }
    let min_len = alts.iter().map(|a| a.len()).min().unwrap_or(0) as u64;
    if min_len < 2 {
        // 单字节几乎处处命中，筛选通常比直接正则更贵。精确路径另判。
        return min_len;
    }
    min_len * 1000 / (alts.len() as u64)
}

fn union_alts(mut a: Vec<Vec<u8>>, b: Vec<Vec<u8>>) -> Option<Vec<Vec<u8>>> {
    if a.len().saturating_add(b.len()) > MAX_ALTS {
        return None;
    }
    a.extend(b);
    Some(a)
}

fn product(a: &[Vec<u8>], b: &[Vec<u8>]) -> Option<Vec<Vec<u8>>> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a.len().saturating_mul(b.len()) > MAX_ALTS {
        return None;
    }
    let mut out = Vec::with_capacity(a.len() * b.len());
    for x in a {
        for y in b {
            if x.len().saturating_add(y.len()) > MAX_LIT {
                return None;
            }
            let mut z = Vec::with_capacity(x.len() + y.len());
            z.extend_from_slice(x);
            z.extend_from_slice(y);
            out.push(z);
        }
    }
    Some(out)
}

fn repeat_one(lit: &[u8], n: u32) -> Option<Vec<u8>> {
    let n = (n as usize).min(32);
    if lit.is_empty() || lit.len().saturating_mul(n) > 64 {
        return None;
    }
    Some(lit.repeat(n))
}

fn repeat_all(alts: &[Vec<u8>], n: u32) -> Option<Vec<Vec<u8>>> {
    if n == 0 {
        return Some(vec![Vec::new()]);
    }
    if n == 1 {
        return Some(alts.to_vec());
    }
    if alts.len() == 1 {
        return repeat_one(&alts[0], n).map(|s| vec![s]);
    }
    let n_usz = n as usize;
    if n_usz > 4 || alts.len() > 4 {
        return None;
    }
    let count = alts.len().checked_pow(n)?;
    if count > MAX_ALTS {
        return None;
    }
    let mut cur = alts.to_vec();
    for _ in 1..n_usz {
        cur = product(&cur, alts)?;
    }
    Some(cur)
}

/// 字面量被字节类重复隔开，例如 `foo.{0,80}bar` 或 `foo.*bar.*baz`。
/// 前导/尾随且最少匹配 0 次的类重复可以丢掉，它们不改变 `is_match`。
#[derive(Clone, Debug)]
pub(crate) struct MiddleGap {
    pub min: usize,
    pub max: Option<usize>,
    pub bits: Box<[u8; 256]>,
}

#[derive(Clone, Debug)]
pub(crate) struct LitGaps {
    pub parts: Vec<Vec<u8>>,
    pub gaps: Vec<MiddleGap>,
    pub fold: FoldMode,
}

enum Atom {
    Lit(Vec<u8>, FoldMode),
    Gap(MiddleGap),
}

pub(crate) fn literal_gaps(hir: &Hir) -> Option<LitGaps> {
    if !hir.properties().look_set().is_empty() {
        return None;
    }
    let mut raw = Vec::new();
    if !atoms(hir, &mut raw) || raw.is_empty() {
        return None;
    }
    compact(raw)
}

fn atoms(hir: &Hir, out: &mut Vec<Atom>) -> bool {
    match hir.kind() {
        HirKind::Empty => true,
        HirKind::Capture(cap) => atoms(&cap.sub, out),
        HirKind::Concat(subs) => subs.iter().all(|sub| atoms(sub, out)),
        HirKind::Literal(lit) => {
            let bytes = lit.0.as_ref();
            if bytes.is_empty() {
                return true;
            }
            out.push(Atom::Lit(bytes.to_vec(), fold_of_bytes(bytes)));
            true
        }
        HirKind::Class(Class::Bytes(cls)) => match class_as_lit(cls) {
            Some(atom) => {
                out.push(atom);
                true
            }
            None => false,
        },
        HirKind::Repetition(rep) => {
            if let Some(bits) = class_bits(&rep.sub) {
                if rep.max.is_some_and(|max| max < rep.min) {
                    return false;
                }
                out.push(Atom::Gap(MiddleGap {
                    min: rep.min as usize,
                    max: rep.max.map(|max| max as usize),
                    bits,
                }));
                return true;
            }
            false
        }
        _ => false,
    }
}

fn class_as_lit(cls: &ClassBytes) -> Option<Atom> {
    match small_set(cls) {
        Some(v) if v.len() == 1 => Some(Atom::Lit(v.clone(), fold_of_bytes(&v))),
        Some(v) if v.len() == 2 => case_pair(&v).map(|lower| Atom::Lit(vec![lower], FoldMode::Insensitive)),
        _ => None,
    }
}

fn class_bits(hir: &Hir) -> Option<Box<[u8; 256]>> {
    match hir.kind() {
        HirKind::Class(Class::Bytes(cls)) => Some(bitmap(cls)),
        HirKind::Capture(cap) => class_bits(&cap.sub),
        _ => None,
    }
}

fn compact(raw: Vec<Atom>) -> Option<LitGaps> {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    let mut gaps: Vec<MiddleGap> = Vec::new();
    let mut fold = FoldMode::Neutral;
    for atom in raw {
        match atom {
            Atom::Lit(bytes, mode) => {
                fold = fold.merge(mode);
                if gaps.len() == parts.len() && !parts.is_empty() {
                    let empty = gaps
                        .last()
                        .is_some_and(|open| open.min == 0 && open.max == Some(0));
                    if empty {
                        gaps.pop();
                        parts.last_mut()?.extend_from_slice(&bytes);
                        continue;
                    }
                }
                if gaps.len() + 1 == parts.len() {
                    parts.last_mut()?.extend_from_slice(&bytes);
                } else {
                    parts.push(bytes);
                }
            }
            Atom::Gap(gap) => {
                if parts.is_empty() {
                    if gap.min == 0 {
                        continue;
                    }
                    return None;
                }
                if gaps.len() == parts.len() {
                    let last = gaps.last_mut()?;
                    if last.bits.as_ref() != gap.bits.as_ref() {
                        return None;
                    }
                    last.min = last.min.saturating_add(gap.min);
                    last.max = match (last.max, gap.max) {
                        (Some(a), Some(b)) => Some(a.saturating_add(b)),
                        _ => None,
                    };
                } else {
                    gaps.push(gap);
                }
            }
        }
    }
    if gaps.len() == parts.len() {
        let trailing = gaps.pop()?;
        if trailing.min > 0 {
            return None;
        }
    }
    if parts.is_empty() || gaps.len() + 1 != parts.len() || fold == FoldMode::Mixed {
        return None;
    }
    if parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    Some(LitGaps { parts, gaps, fold })
}

/// 整段 HIR 是「一个字节类重复至少 n 次」。锚点、交替不算。
///
/// 非锚定搜索下，`class{n,m}` 只要出现一段长度 ≥ n 的连续字节即可，上限不影响 `is_match`。
pub(crate) fn class_repetition(hir: &Hir) -> Option<(Box<[u8; 256]>, usize)> {
    match hir.kind() {
        HirKind::Class(Class::Bytes(cls)) => Some((bitmap(cls), 1)),
        HirKind::Capture(cap) => class_repetition(&cap.sub),
        HirKind::Repetition(rep) => {
            if rep.min == 0 {
                return None;
            }
            let (bits, inner) = class_repetition(&rep.sub)?;
            if inner != 1 {
                return None;
            }
            Some((bits, rep.min as usize))
        }
        _ => None,
    }
}

fn bitmap(cls: &ClassBytes) -> Box<[u8; 256]> {
    let mut bits = Box::new([0u8; 256]);
    for range in cls.ranges() {
        let mut b = range.start();
        loop {
            bits[b as usize] = 1;
            if b == range.end() {
                break;
            }
            b += 1;
        }
    }
    bits
}

/// 整个模式是否可能吃进 `byte`。看不准就返回 true。
pub(crate) fn byte_possible(hir: &Hir, byte: u8) -> bool {
    match hir.kind() {
        HirKind::Empty | HirKind::Look(_) => false,
        HirKind::Literal(lit) => lit.0.contains(&byte),
        HirKind::Class(Class::Bytes(cls)) => cls.ranges().iter().any(|r| r.start() <= byte && byte <= r.end()),
        HirKind::Class(Class::Unicode(_)) => true,
        HirKind::Capture(cap) => byte_possible(&cap.sub, byte),
        HirKind::Concat(subs) | HirKind::Alternation(subs) => subs.iter().any(|s| byte_possible(s, byte)),
        HirKind::Repetition(rep) => {
            if rep.max == Some(0) {
                false
            } else {
                byte_possible(&rep.sub, byte)
            }
        }
    }
}
