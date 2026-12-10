//! 独立 oracle。期望不来自 `parse_baseline`，也不调用任何一个候选。
//! 算法是按文法逐字段前进的状态机，和库里的 u64 / PEXT 路径不是同一份代码。

use logbat_parse_pext::{
    parse_avx2_prefix, parse_baseline, parse_chosen, parse_pext, parse_pext_asm, parse_swar,
};
use logbat_types::{
    append_threadtime, parse_cases, ByteOffset, ByteSpan, Level, Newline, ParsedLine, TimeOfDay,
    SEED_DIFF,
};

fn raw(base: ByteOffset, line: &[u8]) -> ParsedLine {
    ParsedLine::raw(base, base + line.len() as u64)
}

fn read_exact(line: &[u8], i: usize, n: usize) -> Option<u32> {
    if i + n > line.len() {
        return None;
    }
    let mut v = 0u32;
    for k in 0..n {
        let d = line[i + k].wrapping_sub(b'0');
        if d > 9 {
            return None;
        }
        v = v * 10 + u32::from(d);
    }
    Some(v)
}

fn read_u32_value(line: &[u8], mut i: usize) -> Option<(u32, usize)> {
    if i >= line.len() || line[i].wrapping_sub(b'0') > 9 {
        return None;
    }
    let mut v = 0u32;
    loop {
        if i >= line.len() {
            break;
        }
        let d = line[i].wrapping_sub(b'0');
        if d > 9 {
            break;
        }
        v = v.checked_mul(10)?.checked_add(u32::from(d))?;
        i += 1;
    }
    Some((v, i))
}

fn skip_spaces(line: &[u8], mut i: usize) -> Option<usize> {
    let start = i;
    while i < line.len() && line[i] == b' ' {
        i += 1;
    }
    if i == start {
        None
    } else {
        Some(i)
    }
}

fn frac_at(line: &[u8], mut i: usize) -> Option<(u32, u8, usize)> {
    let mut v = 0u32;
    let mut n: u8 = 0;
    while i < line.len() {
        let d = line[i].wrapping_sub(b'0');
        if d > 9 {
            break;
        }
        if n == 9 {
            return None;
        }
        n += 1;
        v = v * 10 + u32::from(d);
        i += 1;
    }
    if n == 0 {
        None
    } else {
        Some((v, n, i))
    }
}

/// 手写文法。合法就返回全字段，否则 `None`（调用方变 raw）。
fn oracle(base: ByteOffset, line: &[u8]) -> ParsedLine {
    match oracle_fields(base, line) {
        Some(p) => p,
        None => raw(base, line),
    }
}

fn oracle_fields(base: ByteOffset, line: &[u8]) -> Option<ParsedLine> {
    let year_form = line.len() >= 11 && line[4] == b'-' && line[7] == b'-' && line[10] == b' ';
    let (year, month, day, mut i) = if year_form {
        let year = read_exact(line, 0, 4)? as u16;
        if line[4] != b'-' || line[7] != b'-' || line[10] != b' ' {
            return None;
        }
        let month = read_exact(line, 5, 2)? as u8;
        let day = read_exact(line, 8, 2)? as u8;
        (Some(year), month, day, 11usize)
    } else {
        let month = read_exact(line, 0, 2)? as u8;
        if line.get(2).copied() != Some(b'-') || line.get(5).copied() != Some(b' ') {
            return None;
        }
        let day = read_exact(line, 3, 2)? as u8;
        (None, month, day, 6usize)
    };
    let hour = read_exact(line, i, 2)? as u8;
    i += 2;
    if line.get(i).copied() != Some(b':') {
        return None;
    }
    i += 1;
    let minute = read_exact(line, i, 2)? as u8;
    i += 2;
    if line.get(i).copied() != Some(b':') {
        return None;
    }
    i += 1;
    let second = read_exact(line, i, 2)? as u8;
    i += 2;
    if line.get(i).copied() != Some(b'.') {
        return None;
    }
    i += 1;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let (frac, frac_digits, mut i) = frac_at(line, i)?;
    i = skip_spaces(line, i)?;
    let (pid, mut i) = read_u32_value(line, i)?;
    i = skip_spaces(line, i)?;
    let (tid, mut i) = read_u32_value(line, i)?;
    i = skip_spaces(line, i)?;
    let level = Level::from_byte(*line.get(i)?)?;
    i += 1;
    i = skip_spaces(line, i)?;
    let tag_from = i;
    let colon = line[i..].iter().position(|b| *b == b':')? + i;
    let mut tag_to = colon;
    while tag_to > tag_from && line[tag_to - 1] == b' ' {
        tag_to -= 1;
    }
    i = colon + 1;
    while i < line.len() && line[i] == b' ' {
        i += 1;
    }
    let end = base + line.len() as u64;
    Some(ParsedLine {
        content: ByteSpan::new(base, end),
        well_formed: true,
        time: Some(TimeOfDay {
            year,
            month,
            day,
            hour,
            minute,
            second,
            frac,
            frac_digits,
        }),
        pid: Some(pid),
        tid: Some(tid),
        level: Some(level),
        tag: ByteSpan::new(base + tag_from as u64, base + tag_to as u64),
        message: ByteSpan::new(base + i as u64, end),
    })
}

