use logbat_regex::{check_rex, content_spans, Rex};
use logbat_types::{append_threadtime, ByteSpan, Newline, SEED_BENCH};
use regex_prefilter::PrefilterRex;

#[test]
fn check_rex_on_threadtime() {
    let mut file = Vec::new();
    append_threadtime(&mut file, 2500, SEED_BENCH, 17, Newline::Mixed);
    let lines = content_spans(&file);
    check_rex::<PrefilterRex>(&file, &lines).expect("oracle mismatch");
}

#[test]
fn routes_for_race_patterns() {
    let route = |pat: &str, fold: bool| PrefilterRex::compile(pat, fold).unwrap().route();
    assert_eq!(route("Caught", false), "literal");
    assert_eq!(route("error|fatal", false), "literal");
    assert_eq!(route("[0-9]{4,}", false), "scan-class");
    assert_eq!(route("binder", true), "literal");
    assert_eq!(route("Caught.*window", false), "gap");
    assert_eq!(route("alpha.{0,80}Caught", false), "gap");
    match PrefilterRex::compile("(", false) {
        Err(err) => assert!(!err.is_empty()),
        Ok(_) => panic!("invalid pattern must fail"),
    }
}

#[test]
fn newline_does_not_cross_lines() {
    let file = b"foo\nbar\r\nfoo\r\nbar";
    let lines = content_spans(file);
    let mut out = Vec::new();
    let rex = PrefilterRex::compile(r"foo\nbar", false).unwrap();
    rex.hits(file, &lines, &mut out).unwrap();
    assert!(out.is_empty(), "must not match across lines: {out:?}");

    let whole = [ByteSpan::new(0, file.len() as u64)];
    rex.hits(file, &whole, &mut out).unwrap();
    assert_eq!(out, vec![0]);
}

#[test]
fn matches_oracle_on_adversarial_lines() {
    let mut file = Vec::new();
    let samples: &[&[u8]] = &[
        b"",
        b"Caught",
        b"caught",
        b"CAUGHT",
        b"window Caught window",
        b"Caught window",
        b"windowCaught",
        b"alpha Caught",
        b"alpha".as_slice(),
        b"Caught alpha",
        b"binder",
        b"Binder",
        b"BINDER",
        b"error",
        b"fatal",
        b"errorfatal",
        b"123",
        b"1234",
        b"12345",
        b"12\x0034",
        b"abcd",
        b"foo",
        b"bar",
        b"foobar",
        b"a",
        b"aa",
        b"aaaa",
        b"aaaab",
        b"b",
        b"x",
        b"^$",
        &[0xC9],
        &[0xE9],
        &[0xC9, b'a'],
        b"  binder  ",
        b"nope",
        b"alpha....Caught",
        b"Caught.*window",
        b"90909",
        b"0",
    ];
    for (i, sample) in samples.iter().enumerate() {
        file.extend_from_slice(sample);
        if i % 3 == 2 {
            file.push(b'\r');
        }
        file.push(b'\n');
    }
    // 一行里塞进全部字节，确认不会把 CR/LF 的跨行命中算进来。
    for b in 0u8..=255 {
        if b != b'\n' && b != b'\r' {
            file.push(b);
        }
    }
    file.extend_from_slice(b"\r\n");
    file.extend_from_slice(b"foo\nbar");
    // 最后没有换行的半行，扫描器不会把它当成一行。
    let lines = content_spans(&file);
    let patterns = [
        ("Caught", false),
        ("error|fatal", false),
        ("[0-9]{4,}", false),
        ("binder", true),
        ("binder", false),
        ("Caught.*window", false),
        ("alpha.{0,80}Caught", false),
        ("^Caught$", false),
        ("^Caught", false),
        ("Caught$", false),
        (r"foo\nbar", false),
        ("a*", false),
        ("a+", false),
        ("a{4}", false),
        ("a{4,}", false),
        ("(?:ab){2}", false),
        ("foo|bar|baz", false),
        ("(foo|bar)baz", false),
        ("foo(bar|baz)", false),
        ("(?i)error", false),
        ("error", true),
        (".", false),
        (".*", false),
        ("^$", false),
        (r"\bCaught\b", false),
        ("Caught|fatal.*window", false),
        ("[a-z]{3,}", false),
        (r"\d{4,}", false),
        ("(?i)[a-z]{3}", false),
        ("foo|", false),
        ("", false),
        ("(?:Caught)", false),
        ("Caught{1}", false),
        ("x|y", false),
        ("(?i)binder", false),
        (r"(?i)\xC9", false),
        (r"\xC9", true),
        ("[Bb]inder", false),
        ("Caught.{0,80}window", false),
        ("window.*Caught", false),
        ("(?i)alpha.{0,80}caught", false),
        ("binder|Caught", false),
        ("a*b*", false),
        ("a*b", false),
        ("^.*Caught", false),
        (r"(?m)^[0-9]{4}", false),
        ("(?s).", false),
        (r"a+\r?", false),
        (r"a+\n?", false),
        ("[0-9]{4,10}", false),
        (".{3,}", false),
        ("[^0-9]{8,}", false),
        ("[0-9]{4,}|abcd", false),
        (r"\bbinder\b", true),
        ("foo(?:bar)?", false),
        ("(?:Caught){2}", false),
        ("error|fatal|warn", false),
    ];
    for (pattern, fold) in patterns {
        assert_same(&file, &lines, pattern, fold);
    }
}

