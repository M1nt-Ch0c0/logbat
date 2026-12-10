use crate::{
    ByteOffset, ByteSpan, Level, LevelFilter, LineSpan, ParsedLine, ScanState, TimeOfDay,
};

/// 规范性扫描用例。所有扫描候选必须逐条匹配，包括携带状态。
#[derive(Clone, Debug)]
pub struct ScanCase {
    pub name: &'static str,
    pub base: ByteOffset,
    pub buf: &'static [u8],
    pub state_in: ScanState,
    pub eof: bool,
    pub expect: &'static [LineSpan],
    pub state_out: ScanState,
}

/// 规范性 threadtime 用例。快慢路径都必须与 `expect` 全字段相等。
#[derive(Clone, Debug)]
pub struct ParseCase {
    pub name: &'static str,
    pub base: ByteOffset,
    pub line: &'static [u8],
    pub expect: ParsedLine,
}

/// 规范性子串用例。命中是绝对偏移，重叠匹配全部返回。
/// `empty_needle` 为真时函数必须返回 [`crate::Error::EmptyNeedle`]，`hits` 为空。
#[derive(Clone, Debug)]
pub struct MatchCase {
    pub name: &'static str,
    pub base: ByteOffset,
    pub hay: &'static [u8],
    pub needle: &'static [u8],
    pub ascii_case_fold: bool,
    pub hits: &'static [ByteSpan],
    pub empty_needle: bool,
}

const L_AB_EOF: &[LineSpan] = &[LineSpan::new(0, 2, 0)];
const L_AB_NL: &[LineSpan] = &[LineSpan::new(0, 2, 1)];
const L_TWO_EMPTY: &[LineSpan] = &[LineSpan::new(0, 0, 1), LineSpan::new(1, 1, 1)];
const L_CRLF_EMPTY: &[LineSpan] = &[LineSpan::new(0, 0, 2)];
const L_A_CRLF: &[LineSpan] = &[LineSpan::new(0, 1, 2)];
const L_CRLF_SPLIT: &[LineSpan] = &[LineSpan::new(0, 3, 2), LineSpan::new(5, 8, 1)];
const L_CR_THEN_B: &[LineSpan] = &[LineSpan::new(0, 3, 1)];
const L_CR_EOF: &[LineSpan] = &[LineSpan::new(0, 2, 0)];
const L_FIRST: &[LineSpan] = &[LineSpan::new(0, 3, 1)];
const L_REST: &[LineSpan] = &[LineSpan::new(4, 7, 0)];
const L_THREE: &[LineSpan] = &[
    LineSpan::new(0, 1, 1),
    LineSpan::new(2, 3, 1),
    LineSpan::new(4, 5, 0),
];
const L_TWO_CRLF: &[LineSpan] = &[LineSpan::new(0, 1, 2), LineSpan::new(3, 3, 2)];
const L_CR_EOF_CARRY: &[LineSpan] = &[LineSpan::new(0, 4, 0)];
const GIB: u64 = 5 * 1024 * 1024 * 1024;
const L_OVER_4G: &[LineSpan] = &[LineSpan::new(GIB, GIB + 2, 1)];

