//! 内置格式按字节扫描切列，切法和裁判正则一致。认不出的正则才编译 regex。

use logbat_format::{FormatSpec, Formats, Row, Split};
use regex::Regex;

const THREADTIME: &str = r"\s+:\s+|:?\s+";
const STUDIO: &str = r"\s+";
const LOGCAT_TIME: &str = r"/|\s+\(\s+|\s+\(|\(\s+|\(|\s+|\)?:?\s+";
const MULTI: [&str; 6] = [
    r"\s+",
    r"\s+",
    r"\s+",
    r"\s+",
    r"\s+",
    r"\s+:\s+|:\s+",
];

pub struct Scan {
    buf: Vec<u8>,
    ends: Vec<usize>,
    kind: Option<Kind>,
    level_at: Option<usize>,
    pid_at: Option<usize>,
    mark: String,
}

enum Kind {
    Plain,
    Threadtime { columns: usize },
    Studio { columns: usize },
    LogcatTime { columns: usize },
    Multi,
    Regex { re: Regex, columns: usize },
    Steps { res: Vec<Regex> },
}

impl Formats for Scan {
    fn open() -> Self {
        Self {
            buf: Vec::new(),
            ends: Vec::new(),
            kind: None,
            level_at: None,
            pid_at: None,
            mark: String::new(),
        }
    }

    fn set_format(&mut self, spec: &FormatSpec) -> Result<(), String> {
        let kind = compile_kind(&spec.split)?;
        self.kind = Some(kind);
        self.level_at = spec.level_at;
        self.pid_at = spec.pid_at;
        Ok(())
    }

    fn append(&mut self, line: &[u8]) {
        self.buf.extend_from_slice(line);
        self.ends.push(self.buf.len());
    }

    fn len(&self) -> usize {
        self.ends.len()
    }

    fn columns(&self, index: usize) -> Result<Row, String> {
        let line = self.line_at(index).ok_or_else(|| "out of range".to_string())?;
        let kind = self.kind.as_ref().ok_or_else(|| "no format".to_string())?;
        Ok(cut_line(kind, self.level_at, self.pid_at, line))
    }

    fn set_mark(&mut self, mark: &str) {
        self.mark = mark.to_string();
    }

    fn mark(&self) -> &str {
        &self.mark
    }
}

impl Scan {
    fn line_at(&self, index: usize) -> Option<&[u8]> {
        let end = *self.ends.get(index)?;
        let start = if index == 0 { 0 } else { self.ends[index - 1] };
        Some(&self.buf[start..end])
    }
}

fn compile_kind(split: &Split) -> Result<Kind, String> {
    match split {
        Split::Plain => Ok(Kind::Plain),
        Split::Regex { pattern, columns } => {
            if *columns == 0 {
                return Err("column count is 0".into());
            }
            Ok(match pattern.as_str() {
                THREADTIME => Kind::Threadtime { columns: *columns },
                STUDIO => Kind::Studio { columns: *columns },
                LOGCAT_TIME => Kind::LogcatTime { columns: *columns },
                _ => Kind::Regex {
                    re: compile_one(pattern)?,
                    columns: *columns,
                },
            })
        }
        Split::Steps { patterns } => {
            if patterns.is_empty() {
                return Err("no steps".into());
            }
            if is_multi(patterns) {
                return Ok(Kind::Multi);
            }
            let mut res = Vec::with_capacity(patterns.len());
            for pattern in patterns {
                res.push(compile_one(pattern)?);
            }
            Ok(Kind::Steps { res })
        }
    }
}

fn is_multi(patterns: &[String]) -> bool {
    patterns.len() == MULTI.len() && patterns.iter().zip(MULTI.iter()).all(|(got, expect)| got == *expect)
}

fn compile_one(pattern: &str) -> Result<Regex, String> {
    let re = regex::RegexBuilder::new(pattern)
        .unicode(false)
        .build()
        .map_err(|err| err.to_string())?;
    if re.is_match("") {
        return Err(format!("zero-width pattern: {pattern}"));
    }
    Ok(re)
}

