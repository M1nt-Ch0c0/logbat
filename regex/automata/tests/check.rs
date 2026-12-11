use automata::AutomataRex;
use logbat_regex::{check_rex, content_spans, Rex};
use logbat_types::{append_threadtime, Newline, SEED_BENCH};

#[test]
fn check_rex_on_threadtime() {
    for nl in [Newline::Lf, Newline::Crlf, Newline::Mixed] {
        let mut file = Vec::new();
        append_threadtime(&mut file, 200, SEED_BENCH, 0, nl);
        let lines = content_spans(&file);
        check_rex::<AutomataRex>(&file, &lines).unwrap();
    }
}

#[test]
fn foo_newline_bar_does_not_cross_and_caret_bar_hits_second_line() {
    let file = b"foo\nbar\n";
    let lines = content_spans(file);
    assert_eq!(lines.len(), 2);

    let rex = AutomataRex::compile("foo\nbar", false).unwrap();
    let mut out = vec![99];
    rex.hits(file, &lines, &mut out).unwrap();
    assert!(out.is_empty(), "foo\\nbar must not match adjacent lines");

    let rex = AutomataRex::compile("^bar", false).unwrap();
    rex.hits(file, &lines, &mut out).unwrap();
    assert_eq!(out, vec![1], "^bar matches only the second line");
}

#[test]
fn invalid_pattern_is_non_empty_error() {
    match AutomataRex::compile("(", false) {
        Ok(_) => panic!("invalid pattern must fail"),
        Err(err) => assert!(!err.is_empty()),
    }
}

#[test]
fn agrees_with_line_oracle() {
    let crafted = b"\
foo\n\
bar\n\
foo\r\n\
bar\r\n\
Caught the window\r\n\
Caught\n\
window\n\
\n\
a\rb\n\
a\r\n\
BINDER\n\
binder\n\
123\n\
12345\n\
alpha xx Caught\n\
fooXbar\n\
foo\n\
bar\n";
    let patterns = [
        ("foo\nbar", false),
        ("^bar", false),
        ("bar$", false),
        ("^bar$", false),
        ("Caught.*window", false),
        ("alpha.{0,80}Caught", false),
        ("error|fatal", false),
        ("[0-9]{4,}", false),
        ("binder", true),
        ("binder", false),
        (".", false),
        (".*", false),
        ("a*", false),
        ("^$", false),
        (r"\n?bar", false),
        (r"\r?bar", false),
        (r"a\r?", false),
        (r"a\rb", false),
        (r"foo\b", false),
        (r"foo\B", false),
        ("(?s)foo.bar", false),
        (r"\s+", false),
        ("café", true),
    ];
    for (pattern, fold) in patterns {
        assert_oracle(crafted, pattern, fold);
    }

    let mut file = Vec::new();
    append_threadtime(&mut file, 300, SEED_BENCH, 0, Newline::Mixed);
    for (pattern, fold) in [
        ("Caught", false),
        ("error|fatal", false),
        ("[0-9]{4,}", false),
        ("binder", true),
        ("Caught.*window", false),
        ("alpha.{0,80}Caught", false),
        ("^E", false),
        ("s$", false),
        ("foo\nbar", false),
        (r"(?m)^E", false),
        ("(?s).", false),
        (".*", false),
    ] {
        assert_oracle(&file, pattern, fold);
    }
}

fn assert_oracle(file: &[u8], pattern: &str, fold: bool) {
    let lines = content_spans(file);
    let slices: Vec<&[u8]> = lines
        .iter()
        .map(|span| &file[span.start as usize..span.end as usize])
        .collect();
    let expect = logbat_filter::regex_line_hits(&slices, pattern, fold).expect("oracle");
    let rex = AutomataRex::compile(pattern, fold).unwrap_or_else(|err| {
        panic!("compile {pattern:?}: {err}");
    });
    let mut got = vec![u32::MAX];
    rex.hits(file, &lines, &mut got).unwrap();
    assert_eq!(got, expect, "pattern {pattern:?} fold={fold}");
}

#[test]
fn bulk_match_in_gap_does_not_hide_overlapping_span_match() {
    let file = b"aaaaa";
    let spans = [logbat_types::ByteSpan::new(1, 5)];
    let rex = AutomataRex::compile("aaaa", false).unwrap();
    let mut hits = Vec::new();
    rex.hits(file, &spans, &mut hits).unwrap();
    assert_eq!(hits, vec![0]);
}
