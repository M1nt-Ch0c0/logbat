//! 独立期望器：先按空格切出日期、时间、pid、tid、级别，再在剩余字节里回溯冒号。
//! 随机行和生成行的期望都来自这里，不来自 `parse_baseline`。

use logbat_types::{
    append_threadtime, ByteSpan, Level, Newline, ParsedLine, TimeOfDay, XorShift64, SEED_DIFF,
};
use logbat_parse::{parse_baseline, parse_chosen, parse_swar, parse_table};

fn oracle(base: u64, line: &[u8]) -> ParsedLine {
    match oracle_parts(line) {
        Some(p) => p.into_line(base, line),
        None => ParsedLine::raw(base, base + line.len() as u64),
    }
}

struct Parts {
    year: Option<u16>,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    frac: u32,
    frac_digits: u8,
    pid: u32,
    tid: u32,
    level: Level,
    tag: (usize, usize),
    msg_start: usize,
}

impl Parts {
    fn into_line(self, base: u64, line: &[u8]) -> ParsedLine {
        let n = line.len() as u64;
        ParsedLine {
            content: ByteSpan::new(base, base + n),
            well_formed: true,
            time: Some(TimeOfDay {
                year: self.year,
                month: self.month,
                day: self.day,
                hour: self.hour,
                minute: self.minute,
                second: self.second,
                frac: self.frac,
                frac_digits: self.frac_digits,
            }),
            pid: Some(self.pid),
            tid: Some(self.tid),
            level: Some(self.level),
            tag: ByteSpan::new(base + self.tag.0 as u64, base + self.tag.1 as u64),
            message: ByteSpan::new(base + self.msg_start as u64, base + n),
        }
    }
}

fn oracle_parts(line: &[u8]) -> Option<Parts> {
    if line.last() == Some(&b'\r') {
        return None;
    }
    let mut i = 0usize;
    let mut toks = [(0usize, 0usize); 5];
    for t in 0..5 {
        if i >= line.len() || line[i] == b' ' {
            return None;
        }
        let start = i;
        while i < line.len() && line[i] != b' ' {
            i += 1;
        }
        toks[t] = (start, i);
        if t == 4 {
            break;
        }
        let gap_at = i;
        if i >= line.len() || line[i] != b' ' {
            return None;
        }
        while i < line.len() && line[i] == b' ' {
            i += 1;
        }
        if t == 0 && i - gap_at != 1 {
            return None;
        }
    }
    let (year, month, day) = parse_date_token(&line[toks[0].0..toks[0].1])?;
    let (hour, minute, second, frac, frac_digits) = parse_time_token(&line[toks[1].0..toks[1].1])?;
    let pid = parse_u32_token(&line[toks[2].0..toks[2].1])?;
    let tid = parse_u32_token(&line[toks[3].0..toks[3].1])?;
    let level_tok = &line[toks[4].0..toks[4].1];
    if level_tok.len() != 1 {
        return None;
    }
    let level = Level::from_byte(level_tok[0])?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let mut j = toks[4].1;
    if j >= line.len() || line[j] != b' ' {
        return None;
    }
    while j < line.len() && line[j] == b' ' {
        j += 1;
    }
    let tag_start = j;
    let mut tag_end = j;
    while j < line.len() && line[j] != b':' {
        if line[j] != b' ' {
            tag_end = j + 1;
        }
        j += 1;
    }
    if j >= line.len() {
        return None;
    }
    j += 1;
    while j < line.len() && line[j] == b' ' {
        j += 1;
    }
    Some(Parts {
        year,
        month,
        day,
        hour,
        minute,
        second,
        frac,
        frac_digits,
        pid,
        tid,
        level,
        tag: (tag_start, tag_end),
        msg_start: j,
    })
}

fn parse_date_token(tok: &[u8]) -> Option<(Option<u16>, u8, u8)> {
    if tok.len() == 5 && tok.get(2) == Some(&b'-') {
        Some((None, two(tok, 0)?, two(tok, 3)?))
    } else if tok.len() == 10 && tok.get(4) == Some(&b'-') && tok.get(7) == Some(&b'-') {
        if tok[..4].iter().any(|b| !b.is_ascii_digit()) {
            return None;
        }
        let year = u16::from(tok[0] - b'0') * 1000
            + u16::from(tok[1] - b'0') * 100
            + u16::from(tok[2] - b'0') * 10
            + u16::from(tok[3] - b'0');
        Some((Some(year), two(tok, 5)?, two(tok, 8)?))
    } else {
        None
    }
}

