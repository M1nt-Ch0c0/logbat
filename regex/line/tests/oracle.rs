use logbat_regex::Rex;
use logbat_regex_line::LineRex;

#[test]
fn matches_line_oracle() {
    let file = b"\
01-02 03:04:05.000  1  1 I Caught a window\n\
01-02 03:04:05.000  1  1 E fatal error code 12345\n\
01-02 03:04:05.000  1  1 I Binder transaction\n\
alpha then Caught\n\
foo\r\n\
bar\n";
    let lines = logbat_regex::content_spans(file);
    logbat_regex::check_rex::<LineRex>(file, &lines).expect("line rex matches oracle");
}

#[test]
fn newline_in_pattern_does_not_cross_lines() {
    let file = b"foo\nbar\nfoobar\nfoo\nbar";
    let lines = logbat_regex::content_spans(file);
    let rex = LineRex::compile("foo\nbar", false).expect("pattern compiles");
    let mut out = vec![7];
    rex.hits(file, &lines, &mut out).unwrap();
    assert!(out.is_empty(), "adjacent lines must not match foo\\nbar");
}
