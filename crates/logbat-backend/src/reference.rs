//! 慢但独立的参照。后端的过滤结果必须和这里逐行相同。
//!
//! 扫描用标量，解析用基线，字面量用朴素子串。不要用这份实现当竞速方案。

use logbat_match::find_baseline;
use logbat_parse::parse_baseline;
use logbat_scan::scan_scalar;
use logbat_types::{line_kept, Level, LineSpan, ScanState};

use crate::FilterSpec;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawLine {
    pub span: LineSpan,
    pub level: Option<Level>,
}

#[derive(Clone, Debug)]
pub struct Recomputed {
    pub raw: Vec<RawLine>,
    /// 保留下来的原始行号，升序。
    pub kept: Vec<u64>,
}

pub fn recompute(bytes: &[u8], spec: &FilterSpec<'_>) -> Recomputed {
    let mut spans = Vec::new();
    scan_scalar(0, bytes, ScanState::default(), true, &mut spans);
    let mut raw = Vec::with_capacity(spans.len());
    let mut kept = Vec::new();
    let mut hits = Vec::new();
    for (i, span) in spans.iter().copied().enumerate() {
        let start = span.content.start as usize;
        let end = span.content.end as usize;
        let text = &bytes[start..end];
        let parsed = parse_baseline(span.content.start, text);
        let include_hit = if spec.include.is_empty() {
            false
        } else {
            spec.include.iter().any(|needle| {
                hits.clear();
                find_baseline(span.content.start, text, needle, spec.ascii_case_fold, &mut hits)
                    .expect("bench needles are non-empty");
                !hits.is_empty()
            })
        };
        let exclude_hit = spec.exclude.iter().any(|needle| {
            hits.clear();
            find_baseline(span.content.start, text, needle, spec.ascii_case_fold, &mut hits)
                .expect("bench needles are non-empty");
            !hits.is_empty()
        });
        if line_kept(
            parsed.level,
            spec.include.is_empty(),
            include_hit,
            exclude_hit,
            spec.level,
        ) {
            kept.push(i as u64);
        }
        raw.push(RawLine {
            span,
            level: parsed.level,
        });
    }
    Recomputed { raw, kept }
}