fn parse_time_token(tok: &[u8]) -> Option<(u8, u8, u8, u32, u8)> {
    if !(10..=18).contains(&tok.len()) {
        return None;
    }
    if tok.get(2) != Some(&b':') || tok.get(5) != Some(&b':') || tok.get(8) != Some(&b'.') {
        return None;
    }
    let hour = two(tok, 0)?;
    let minute = two(tok, 3)?;
    let second = two(tok, 6)?;
    let frac_b = &tok[9..];
    if frac_b.is_empty() || frac_b.iter().any(|b| !b.is_ascii_digit()) {
        return None;
    }
    let mut frac = 0u32;
    for &b in frac_b {
        frac = frac * 10 + u32::from(b - b'0');
    }
    Some((hour, minute, second, frac, frac_b.len() as u8))
}

fn parse_u32_token(tok: &[u8]) -> Option<u32> {
    if tok.is_empty() {
        return None;
    }
    let mut v = 0u32;
    for &b in tok {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(v)
}

fn two(tok: &[u8], i: usize) -> Option<u8> {
    let a = *tok.get(i)?;
    let b = *tok.get(i + 1)?;
    if !a.is_ascii_digit() || !b.is_ascii_digit() {
        return None;
    }
    Some((a - b'0') * 10 + (b - b'0'))
}

fn assert_fields(got: &ParsedLine, expect: &ParsedLine, ctx: &str) {
    assert_eq!(got.content, expect.content, "{ctx} content");
    assert_eq!(got.well_formed, expect.well_formed, "{ctx} well_formed");
    assert_eq!(got.time, expect.time, "{ctx} time");
    assert_eq!(got.pid, expect.pid, "{ctx} pid");
    assert_eq!(got.tid, expect.tid, "{ctx} tid");
    assert_eq!(got.level, expect.level, "{ctx} level");
    assert_eq!(got.tag, expect.tag, "{ctx} tag");
    assert_eq!(got.message, expect.message, "{ctx} message");
}

fn check(base: u64, line: &[u8], ctx: &str) {
    let expect = oracle(base, line);
    for (name, f) in FUNCS {
        let got = f(base, line);
        assert_eq!(got.content, expect.content, "{ctx} {name} content {line:?}");
        assert_eq!(got.well_formed, expect.well_formed, "{ctx} {name} well_formed");
        assert_eq!(got.time, expect.time, "{ctx} {name} time");
        assert_eq!(got.pid, expect.pid, "{ctx} {name} pid");
        assert_eq!(got.tid, expect.tid, "{ctx} {name} tid");
        assert_eq!(got.level, expect.level, "{ctx} {name} level");
        assert_eq!(got.tag, expect.tag, "{ctx} {name} tag");
        assert_eq!(got.message, expect.message, "{ctx} {name} message");
    }
}

const FUNCS: [(&str, fn(u64, &[u8]) -> ParsedLine); 4] = [
    ("baseline", parse_baseline),
    ("table", parse_table),
    ("swar", parse_swar),
    ("chosen", parse_chosen),
];

#[test]
fn normative_cases_match_field_by_field() {
    for case in logbat_types::parse_cases() {
        let from_oracle = oracle(case.base, case.line);
        assert_fields(&from_oracle, &case.expect, case.name);
        for (name, f) in FUNCS {
            let got = f(case.base, case.line);
            assert_fields(&got, &case.expect, &format!("{} {name}", case.name));
        }
    }
}

#[test]
fn hand_written_line_is_not_derived_from_baseline() {
    let line = b"01-02 03:04:05.6 7 8 I t : m";
    assert_eq!(line.len(), 28);
    let expect = ParsedLine {
        content: ByteSpan::new(100, 128),
        well_formed: true,
        time: Some(TimeOfDay {
            year: None,
            month: 1,
            day: 2,
            hour: 3,
            minute: 4,
            second: 5,
            frac: 6,
            frac_digits: 1,
        }),
        pid: Some(7),
        tid: Some(8),
        level: Some(Level::Info),
        tag: ByteSpan::new(123, 124),
        message: ByteSpan::new(127, 128),
    };
    assert_fields(&oracle(100, line), &expect, "oracle manual");
    check(100, line, "manual");
}

#[test]
fn boundaries_against_oracle() {
    let year = b"2024-01-02 03:04:05.6 7 8 I t : m".as_slice();
    let samples: [&[u8]; 36] = [
        b"",
        b"1",
        b"11-20",
        b"11-20 23:29:26.908",
        b"11-20 23:29:26.",
        b"11-20 23:29:26.1234567890 1 2 I t : m",
        b"11-20 23:29:26.123456789 1 2 I t : m",
        b"11-20 23:29:26.0 1 2 I t : m",
        b"11-20 23:29:26.908 4294967296 1 I t : m",
        b"11-20 23:29:26.908 4294967295 1 I t : m",
        b"11-20 23:29:26.908 0007 0008 I Foo_Bar : z",
        b"11-20 23:29:26.908 0000000004294967295 1 I t : m",
        b"11-20 23:29:26.908 0000000004294967296 1 I t : m",
        b"11-20 23:29:26.908 1 2 I Test2 test  : msg",
        b"11-20 23:29:26.908 1 2 I : message",
        b"11-20 23:29:26.908 1 2 I t :",
        b"11-20 23:29:26.908 1 2 I t :   ",
        b"11-20 23:29:26.908 1 2 I t : m  ",
        b"11-20 23:29:26.908 1 2 I t : a:b",
        b"11-20 23:29:26.908 1 2 I t : \xe4\xbd\xa0\xe5\xa5\xbd",
        b"11-20 23:29:26.908 1 2 I \xe4\xbd\xa0\xe5\xa5\xbd : m",
        b"11-20 23:29:26.908 1 2 I t\t: m",
        b"11-20 23:29:26.908\t1 2 I t : m",
        b"11-20 23:29:26.908 1 2 i t : m",
        b"11-20 23:29:26.908 1 2 I:t : m",
        b"11-20 23:29:26.908 1 2 I t m",
        b"11-20  23:29:26.908 1 2 I t : m",
        b"11-20 24:00:00.1 1 2 I t : m",
        b"11-20 23:60:00.1 1 2 I t : m",
        b"11-20 23:59:60.1 1 2 I t : m",
        b"00-01 00:00:00.1 1 2 I t : m",
        b"13-01 00:00:00.1 1 2 I t : m",
        b"12-00 00:00:00.1 1 2 I t : m",
        b"12-32 00:00:00.1 1 2 I t : m",
        b"02-31 00:00:00.1 1 2 S t : m",
        b"   ",
    ];
    for (i, line) in samples.iter().enumerate() {
        check(0, line, &format!("boundary {i}"));
        check(100, line, &format!("boundary base {i}"));
    }
    check(0, year, "year");

    let spaced = b"11-20 23:29:26.908 1 2 I t : m  ";
    let p = oracle(0, spaced);
    assert_eq!(&spaced[p.message.start as usize..p.message.end as usize], b"m  ");
    let tag_sp = b"11-20 23:29:26.908 1 2 I Test2 test  : msg";
    let p = oracle(0, tag_sp);
    assert_eq!(&tag_sp[p.tag.start as usize..p.tag.end as usize], b"Test2 test");
    assert_eq!(&tag_sp[p.message.start as usize..p.message.end as usize], b"msg");
    let empty_tag = b"11-20 23:29:26.908 1 2 E : message";
    let p = oracle(0, empty_tag);
    assert!(p.tag.is_empty());
    assert_eq!(&empty_tag[p.message.start as usize..p.message.end as usize], b"message");
    let empty_msg = b"11-20 23:29:26.908 1 2 D t :";
    let p = oracle(0, empty_msg);
    assert!(p.message.is_empty());
    assert_eq!(p.message.start, empty_msg.len() as u64);
    let mid_cr = b"11-20 23:29:26.908 1 2 I t : a\rb";
    let p = oracle(0, mid_cr);
    assert!(p.well_formed);
    assert_eq!(&mid_cr[p.message.start as usize..p.message.end as usize], b"a\rb");
    let utf8 = "11-20 23:29:26.908 1 2 I t : 你好".as_bytes();
    let p = oracle(0, utf8);
    assert_eq!(&utf8[p.message.start as usize..p.message.end as usize], "你好".as_bytes());
}

#[test]
fn trailing_cr_is_bad_and_not_swallowed() {
    let good = b"01-02 03:04:05.6 7 8 I t : m";
    assert!(oracle(0, good).well_formed);
    let mut bad = good.to_vec();
    bad.push(b'\r');
    let expect = ParsedLine::raw(50, 50 + bad.len() as u64);
    assert_fields(&oracle(50, &bad), &expect, "oracle cr");
    for (name, f) in FUNCS {
        let got = f(50, &bad);
        assert_fields(&got, &expect, name);
        assert!(!got.well_formed, "{name}");
        assert!(got.time.is_none() && got.pid.is_none() && got.tid.is_none() && got.level.is_none());
        assert!(got.tag.is_empty() && got.message.is_empty());
        assert_eq!(got.tag.start, 50);
        assert_eq!(got.content.end - got.content.start, bad.len() as u64);
    }
}

#[test]
fn unaligned_and_over_4gib() {
    let lines: Vec<&[u8]> = logbat_types::parse_cases()
        .into_iter()
        .map(|c| c.line)
        .chain([
            b"01-02 03:04:05.6 7 8 I t : m".as_slice(),
            b"",
            b"short",
            b"11-20 23:29:26.908 1 2 I Test2 test  : \xe4\xbd\xa0",
            b"not a threadtime line",
        ])
        .collect();
    let big = 5 * 1024 * 1024 * 1024;
    for (n, line) in lines.iter().enumerate() {
        let mut buf = vec![0xA5u8; line.len() + 32];
        for off in 1..=16 {
            buf[off..off + line.len()].copy_from_slice(line);
            let slice = &buf[off..off + line.len()];
            if off % 8 != 0 {
                assert_ne!(slice.as_ptr() as usize % 8, 0, "off {off}");
            }
            check(100 + off as u64, slice, &format!("unalign {n} off {off}"));
            check(big + off as u64, slice, &format!("unalign-big {n} off {off}"));
        }
        check(big, line, &format!("aligned-big {n}"));
    }
}

#[test]
fn seeded_diff_fifty_thousand_lf() {
    let mut buf = Vec::new();
    append_threadtime(&mut buf, 50_000, SEED_DIFF, 7, Newline::Lf);
    let n = scan(&buf, false, "lf");
    assert_eq!(n, 50_000);
}

#[test]
fn seeded_diff_crlf_does_not_eat_cr() {
    let mut buf = Vec::new();
    append_threadtime(&mut buf, 50_000, SEED_DIFF, 7, Newline::Crlf);
    let n = scan(&buf, true, "crlf");
    assert_eq!(n, 50_000);
}

fn scan(buf: &[u8], expect_cr: bool, ctx: &str) -> u32 {
    let mut start = 0usize;
    let mut n = 0u32;
    for (i, &b) in buf.iter().enumerate() {
        if b != b'\n' {
            continue;
        }
        let raw_end = i;
        let mut end = i;
        let had_cr = end > start && buf[end - 1] == b'\r';
        if had_cr {
            end -= 1;
        }
        assert_eq!(had_cr, expect_cr, "{ctx} line {n} cr");
        let content = &buf[start..end];
        assert!(!content.contains(&b'\r'), "{ctx} line {n} ate cr");
        assert!(!content.ends_with(b"\n"));
        check(start as u64, content, &format!("{ctx} {n}"));
        if had_cr {
            let with_cr = &buf[start..raw_end];
            assert_eq!(*with_cr.last().unwrap(), b'\r');
            let expect = ParsedLine::raw(start as u64, start as u64 + with_cr.len() as u64);
            assert_fields(&oracle(start as u64, with_cr), &expect, "cr oracle");
            for (name, f) in FUNCS {
                let got = f(start as u64, with_cr);
                assert_fields(&got, &expect, &format!("{ctx} cr {n} {name}"));
            }
        }
        n += 1;
        start = i + 1;
    }
    assert_eq!(start, buf.len(), "{ctx} trailing bytes");
    n
}

#[test]
fn random_bytes_expect_from_oracle() {
    let mut rng = XorShift64::new(SEED_DIFF ^ 0xA5A5_5A5A);
    for n in 0..2_000 {
        let len = rng.gen(96) as usize;
        let mut line = vec![0u8; len];
        for b in &mut line {
            *b = rng.gen(256) as u8;
        }
        check(n as u64, &line, &format!("rand {n}"));
    }
    let mut long = vec![b'0'; 4_000];
    check(0, &long, "zeros");
    long.fill(b' ');
    check(9, &long, "spaces");
}