fn candidates(base: ByteOffset, line: &[u8]) -> [(&'static str, ParsedLine); 6] {
    [
        ("baseline", parse_baseline(base, line)),
        ("swar", parse_swar(base, line)),
        ("pext", parse_pext(base, line)),
        ("pext_asm", parse_pext_asm(base, line)),
        ("avx2", parse_avx2_prefix(base, line)),
        ("chosen", parse_chosen(base, line)),
    ]
}

fn assert_all(base: ByteOffset, line: &[u8], expect: ParsedLine) {
    for (name, got) in candidates(base, line) {
        assert_eq!(got, expect, "{name} on {:?}", String::from_utf8_lossy(line));
    }
}

fn split_lines(buf: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        let start = i;
        while i < buf.len() && buf[i] != b'\n' {
            i += 1;
        }
        let mut end = i;
        if end > start && buf[end - 1] == b'\r' {
            end -= 1;
        }
        out.push((start, end));
        if i < buf.len() {
            i += 1;
        }
    }
    out
}

#[test]
fn normative_cases_match_oracle_and_candidates() {
    for case in parse_cases() {
        let expect = oracle(case.base, case.line);
        assert_eq!(expect, case.expect, "oracle drifted on {}", case.name);
        assert_all(case.base, case.line, case.expect);
    }
}

#[test]
fn hand_edges_not_taken_from_baseline() {
    let base = 100u64;
    let ok = b"12-31 23:59:59.7 4294967295 0 S :";
    let p = oracle(base, ok);
    assert!(p.well_formed);
    let t = p.time.unwrap();
    assert_eq!(
        (t.month, t.day, t.hour, t.minute, t.second, t.frac, t.frac_digits),
        (12, 31, 23, 59, 59, 7, 1)
    );
    assert_eq!(p.pid, Some(u32::MAX));
    assert_eq!(p.tid, Some(0));
    assert_eq!(p.level, Some(Level::Silent));
    assert!(p.tag.is_empty());
    assert!(p.message.is_empty());
    assert_all(base, ok, p);

    let zeros = b"01-01 00:00:00.000000001 00000000000 0000000007 D t :m";
    let p = oracle(base, zeros);
    assert_eq!(p.time.unwrap().frac, 1);
    assert_eq!(p.time.unwrap().frac_digits, 9);
    assert_eq!(p.pid, Some(0));
    assert_eq!(p.tid, Some(7));
    assert_eq!(p.level, Some(Level::Debug));
    let tag = &zeros[(p.tag.start - base) as usize..(p.tag.end - base) as usize];
    let msg = &zeros[(p.message.start - base) as usize..(p.message.end - base) as usize];
    assert_eq!(tag, b"t");
    assert_eq!(msg, b"m");
    assert_all(base, zeros, p);

    let keep = b"9999-01-31 00:00:00.42 1 2 I Test2 test  :  x  ";
    let p = oracle(base, keep);
    assert_eq!(p.time.unwrap().year, Some(9999));
    assert_eq!(p.time.unwrap().frac, 42);
    assert_eq!(p.time.unwrap().frac_digits, 2);
    let tag = &keep[(p.tag.start - base) as usize..(p.tag.end - base) as usize];
    let msg = &keep[(p.message.start - base) as usize..(p.message.end - base) as usize];
    assert_eq!(tag, b"Test2 test");
    assert_eq!(msg, b"x  ");
    assert_all(base, keep, p);

    let huge = 5 * 1024 * 1024 * 1024;
    let line = b"06-19 11:59:48.054  87368  91125 W Test    : window Caught window";
    let p = oracle(huge, line);
    assert_eq!(p.content.start, huge);
    assert_eq!(p.pid, Some(87368));
    assert_eq!(p.tid, Some(91125));
    assert_eq!(p.level, Some(Level::Warn));
    let tag = &line[(p.tag.start - huge) as usize..(p.tag.end - huge) as usize];
    let msg = &line[(p.message.start - huge) as usize..(p.message.end - huge) as usize];
    assert_eq!(tag, b"Test");
    assert_eq!(msg, b"window Caught window");
    assert_all(huge, line, p);

    let bad = [
        &b""[..],
        b"not a threadtime line",
        b"11-20 23:29:26. 1 2 I t : x",
        b"11-20 23:29:26.1234567890 1 2 I t : x",
        b"00-01 00:00:00.1 1 2 I t : x",
        b"01-00 00:00:00.1 1 2 I t : x",
        b"01-32 00:00:00.1 1 2 I t : x",
        b"01-01 24:00:00.1 1 2 I t : x",
        b"01-01 00:60:00.1 1 2 I t : x",
        b"01-01 00:00:60.1 1 2 I t : x",
        b"01-01 00:00:00.1 4294967296 1 I t : x",
        b"01-01 00:00:00.1 1 2 i t : x",
        b"01-01 00:00:00.1 1 2 I:t : x",
        b"01-01 00:00:00.1\t1 2 I t : x",
        b"1-1 00:00:00.1 1 2 I t : x",
        b"2024-13-01 00:00:00.1 1 2 I t : x",
    ];
    for line in bad {
        let expect = raw(base, line);
        assert_eq!(oracle(base, line), expect, "{:?}", String::from_utf8_lossy(line));
        assert_all(base, line, expect);
    }
}