pub fn scan_cases() -> Vec<ScanCase> {
    vec![
        ScanCase {
            name: "empty",
            base: 0,
            buf: b"",
            state_in: ScanState::default(),
            eof: false,
            expect: &[],
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "empty-eof",
            base: 0,
            buf: b"",
            state_in: ScanState::default(),
            eof: true,
            expect: &[],
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "partial",
            base: 0,
            buf: b"ab",
            state_in: ScanState::default(),
            eof: false,
            expect: &[],
            state_out: ScanState::new(Some(0), false),
        },
        ScanCase {
            name: "no-trailing-nl",
            base: 0,
            buf: b"ab",
            state_in: ScanState::default(),
            eof: true,
            expect: L_AB_EOF,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "lf",
            base: 0,
            buf: b"ab\n",
            state_in: ScanState::default(),
            eof: false,
            expect: L_AB_NL,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "two-empty",
            base: 0,
            buf: b"\n\n",
            state_in: ScanState::default(),
            eof: false,
            expect: L_TWO_EMPTY,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "crlf-empty",
            base: 0,
            buf: b"\r\n",
            state_in: ScanState::default(),
            eof: false,
            expect: L_CRLF_EMPTY,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "crlf-then-partial",
            base: 0,
            buf: b"a\r\nb",
            state_in: ScanState::default(),
            eof: false,
            expect: L_A_CRLF,
            state_out: ScanState::new(Some(3), false),
        },
        ScanCase {
            name: "cr-at-end",
            base: 0,
            buf: b"abc\r",
            state_in: ScanState::default(),
            eof: false,
            expect: &[],
            state_out: ScanState::new(Some(0), true),
        },
        ScanCase {
            name: "crlf-across-chunks",
            base: 4,
            buf: b"\ndef\n",
            state_in: ScanState::new(Some(0), true),
            eof: false,
            expect: L_CRLF_SPLIT,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "bare-cr-is-content",
            base: 2,
            buf: b"b\n",
            state_in: ScanState::new(Some(0), true),
            eof: false,
            expect: L_CR_THEN_B,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "bare-cr-at-eof",
            base: 0,
            buf: b"a\r",
            state_in: ScanState::default(),
            eof: true,
            expect: L_CR_EOF,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "cr-in-middle",
            base: 0,
            buf: b"a\rb",
            state_in: ScanState::default(),
            eof: false,
            expect: &[],
            state_out: ScanState::new(Some(0), false),
        },
        ScanCase {
            name: "cross-chunk-partial-first",
            base: 0,
            buf: b"abc\nde",
            state_in: ScanState::default(),
            eof: false,
            expect: L_FIRST,
            state_out: ScanState::new(Some(4), false),
        },
        ScanCase {
            name: "cross-chunk-partial-last",
            base: 6,
            buf: b"f",
            state_in: ScanState::new(Some(4), false),
            eof: true,
            expect: L_REST,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "three-lines-no-final-nl",
            base: 0,
            buf: b"a\nb\nc",
            state_in: ScanState::default(),
            eof: true,
            expect: L_THREE,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "two-crlf",
            base: 0,
            buf: b"a\r\n\r\n",
            state_in: ScanState::default(),
            eof: false,
            expect: L_TWO_CRLF,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "flush-carried-cr",
            base: 4,
            buf: b"",
            state_in: ScanState::new(Some(0), true),
            eof: true,
            expect: L_CR_EOF_CARRY,
            state_out: ScanState::default(),
        },
        ScanCase {
            name: "over-4gib",
            base: GIB,
            buf: b"ab\n",
            state_in: ScanState::default(),
            eof: false,
            expect: L_OVER_4G,
            state_out: ScanState::default(),
        },
    ]
}

#[path = "parse_cases_inc.rs"]
mod parse_cases_inc;

pub fn parse_cases() -> Vec<ParseCase> {
    let mut out = Vec::new();
    parse_cases_inc::push(&mut out);
    out
}

const H_OVERLAP: &[ByteSpan] = &[
    ByteSpan::new(0, 2),
    ByteSpan::new(1, 3),
    ByteSpan::new(2, 4),
];
const H_FOLD: &[ByteSpan] = &[ByteSpan::new(10, 12)];
const H_MID: &[ByteSpan] = &[ByteSpan::new(11, 13)];
const H_PHRASE: &[ByteSpan] = &[ByteSpan::new(12, 19)];
const H_INSIDE: &[ByteSpan] = &[ByteSpan::new(3, 6)];
const H_BASE: &[ByteSpan] = &[ByteSpan::new(1000, 1003), ByteSpan::new(1003, 1006)];