fn cut_line(kind: &Kind, level_at: Option<usize>, pid_at: Option<usize>, line: &[u8]) -> Row {
    let Ok(text) = std::str::from_utf8(line) else {
        return Row {
            fields: vec![String::from_utf8_lossy(line).into_owned()],
            level: None,
            pid: None,
        };
    };
    let fields = match kind {
        Kind::Plain => vec![text.to_string()],
        Kind::Threadtime { columns } => split_threadtime(text, *columns),
        Kind::Studio { columns } => split_ws(text, *columns),
        Kind::LogcatTime { columns } => split_logcat_time(text, *columns),
        Kind::Multi => split_multi(text),
        Kind::Regex { re, columns } => split_regex(re, text, *columns),
        Kind::Steps { res } => split_steps(res, text),
    };
    let level = level_at
        .and_then(|idx| fields.get(idx))
        .and_then(|field| level_byte(field));
    let pid = pid_at
        .and_then(|idx| fields.get(idx))
        .and_then(|field| logbat_format::parse_pid(field));
    Row { fields, level, pid }
}

fn level_byte(field: &str) -> Option<u8> {
    match field.as_bytes() {
        [b @ (b'V' | b'D' | b'I' | b'W' | b'E' | b'F')] => Some(*b),
        _ => None,
    }
}

#[inline(always)]
fn is_ws(b: u8) -> bool {
    // regex unicode(false) 的 \s：空格、Tab、LF、VT、FF、CR。
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

#[inline(always)]
fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && is_ws(bytes[i]) {
        i += 1;
    }
    i
}

fn new_out(columns: usize, line_len: usize) -> Vec<String> {
    let cap = columns.min(line_len.saturating_add(1)).clamp(1, 64);
    Vec::with_capacity(cap)
}

/// `\s+:\s+|:?\s+`，最多切 `columns - 1` 刀。选择按从左到右，不是最长匹配。
fn split_threadtime(line: &str, columns: usize) -> Vec<String> {
    if columns <= 1 {
        return vec![line.to_string()];
    }
    let bytes = line.as_bytes();
    let mut out = new_out(columns, bytes.len());
    let mut last = 0usize;
    let mut i = 0usize;
    while i < bytes.len() && out.len() + 1 < columns {
        let b = bytes[i];
        if is_ws(b) {
            let start = i;
            i = skip_ws(bytes, i);
            if i < bytes.len() && bytes[i] == b':' {
                let after_colon = i + 1;
                if after_colon < bytes.len() && is_ws(bytes[after_colon]) {
                    i = skip_ws(bytes, after_colon);
                    out.push(line[last..start].to_string());
                    last = i;
                    continue;
                }
            }
            out.push(line[last..start].to_string());
            last = i;
            continue;
        }
        if b == b':' {
            let colon = i;
            let n = colon + 1;
            if n < bytes.len() && is_ws(bytes[n]) {
                i = skip_ws(bytes, n);
                out.push(line[last..colon].to_string());
                last = i;
                continue;
            }
        }
        i += 1;
    }
    out.push(line[last..].to_string());
    out
}

/// `\s+`，最多切 `columns - 1` 刀。
fn split_ws(line: &str, columns: usize) -> Vec<String> {
    if columns <= 1 {
        return vec![line.to_string()];
    }
    let bytes = line.as_bytes();
    let mut out = new_out(columns, bytes.len());
    let mut last = 0usize;
    let mut i = 0usize;
    while i < bytes.len() && out.len() + 1 < columns {
        if is_ws(bytes[i]) {
            let start = i;
            i = skip_ws(bytes, i);
            out.push(line[last..start].to_string());
            last = i;
        } else {
            i += 1;
        }
    }
    out.push(line[last..].to_string());
    out
}

/// `/|\s+\(\s+|\s+\(|\(\s+|\(|\s+|\)?:?\s+`，按书写顺序选分支。
fn split_logcat_time(line: &str, columns: usize) -> Vec<String> {
    if columns <= 1 {
        return vec![line.to_string()];
    }
    let bytes = line.as_bytes();
    let mut out = new_out(columns, bytes.len());
    let mut last = 0usize;
    let mut i = 0usize;
    while i < bytes.len() && out.len() + 1 < columns {
        if let Some(end) = logcat_match_at(bytes, i) {
            if end <= i {
                i += 1;
                continue;
            }
            out.push(line[last..i].to_string());
            last = end;
            i = end;
        } else {
            i += 1;
        }
    }
    out.push(line[last..].to_string());
    out
}