#[test]
fn gap_distance_and_order() {
    let mut far = b"alpha ".to_vec();
    far.extend(std::iter::repeat(b'x').take(90));
    far.extend_from_slice(b" Caught\n");
    far.extend_from_slice(b"alpha Caught\n");
    far.extend_from_slice(b"Caught alpha\n");
    far.extend_from_slice(b"foo y bar xx baz\n");
    far.extend_from_slice(b"foo baz\n");
    far.extend_from_slice(b"ab\naxb\naxxb\naxxxb\n");
    far.extend_from_slice(b"foo\nbar\n");
    let lines = content_spans(&far);
    for (pattern, fold) in [
        ("alpha.{0,80}Caught", false),
        ("Caught.*window", false),
        ("a.{1,2}b", false),
        ("foo.*bar.*baz", false),
        (".*Caught", false),
        ("(?i)alpha.{0,80}caught", false),
        ("foo.{0}bar", false),
        ("^foo.*bar", false),
    ] {
        assert_same(&far, &lines, pattern, fold);
    }
}

fn assert_same(file: &[u8], lines: &[ByteSpan], pattern: &str, fold: bool) {
    let slices: Vec<&[u8]> = lines
        .iter()
        .map(|sp| &file[sp.start as usize..sp.end as usize])
        .collect();
    let expect = logbat_filter::regex_line_hits(&slices, pattern, fold)
        .unwrap_or_else(|err| panic!("oracle compile {pattern}: {err}"));
    let rex = PrefilterRex::compile(pattern, fold)
        .unwrap_or_else(|err| panic!("compile {pattern}: {err}"));
    let mut got = Vec::new();
    rex.hits(file, lines, &mut got)
        .unwrap_or_else(|err| panic!("hits {pattern}: {err}"));
    assert_eq!(
        got, expect,
        "{pattern} fold={fold} route={}",
        rex.route()
    );
}

#[test]
fn fixed_repetition_keeps_full_count() {
    let mut file = Vec::new();
    for n in [31, 32, 33, 34, 65, 66] {
        file.extend_from_slice(&b"ab".repeat(n));
        file.push(b'\n');
    }
    let lines = content_spans(&file);
    for pattern in ["(?:ab){33}", "(?:ab){65}", "(?i:ab){33}"] {
        assert_same(&file, &lines, pattern, false);
    }
}

#[test]
fn bulk_matches_are_confined_to_supplied_spans() {
    let file = b"1111222333";
    let lines = [ByteSpan::new(2, 5), ByteSpan::new(5, 8)];
    assert_same(file, &lines, "[0-9]+[0-9]", false);
    // 较长的分支会越过第一行的末尾。
    let file = b"alpha\nbeta";
    assert_same(file, &content_spans(file), "alpha\nbeta|alpha|beta|gamma|delta", false);
}

#[test]
fn ambiguous_gaps_agree_with_line_regex() {
    let file = b"left.bad.left12right\nleft12345right\nLEFTxleft00RIGHT\n\
                 start middle middle end\nend middle start\n";
    let lines = content_spans(file);
    let single = "left[0-9]{1,2}right";
    let multi = "start.*middle.*end";
    assert_eq!(PrefilterRex::compile(single, true).unwrap().route(), "gap");
    assert_eq!(PrefilterRex::compile(multi, false).unwrap().route(), "prefilter");
    assert_same(file, &lines, single, true);
    assert_same(file, &lines, multi, false);
}
