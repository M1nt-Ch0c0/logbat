//! logbat 共享契约。只有本 crate 定义字节、偏移、错误和基准记录。
//! 语义说明见仓库根目录 `CONTRACT.md`。性能实现不放在这里。

mod bench;
mod error;
mod gen;
mod level;
mod line;
mod span;
mod vectors;

pub use bench::{
    bench_report_path, cpu_brand, latency_ns, mib_per_s, sample_from_elapsed, time_ns, write_report, Machine, Sample,
};
pub use error::Error;
pub use gen::{append_threadtime, Newline, XorShift64, SEED_BENCH, SEED_DIFF};
pub use level::{line_kept, Level, LevelFilter};
pub use line::{CandidateSet, LineIndex, ParsedLine, TimeOfDay};
pub use span::{ByteOffset, ByteSpan, LineSpan, ScanState};
pub use vectors::{
    filter_cases, match_cases, parse_cases, scan_cases, FilterCase, MatchCase, ParseCase, ScanCase,
};

/// 扫描一块字节，把完成的行追加进 `out`，返回下一块要带上的状态。
pub type ScanFn = fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState;

/// 解析一行 threadtime 内容（不含终结符）。`base` 是 `line[0]` 的绝对偏移。
pub type ParseFn = fn(ByteOffset, &[u8]) -> ParsedLine;

/// 追加绝对偏移上的子串命中。空 needle 返回 [`Error::EmptyNeedle`]。
pub type FindFn =
    fn(ByteOffset, &[u8], &[u8], bool, &mut Vec<ByteSpan>) -> Result<(), Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_severity_matches_lognote() {
        assert_eq!(Level::Verbose.severity(), 1);
        assert_eq!(Level::Debug.severity(), 2);
        assert_eq!(Level::Info.severity(), 3);
        assert_eq!(Level::Warn.severity(), 4);
        assert_eq!(Level::Error.severity(), 5);
        assert_eq!(Level::Fatal.severity(), 6);
        assert!(LevelFilter::at_least(Level::Info).allows(None));
        assert!(!LevelFilter::at_least(Level::Info).allows(Some(Level::Debug)));
        assert!(LevelFilter::at_least(Level::Info).allows(Some(Level::Fatal)));
        assert!(!LevelFilter::at_least(Level::Info).allows(Some(Level::Silent)));
    }

    #[test]
    fn filter_cases_match_line_kept() {
        for case in filter_cases() {
            assert_eq!(
                line_kept(
                    case.level,
                    case.include_empty,
                    case.include_hit,
                    case.exclude_hit,
                    case.filter
                ),
                case.keep,
                "{}",
                case.name
            );
        }
    }

    #[test]
    fn parse_case_slices_point_at_claimed_bytes() {
        for case in parse_cases() {
            let line = case.line;
            let base = case.base;
            assert_eq!(case.expect.content.start, base);
            assert_eq!(case.expect.content.end, base + line.len() as u64);
            if case.expect.well_formed {
                let tag = slice(line, base, case.expect.tag);
                let msg = slice(line, base, case.expect.message);
                assert!(
                    case.expect.tag.start <= case.expect.tag.end,
                    "{}",
                    case.name
                );
                assert!(msg.len() + tag.len() <= line.len(), "{}", case.name);
                if case.name == "canonical" {
                    assert_eq!(tag, b"Binder");
                    assert_eq!(msg, b"Caught");
                }
                if case.name == "empty_tag" {
                    assert!(tag.is_empty());
                    assert_eq!(msg, b"message");
                }
                if case.name == "inner_space_tag" {
                    assert_eq!(tag, b"Test2 test");
                    assert_eq!(msg, b"msg");
                }
                if case.name == "utf8_msg" {
                    assert_eq!(msg, "你好".as_bytes());
                }
            } else {
                assert!(case.expect.time.is_none(), "{}", case.name);
                assert!(case.expect.pid.is_none(), "{}", case.name);
                assert!(case.expect.level.is_none(), "{}", case.name);
                assert!(case.expect.tag.is_empty());
                assert!(case.expect.message.is_empty());
            }
        }
    }

    fn slice(line: &[u8], base: u64, span: ByteSpan) -> &[u8] {
        let s = (span.start - base) as usize;
        let e = (span.end - base) as usize;
        &line[s..e]
    }

    #[test]
    fn scan_cases_are_internally_consistent() {
        for case in scan_cases() {
            let mut cursor = case
                .state_in
                .partial_start
                .unwrap_or(case.base);
            for (i, line) in case.expect.iter().enumerate() {
                assert_eq!(line.content.start, cursor, "{} #{i}", case.name);
                assert!(line.terminator_len <= 2, "{}", case.name);
                assert!(line.content.end >= line.content.start, "{}", case.name);
                cursor = line.next_start();
            }
            if case.name == "over-4gib" {
                assert!(case.base > 4 * 1024 * 1024 * 1024);
                assert_eq!(case.expect[0].content.start, case.base);
            }
        }
    }

    #[test]
    fn match_overlap_and_phrase_counts() {
        let cases = match_cases();
        let overlap = cases.iter().find(|c| c.name == "overlap-aa").unwrap();
        assert_eq!(overlap.hits.len(), 3);
        let phrase = cases.iter().find(|c| c.name == "phrase").unwrap();
        assert_eq!(phrase.hits.len(), 1);
        assert_eq!(phrase.hits[0].len(), 7);
        let twice = cases.iter().find(|c| c.name == "absolute-base").unwrap();
        assert_eq!(twice.hits.len(), 2);
        assert_eq!(twice.hits[1], ByteSpan::new(1003, 1006));
    }

    #[test]
    fn generator_first_line_snapshot() {
        let mut v = Vec::new();
        append_threadtime(&mut v, 1, SEED_DIFF, 0, Newline::Lf);
        assert_eq!(
            v,
            b"06-19 11:59:48.054  87368  91125 W Test    : window Caught window\n" as &[u8]
        );
    }

    #[test]
    fn generator_is_deterministic_and_mixed_newline() {
        let mut a = Vec::new();
        let mut b = Vec::new();
        append_threadtime(&mut a, 20, SEED_DIFF, 4, Newline::Mixed);
        append_threadtime(&mut b, 20, SEED_DIFF, 4, Newline::Mixed);
        assert_eq!(a, b);
        assert!(a.windows(14).any(|w| w == b"not-threadtime"));
        assert!(a.contains(&b'\n'));
        assert!(a.contains(&b'\r'));
    }

    #[test]
    fn xorshift_changes() {
        let mut g = XorShift64::new(SEED_DIFF);
        let a = g.next_u64();
        let b = g.next_u64();
        assert_ne!(a, b);
    }
}