fn logcat_match_at(bytes: &[u8], i: usize) -> Option<usize> {
    let b = bytes[i];
    if b == b'/' {
        return Some(i + 1);
    }
    if is_ws(b) {
        let after = skip_ws(bytes, i);
        if after < bytes.len() && bytes[after] == b'(' {
            let paren = after + 1;
            if paren < bytes.len() && is_ws(bytes[paren]) {
                return Some(skip_ws(bytes, paren));
            }
            return Some(paren);
        }
        return Some(after);
    }
    if b == b'(' {
        let n = i + 1;
        if n < bytes.len() && is_ws(bytes[n]) {
            return Some(skip_ws(bytes, n));
        }
        return Some(n);
    }
    if b == b')' {
        let n = i + 1;
        if n < bytes.len() && bytes[n] == b':' {
            let m = n + 1;
            if m < bytes.len() && is_ws(bytes[m]) {
                return Some(skip_ws(bytes, m));
            }
            return None;
        }
        if n < bytes.len() && is_ws(bytes[n]) {
            return Some(skip_ws(bytes, n));
        }
        return None;
    }
    if b == b':' {
        let n = i + 1;
        if n < bytes.len() && is_ws(bytes[n]) {
            return Some(skip_ws(bytes, n));
        }
    }
    None
}

/// 前五刀 `\s+`，第六刀 `\s+:\s+|:\s+`。某一刀失败时，剩余内容放进两列。
fn split_multi(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(7);
    let mut rest = 0usize;
    for _ in 0..5 {
        if let Some((start, end)) = find_ws_run(bytes, rest) {
            out.push(line[rest..start].to_string());
            rest = end;
        } else {
            push_twice(&mut out, &line[rest..]);
            return out;
        }
    }
    if let Some((start, end)) = find_colon_sep(bytes, rest) {
        out.push(line[rest..start].to_string());
        out.push(line[end..].to_string());
    } else {
        push_twice(&mut out, &line[rest..]);
    }
    out
}

fn push_twice(out: &mut Vec<String>, tail: &str) {
    out.push(tail.to_string());
    out.push(tail.to_string());
}

fn find_ws_run(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < bytes.len() {
        if is_ws(bytes[i]) {
            let start = i;
            return Some((start, skip_ws(bytes, i)));
        }
        i += 1;
    }
    None
}

/// 第一处 `\s+:\s+` 或 `:\s+`。纯空白不算。
fn find_colon_sep(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < bytes.len() {
        if is_ws(bytes[i]) {
            let start = i;
            let after = skip_ws(bytes, i);
            if after < bytes.len() && bytes[after] == b':' {
                let n = after + 1;
                if n < bytes.len() && is_ws(bytes[n]) {
                    return Some((start, skip_ws(bytes, n)));
                }
            }
            i = after;
            continue;
        }
        if bytes[i] == b':' {
            let n = i + 1;
            if n < bytes.len() && is_ws(bytes[n]) {
                return Some((i, skip_ws(bytes, n)));
            }
        }
        i += 1;
    }
    None
}

fn split_regex(re: &Regex, line: &str, columns: usize) -> Vec<String> {
    let mut out = new_out(columns, line.len());
    let mut last = 0;
    for found in re.find_iter(line) {
        if out.len() + 1 == columns {
            break;
        }
        out.push(line[last..found.start()].to_string());
        last = found.end();
    }
    out.push(line[last..].to_string());
    out
}