pub fn match_cases() -> Vec<MatchCase> {
    vec![
        MatchCase {
            name: "overlap-aa",
            base: 0,
            hay: b"aaaa",
            needle: b"aa",
            ascii_case_fold: false,
            hits: H_OVERLAP,
            empty_needle: false,
        },
        MatchCase {
            name: "fold-hit",
            base: 10,
            hay: b"Abc",
            needle: b"ab",
            ascii_case_fold: true,
            hits: H_FOLD,
            empty_needle: false,
        },
        MatchCase {
            name: "fold-off-miss",
            base: 0,
            hay: b"Abc",
            needle: b"ab",
            ascii_case_fold: false,
            hits: &[],
            empty_needle: false,
        },
        MatchCase {
            name: "fold-middle",
            base: 10,
            hay: b"aAb",
            needle: b"ab",
            ascii_case_fold: true,
            hits: H_MID,
            empty_needle: false,
        },
        MatchCase {
            name: "no-unicode-fold",
            base: 0,
            hay: "Ä".as_bytes(),
            needle: "ä".as_bytes(),
            ascii_case_fold: true,
            hits: &[],
            empty_needle: false,
        },
        MatchCase {
            name: "empty-needle",
            base: 0,
            hay: b"abc",
            needle: b"",
            ascii_case_fold: false,
            hits: &[],
            empty_needle: true,
        },
        MatchCase {
            name: "phrase",
            base: 10,
            hay: b"xxfoo bar yy",
            needle: b"foo bar",
            ascii_case_fold: false,
            hits: H_PHRASE,
            empty_needle: false,
        },
        MatchCase {
            name: "phrase-fold",
            base: 10,
            hay: b"xxFoo Bar yy",
            needle: b"foo bar",
            ascii_case_fold: true,
            hits: H_PHRASE,
            empty_needle: false,
        },
        MatchCase {
            name: "substring-not-word",
            base: 0,
            hay: b"foobar",
            needle: b"bar",
            ascii_case_fold: false,
            hits: H_INSIDE,
            empty_needle: false,
        },
        MatchCase {
            name: "needle-longer",
            base: 0,
            hay: b"ab",
            needle: b"abcd",
            ascii_case_fold: false,
            hits: &[],
            empty_needle: false,
        },
        MatchCase {
            name: "absolute-base",
            base: 1000,
            hay: b"xyzxyz",
            needle: b"xyz",
            ascii_case_fold: false,
            hits: H_BASE,
            empty_needle: false,
        },
    ]
}

#[derive(Clone, Copy, Debug)]
pub struct FilterCase {
    pub name: &'static str,
    pub level: Option<Level>,
    pub include_empty: bool,
    pub include_hit: bool,
    pub exclude_hit: bool,
    pub filter: LevelFilter,
    pub keep: bool,
}

pub fn filter_cases() -> Vec<FilterCase> {
    let info = LevelFilter::at_least(Level::Info);
    vec![
        FilterCase {
            name: "verbose-below",
            level: Some(Level::Verbose),
            include_empty: true,
            include_hit: false,
            exclude_hit: false,
            filter: info,
            keep: false,
        },
        FilterCase {
            name: "info-kept",
            level: Some(Level::Info),
            include_empty: true,
            include_hit: false,
            exclude_hit: false,
            filter: info,
            keep: true,
        },
        FilterCase {
            name: "raw-kept-by-threshold",
            level: None,
            include_empty: true,
            include_hit: false,
            exclude_hit: false,
            filter: info,
            keep: true,
        },
        FilterCase {
            name: "silent-not-in-threshold",
            level: Some(Level::Silent),
            include_empty: true,
            include_hit: false,
            exclude_hit: false,
            filter: info,
            keep: false,
        },
        FilterCase {
            name: "include-miss",
            level: Some(Level::Error),
            include_empty: false,
            include_hit: false,
            exclude_hit: false,
            filter: info,
            keep: false,
        },
        FilterCase {
            name: "include-hit",
            level: Some(Level::Error),
            include_empty: false,
            include_hit: true,
            exclude_hit: false,
            filter: info,
            keep: true,
        },
        FilterCase {
            name: "exclude-wins",
            level: Some(Level::Fatal),
            include_empty: false,
            include_hit: true,
            exclude_hit: true,
            filter: info,
            keep: false,
        },
        FilterCase {
            name: "exact-debug",
            level: Some(Level::Debug),
            include_empty: true,
            include_hit: false,
            exclude_hit: false,
            filter: LevelFilter::exact(Level::Debug),
            keep: true,
        },
        FilterCase {
            name: "exact-debug-miss-info",
            level: Some(Level::Info),
            include_empty: true,
            include_hit: false,
            exclude_hit: false,
            filter: LevelFilter::exact(Level::Debug),
            keep: false,
        },
    ]
}