#[test]
fn seed_diff_twenty_thousand_lines() {
    let mut buf = Vec::new();
    append_threadtime(&mut buf, 20_000, SEED_DIFF, 13, Newline::Mixed);
    let lines = split_lines(&buf);
    assert!(lines.len() >= 20_000, "got {}", lines.len());
    assert!(lines.iter().any(|&(s, e)| buf[s..e].starts_with(b"not-threadtime")));
    assert!(lines.iter().any(|&(s, e)| e - s > 10 && buf[s + 4] == b'-'));
    for (s, e) in lines {
        let line = &buf[s..e];
        let expect = oracle(s as u64, line);
        assert_all(s as u64, line, expect);
    }
}

#[test]
fn unaligned_slices_shift_base() {
    let mut buf = Vec::new();
    append_threadtime(&mut buf, 2_000, SEED_DIFF, 13, Newline::Lf);
    let lines = split_lines(&buf);
    let mut storage = vec![0u8; 256];
    for (idx, (s, e)) in lines.iter().copied().enumerate() {
        let line = &buf[s..e];
        if storage.len() < line.len() + 24 {
            storage.resize(line.len() + 24, 0);
        }
        let origin = storage.as_ptr() as usize;
        for off in 1..8 {
            let start = misalign(origin, off);
            storage[start..start + line.len()].copy_from_slice(line);
            let slice = &storage[start..start + line.len()];
            assert_eq!(slice.as_ptr() as usize % 8, off, "line {idx} off {off}");
            let base = (s as u64).wrapping_add(off as u64);
            let expect = oracle(base, slice);
            assert_all(base, slice, expect);
        }
    }

    for case in parse_cases() {
        let mut v = vec![0xA5u8; case.line.len() + 24];
        let origin = v.as_ptr() as usize;
        for off in 1..8usize {
            let start = misalign(origin, off);
            v[start..start + case.line.len()].copy_from_slice(case.line);
            let slice = &v[start..start + case.line.len()];
            assert_eq!(slice.as_ptr() as usize % 8, off, "{}", case.name);
            // base 加上 1..8。期望来自 oracle，不来自 baseline。
            let base = case.base + off as u64;
            let expect = oracle(base, slice);
            assert_all(base, slice, expect);
        }
    }
}

fn misalign(origin: usize, off: usize) -> usize {
    let pad = (off - (origin % 8) + 8) % 8;
    // pad == 0 时分配起点的余数已经是 off，再加 8 仍然保持这个余数，并且不是 0 偏移。
    if pad == 0 {
        8
    } else {
        pad
    }
}

#[test]
fn asm_matches_intrinsic_on_normative_cases() {
    for case in parse_cases() {
        assert_eq!(
            parse_pext_asm(case.base, case.line),
            parse_pext(case.base, case.line),
            "{}",
            case.name
        );
    }
}

#[test]
fn this_cpu_has_bmi2_and_avx2_but_not_avx512() {
    assert!(std::is_x86_feature_detected!("bmi2"));
    assert!(std::is_x86_feature_detected!("avx2"));
    assert!(!std::is_x86_feature_detected!("avx512f"));
}