fn split_steps(res: &[Regex], line: &str) -> Vec<String> {
    let mut out = Vec::with_capacity(res.len().saturating_add(1).min(64));
    let mut rest = line;
    for re in res {
        if let Some(found) = re.find(rest) {
            out.push(rest[..found.start()].to_string());
            rest = &rest[found.end()..];
        } else {
            out.push(rest.to_string());
            break;
        }
    }
    out.push(rest.to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_format::{check_format, compile, race_line, split_line};

    fn assert_spec(spec: &FormatSpec, lines: &[Vec<u8>]) {
        let compiled = compile(spec).unwrap();
        let mut scan = Scan::open();
        for line in lines {
            scan.append(line);
        }
        scan.set_format(spec).unwrap();
        assert_eq!(scan.len(), lines.len());
        for (i, line) in lines.iter().enumerate() {
            let got = scan.columns(i).unwrap();
            let expect = split_line(&compiled, line);
            assert_eq!(got, expect, "line {line:?} spec {}", spec.name);
        }
    }

    fn corpus() -> Vec<Vec<u8>> {
        let mut lines = vec![
            b"".to_vec(),
            b" ".to_vec(),
            b"   ".to_vec(),
            b":".to_vec(),
            b": ".to_vec(),
            b" : ".to_vec(),
            b"  :  ".to_vec(),
            b"a  :  b".to_vec(),
            b"a: b".to_vec(),
            b"a :b".to_vec(),
            b"a:: b".to_vec(),
            b":b".to_vec(),
            b"hello  world".to_vec(),
            b"not a log".to_vec(),
            b"a\xff b".to_vec(),
            b"\xff".to_vec(),
            vec![0xc3, 0x28],
            "你好 世界".as_bytes().to_vec(),
            "é: x".as_bytes().to_vec(),
            "🙂  V".as_bytes().to_vec(),
            b"V/Tag(  12): hi  there".to_vec(),
            b"V/Tag(12):hi".to_vec(),
            b") : x".to_vec(),
            b"): x".to_vec(),
            b"):x".to_vec(),
            b"(): ".to_vec(),
            b"1351-2455".to_vec(),
            b"+12".to_vec(),
            b"++1".to_vec(),
            b"00".to_vec(),
            b"4294967295".to_vec(),
            b"4294967296".to_vec(),
            b"E   : x".to_vec(),
            b"I Test2 test  : hi".to_vec(),
            b"11-20 23:29:26.908  1376  3136 V Test0  : This line is sample 0".to_vec(),
            b"11-20 23:29:26.908  1376  3136 I Test2 test  : This line is sample 2".to_vec(),
            b"11-20 23:29:26.908  1376  3136 E   : This line is sample 4".to_vec(),
            b"11-20 23:29:26.908  V/Test0(  1376): This line is sample 0".to_vec(),
            b"2024-12-24 11:47:05.005  1351-2455  Test0        TestPackage                          V  hello  world".to_vec(),
            b"a\tb\tc".to_vec(),
            b"a\nb\rc\x0cd".to_vec(),
            b"a\x0bb".to_vec(),
            b"tag:  message  more".to_vec(),
            b"  (  pid): msg".to_vec(),
            b"  (pid): msg".to_vec(),
            b"/a /b".to_vec(),
            b"W".to_vec(),
            b"VV".to_vec(),
            b"v".to_vec(),
        ];
        let mut state = 0x1234_5678_9abc_u64;
        let alphabet = b"abcXYZ01 :/\t\n\r\x0c()VDIWEF-\x0b";
        for n in 0..500 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let len = (state as usize) % 64;
            let mut line = Vec::with_capacity(len + 8);
            for _ in 0..len {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                line.push(alphabet[(state as usize) % alphabet.len()]);
            }
            if n % 7 == 0 {
                line.extend_from_slice("你好".as_bytes());
            }
            if n % 11 == 0 {
                line.extend_from_slice("🙂".as_bytes());
            }
            lines.push(line);
        }
        for i in 0..300 {
            lines.push(race_line(i).into_bytes());
        }
        lines
    }

    #[test]
    fn whitespace_class_matches_regex() {
        let re = regex::RegexBuilder::new(r"\s")
            .unicode(false)
            .build()
            .unwrap();
        for b in 0u8..128 {
            let buf = [b];
            let s = std::str::from_utf8(&buf).unwrap();
            assert_eq!(re.is_match(s), is_ws(b), "byte {b}");
        }
    }

    #[test]
    fn builtin_matches_oracle() {
        let lines = corpus();
        for columns in [1usize, 2, 3, 6, 7, 9, 40] {
            for (level_at, pid_at) in [(Some(4), Some(2)), (Some(5), None), (None, Some(0)), (Some(100), Some(100))] {
                assert_spec(
                    &FormatSpec::regex("threadtime", THREADTIME, columns, level_at, pid_at),
                    &lines,
                );
                assert_spec(
                    &FormatSpec::regex("studio", STUDIO, columns, level_at, pid_at),
                    &lines,
                );
                assert_spec(
                    &FormatSpec::regex("time", LOGCAT_TIME, columns, level_at, pid_at),
                    &lines,
                );
            }
        }
        assert_spec(&FormatSpec::plain(), &lines);
        assert_spec(&FormatSpec::threadtime(), &lines);
        assert_spec(&FormatSpec::android_studio(), &lines);
        assert_spec(&FormatSpec::logcat_time(), &lines);
        assert_spec(&FormatSpec::multi_separator(), &lines);
        assert_spec(
            &FormatSpec::steps("six-ws", &[r"\s+", r"\s+", r"\s+", r"\s+", r"\s+", r"\s+"], Some(4), Some(2)),
            &lines,
        );
        assert_spec(
            &FormatSpec::steps("custom-steps", &[r"\s+", "z", r":\s+"], Some(1), None),
            &lines,
        );
        assert_spec(
            &FormatSpec::regex("digits", r"[0-9]+", 4, Some(0), Some(0)),
            &lines,
        );
    }

    #[test]
    fn format_switch_keeps_lines_and_mark() {
        let mut scan = Scan::open();
        scan.set_mark("keep");
        scan.append(b"alpha I hello  world");
        scan.append(b"a\xff b");
        scan.set_format(&FormatSpec::plain()).unwrap();
        assert_eq!(scan.columns(0).unwrap().fields, ["alpha I hello  world"]);
        assert_eq!(scan.mark(), "keep");
        scan.set_format(&FormatSpec::regex("custom", r"\s+", 3, Some(1), None))
            .unwrap();
        let row = scan.columns(0).unwrap();
        assert_eq!(row.fields, ["alpha", "I", "hello  world"]);
        assert_eq!(row.level, Some(b'I'));
        assert!(row.pid.is_none());
        assert_eq!(scan.len(), 2);
        assert_eq!(scan.mark(), "keep");
        assert!(scan
            .set_format(&FormatSpec::regex("bad", "(", 2, None, None))
            .unwrap_err()
            .len()
            > 0);
        assert_eq!(scan.columns(0).unwrap().fields, ["alpha", "I", "hello  world"]);
        assert!(scan
            .set_format(&FormatSpec::regex("wide", "a*", 2, None, None))
            .unwrap_err()
            .len()
            > 0);
        assert!(scan
            .set_format(&FormatSpec::steps("none", &[], None, None))
            .is_err());
        assert!(scan
            .set_format(&FormatSpec::regex("zero-cols", r"\s+", 0, None, None))
            .is_err());
        assert_eq!(scan.len(), 2);
        assert_eq!(scan.mark(), "keep");
        assert!(scan.columns(9).is_err());
    }

    #[test]
    fn check_and_samples() {
        check_format::<Scan>().unwrap();
    }

    #[test]
    fn faster_than_regex_on_threadtime() {
        if cfg!(debug_assertions) {
            return;
        }
        use std::time::Instant;
        let spec = FormatSpec::threadtime();
        let compiled = compile(&spec).unwrap();
        let n = logbat_format::RACE_LINES;
        let lines: Vec<String> = (0..n).map(race_line).collect();
        let mut scan = Scan::open();
        for line in &lines {
            scan.append(line.as_bytes());
        }
        let mut time_scan = || {
            let started = Instant::now();
            scan.set_format(&spec).unwrap();
            for i in 0..n as usize {
                std::hint::black_box(scan.columns(i).unwrap());
            }
            started.elapsed().as_nanos()
        };
        let time_regex = || {
            let started = Instant::now();
            for line in &lines {
                std::hint::black_box(split_line(&compiled, line.as_bytes()));
            }
            started.elapsed().as_nanos()
        };
        let _ = time_scan();
        let _ = time_regex();
        let mut scan_ns = u128::MAX;
        let mut regex_ns = u128::MAX;
        for _ in 0..3 {
            scan_ns = scan_ns.min(time_scan());
            regex_ns = regex_ns.min(time_regex());
        }
        eprintln!("scan_ns={scan_ns} regex_ns={regex_ns}");
        assert!(
            scan_ns < regex_ns,
            "handwritten scan {scan_ns} ns was not faster than regex {regex_ns} ns"
        );
    }
}
