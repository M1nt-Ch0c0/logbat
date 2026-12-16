//! 格式竞速。接口约定见 `docs/kernel.md` 第 9 节。

use std::time::Instant;

use logbat_types::{sample_from_elapsed, write_report, Machine};
use regex::Regex;

pub const RACE_LINES: u32 = 100_000;

const THREADTIME: &str = r"\s+:\s+|:?\s+";
const STUDIO: &str = r"\s+";
const LOGCAT_TIME: &str = r"/|\s+\(\s+|\s+\(|\(\s+|\(|\s+|\)?:?\s+";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Split {
    Plain,
    Regex { pattern: String, columns: usize },
    Steps { patterns: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormatSpec {
    pub name: String,
    pub split: Split,
    pub level_at: Option<usize>,
    pub pid_at: Option<usize>,
}

impl FormatSpec {
    pub fn plain() -> Self {
        Self {
            name: "plain text".into(),
            split: Split::Plain,
            level_at: None,
            pid_at: None,
        }
    }

    pub fn threadtime() -> Self {
        Self {
            name: "logcat".into(),
            split: Split::Regex {
                pattern: THREADTIME.into(),
                columns: 7,
            },
            level_at: Some(4),
            pid_at: Some(2),
        }
    }

    pub fn android_studio() -> Self {
        Self {
            name: "android studio".into(),
            split: Split::Regex {
                pattern: STUDIO.into(),
                columns: 7,
            },
            level_at: Some(5),
            pid_at: None,
        }
    }

    pub fn logcat_time() -> Self {
        Self {
            name: "logcat -v time".into(),
            split: Split::Regex {
                pattern: LOGCAT_TIME.into(),
                columns: 6,
            },
            level_at: Some(2),
            pid_at: Some(4),
        }
    }

    pub fn multi_separator() -> Self {
        Self::steps(
            "logcat multi separator",
            &[r"\s+", r"\s+", r"\s+", r"\s+", r"\s+", r"\s+:\s+|:\s+"],
            Some(4),
            Some(2),
        )
    }

    pub fn regex(
        name: impl Into<String>,
        pattern: impl Into<String>,
        columns: usize,
        level_at: Option<usize>,
        pid_at: Option<usize>,
    ) -> Self {
        Self {
            name: name.into(),
            split: Split::Regex {
                pattern: pattern.into(),
                columns,
            },
            level_at,
            pid_at,
        }
    }

    pub fn steps(
        name: impl Into<String>,
        patterns: &[&str],
        level_at: Option<usize>,
        pid_at: Option<usize>,
    ) -> Self {
        Self {
            name: name.into(),
            split: Split::Steps {
                patterns: patterns.iter().map(|p| (*p).to_string()).collect(),
            },
            level_at,
            pid_at,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub fields: Vec<String>,
    pub level: Option<u8>,
    pub pid: Option<u32>,
}

enum CompiledSplit {
    Plain,
    Regex { re: Regex, columns: usize },
    Steps { res: Vec<Regex> },
}

pub struct Compiled {
    threadtime_columns: Option<usize>,
    split: CompiledSplit,
    level_at: Option<usize>,
    pid_at: Option<usize>,
}

pub fn compile(spec: &FormatSpec) -> Result<Compiled, String> {
    compile_limited(spec, None)
}

/// Limit the compiled program and DFA cache when the caller owns a storage budget.
pub fn compile_limited(spec: &FormatSpec, limit: Option<usize>) -> Result<Compiled, String> {
    let split = match &spec.split {
        Split::Plain => CompiledSplit::Plain,
        Split::Regex { pattern, columns } => {
            if *columns == 0 {
                return Err("column count is 0".into());
            }
            CompiledSplit::Regex {
                re: compile_one(pattern, limit)?,
                columns: *columns,
            }
        }
        Split::Steps { patterns } => {
            if patterns.is_empty() {
                return Err("no steps".into());
            }
            let mut res = Vec::with_capacity(patterns.len());
            for pattern in patterns {
                res.push(compile_one(pattern, limit)?);
            }
            CompiledSplit::Steps { res }
        }
    };
    Ok(Compiled {
        threadtime_columns: match &spec.split {
            Split::Regex { pattern, columns } if pattern == THREADTIME => Some(*columns),
            _ => None,
        },
        split,
        level_at: spec.level_at,
        pid_at: spec.pid_at,
    })
}

fn compile_one(pattern: &str, limit: Option<usize>) -> Result<Regex, String> {
    let mut builder = regex::RegexBuilder::new(pattern);
    if let Some(bytes) = limit {
        builder.size_limit(bytes / 2).dfa_size_limit(bytes / 2);
    }
    let re = builder
        .unicode(false)
        .build()
        .map_err(|err| err.to_string())?;
    if re.is_match("") {
        return Err(format!("zero-width pattern: {pattern}"));
    }
    Ok(re)
}

/// 裁判对答案用的切法。方案的计时路径不要调用它。
pub fn split_line(compiled: &Compiled, line: &[u8]) -> Row {
    let Ok(text) = std::str::from_utf8(line) else {
        return Row {
            fields: vec![String::from_utf8_lossy(line).into_owned()],
            level: None,
            pid: None,
        };
    };
    let fields = match &compiled.split {
        CompiledSplit::Plain => vec![text.to_string()],
        CompiledSplit::Regex { re, columns } => split_regex(re, text, *columns),
        CompiledSplit::Steps { res } => split_steps(res, text),
    };
    let level = compiled
        .level_at
        .and_then(|idx| fields.get(idx))
        .and_then(|field| level_byte(field));
    let pid = compiled
        .pid_at
        .and_then(|idx| fields.get(idx))
        .and_then(|field| parse_pid(field));
    Row { fields, level, pid }
}

/// Metadata for a physical row. On invalid UTF-8 the sole field spans the raw
/// bytes. Its display text uses UTF-8 replacement, just like `split_line`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldMetadata {
    pub level: Option<u8>,
    pub pid: Option<u32>,
    pub valid_utf8: bool,
}

impl Compiled {
    /// Emit field ranges relative to the beginning of this line, without allocating strings.
    pub fn visit_fields(
        &self,
        line: &[u8],
        mut field: impl FnMut(std::ops::Range<usize>),
    ) -> FieldMetadata {
        let mut meta = FieldMetadata {
            level: None,
            pid: None,
            valid_utf8: false,
        };
        let Ok(text) = std::str::from_utf8(line) else {
            field(0..line.len());
            return meta;
        };
        meta.valid_utf8 = true;
        let mut column = 0;
        let mut emit = |range: std::ops::Range<usize>| {
            if self.level_at == Some(column) {
                meta.level = level_byte(&text[range.clone()]);
            }
            if self.pid_at == Some(column) {
                meta.pid = parse_pid(&text[range.clone()]);
            }
            column += 1;
            field(range);
        };
        let mut start = 0;
        if let Some(columns) = self.threadtime_columns {
            for _ in 1..columns {
                let Some((a, b)) = find_threadtime(line, start) else {
                    break;
                };
                emit(start..a);
                start = b;
            }
            emit(start..text.len());
            return meta;
        }
        match &self.split {
            CompiledSplit::Plain => {}
            CompiledSplit::Regex { re, columns } => {
                for hit in re.find_iter(text).take(*columns - 1) {
                    emit(start..hit.start());
                    start = hit.end();
                }
            }
            CompiledSplit::Steps { res } => {
                for re in res {
                    let Some(hit) = re.find(&text[start..]) else {
                        // An unmatched step yields the remaining field twice.
                        emit(start..text.len());
                        break;
                    };
                    emit(start..start + hit.start());
                    start += hit.end();
                }
            }
        }
        emit(start..text.len());
        meta
    }
}

#[inline(always)]
fn is_ws(b: u8) -> bool {
    b == b' ' || b.wrapping_sub(b'\t') <= (b'\r' - b'\t')
}

fn find_threadtime(bytes: &[u8], mut i: usize) -> Option<(usize, usize)> {
    let n = bytes.len();
    while i < n {
        let c = bytes[i];
        if is_ws(c) {
            let start = i;
            i += 1;
            while i < n && is_ws(bytes[i]) {
                i += 1;
            }
            if let Some(end) = colon_ws(bytes, i) {
                return Some((start, end));
            }
            return Some((start, i));
        }
        if c == b':' {
            if let Some(end) = colon_ws(bytes, i) {
                return Some((i, end));
            }
        }
        i += 1;
    }
    None
}

/// 从 `i` 起是 `:` 且后面至少一个空白时，返回这段结尾。
#[inline(always)]
fn colon_ws(bytes: &[u8], i: usize) -> Option<usize> {
    if i < bytes.len() && bytes[i] == b':' {
        let mut k = i + 1;
        if k < bytes.len() && is_ws(bytes[k]) {
            k += 1;
            while k < bytes.len() && is_ws(bytes[k]) {
                k += 1;
            }
            return Some(k);
        }
    }
    None
}

fn split_regex(re: &Regex, line: &str, columns: usize) -> Vec<String> {
    let mut out = Vec::new();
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
    let mut out = Vec::new();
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

/// Parse an unsigned decimal PID. Rust's integer parser also accepts a leading plus.
pub fn parse_pid(field: &str) -> Option<u32> {
    if !field.as_bytes().first()?.is_ascii_digit() {
        return None;
    }
    field.parse().ok()
}

fn level_byte(field: &str) -> Option<u8> {
    match field.as_bytes() {
        [b @ (b'V' | b'D' | b'I' | b'W' | b'E' | b'F')] => Some(*b),
        _ => None,
    }
}

pub fn race_line(index: u32) -> String {
    let level = b"VDIWEF"[(index as usize) % 6] as char;
    let second = (index / 1000) % 60;
    let millis = index % 1000;
    let pid = 1000 + (index % 50_000);
    let tid = 2000 + (index % 40_000);
    format!(
        "11-20 23:29:{second:02}.{millis:03}  {pid}  {tid} {level} Tag{index}  : message {index}"
    )
}

pub fn mix_row(mut sum: u64, index: usize, row: &Row) -> u64 {
    sum = sum.wrapping_mul(131).wrapping_add(index as u64);
    for field in &row.fields {
        for byte in field.as_bytes() {
            sum = sum.wrapping_mul(131).wrapping_add(*byte as u64);
        }
        sum = sum.wrapping_mul(131).wrapping_add(0xff);
    }
    sum = sum
        .wrapping_mul(131)
        .wrapping_add(row.level.unwrap_or(0) as u64);
    sum.wrapping_mul(131).wrapping_add(row.pid.unwrap_or(0) as u64)
}

pub trait Formats: Sized {
    fn open() -> Self;
    fn set_format(&mut self, spec: &FormatSpec) -> Result<(), String>;
    fn append(&mut self, line: &[u8]);
    fn len(&self) -> usize;
    fn columns(&self, index: usize) -> Result<Row, String>;
    fn set_mark(&mut self, mark: &str);
    fn mark(&self) -> &str;
}

pub fn check_format<F: Formats>() -> Result<(), String> {
    let mut fmt = F::open();
    fmt.set_mark("keep");
    fmt.append(b"This line is sample 0");
    fmt.set_format(&FormatSpec::plain()).map_err(|e| e.to_string())?;
    expect_row(
        &fmt.columns(0)?,
        &["This line is sample 0"],
        None,
        None,
    )?;
    if fmt.mark() != "keep" {
        return Err("plain set_format cleared the mark".into());
    }

    fmt.append(b"a\xff b");
    fmt.set_format(&FormatSpec::threadtime())?;
    expect_row(&fmt.columns(1)?, &["a\u{fffd} b"], None, None)?;

    let samples = [
        "11-20 23:29:26.908  1376  3136 V Test0  : This line is sample 0",
        "not a log",
    ];
    let mut fresh = F::open();
    fresh.set_mark("still");
    for line in samples {
        fresh.append(line.as_bytes());
    }
    fresh.set_format(&FormatSpec::threadtime())?;
    if fresh.len() != 2 || fresh.mark() != "still" {
        return Err("set_format dropped lines or the mark".into());
    }
    expect_row(
        &fresh.columns(0)?,
        &["11-20", "23:29:26.908", "1376", "3136", "V", "Test0", "This line is sample 0"],
        Some(b'V'),
        Some(1376),
    )?;
    let short = fresh.columns(1)?;
    if short.fields.len() >= 7 || short.level.is_some() || short.pid.is_some() {
        return Err(format!("short line was padded or parsed: {short:?}"));
    }

    let mut timed = F::open();
    timed.append(b"11-20 23:29:26.908  V/Test0(  1376): This line is sample 0");
    timed.set_format(&FormatSpec::logcat_time())?;
    expect_row(
        &timed.columns(0)?,
        &["11-20", "23:29:26.908", "V", "Test0", "1376", "This line is sample 0"],
        Some(b'V'),
        Some(1376),
    )?;

    let mut studio = F::open();
    studio.append(
        b"2024-12-24 11:47:05.005  1351-2455  Test0        TestPackage                          V  hello  world",
    );
    studio.set_format(&FormatSpec::android_studio())?;
    expect_row(
        &studio.columns(0)?,
        &[
            "2024-12-24",
            "11:47:05.005",
            "1351-2455",
            "Test0",
            "TestPackage",
            "V",
            "hello  world",
        ],
        Some(b'V'),
        None,
    )?;

    let mut multi = F::open();
    for line in [
        "11-20 23:29:26.908  1376  3136 V Test0  : This line is sample 0",
        "11-20 23:29:26.908  1376  3136 I Test2 test  : This line is sample 2",
        "11-20 23:29:26.908  1376  3136 E   : This line is sample 4",
    ] {
        multi.append(line.as_bytes());
    }
    multi.set_format(&FormatSpec::multi_separator())?;
    expect_row(
        &multi.columns(0)?,
        &["11-20", "23:29:26.908", "1376", "3136", "V", "Test0", "This line is sample 0"],
        Some(b'V'),
        Some(1376),
    )?;
    expect_row(
        &multi.columns(1)?,
        &["11-20", "23:29:26.908", "1376", "3136", "I", "Test2 test", "This line is sample 2"],
        Some(b'I'),
        Some(1376),
    )?;
    expect_row(
        &multi.columns(2)?,
        &["11-20", "23:29:26.908", "1376", "3136", "E", "", "This line is sample 4"],
        Some(b'E'),
        Some(1376),
    )?;

    let mut custom = F::open();
    custom.append(b"alpha I hello  world");
    custom.set_format(&FormatSpec::regex("custom", r"\s+", 3, Some(1), None))?;
    expect_row(
        &custom.columns(0)?,
        &["alpha", "I", "hello  world"],
        Some(b'I'),
        None,
    )?;

    let mut ids = F::open();
    ids.set_format(&FormatSpec::regex("pid", ":", 2, None, Some(0)))?;
    for (i, (text, expected)) in [("+12", None), ("0007", Some(7)), ("4294967296", None)].iter().enumerate() {
        ids.append(text.as_bytes());
        expect_row(&ids.columns(i)?, &[*text], None, *expected)?;
    }

    let mut missed = F::open();
    missed.append(b"abc");
    missed.set_format(&FormatSpec::steps("miss", &["z"], None, None))?;
    expect_row(&missed.columns(0)?, &["abc", "abc"], None, None)?;

    let mut bad = F::open();
    match bad.set_format(&FormatSpec::regex("bad", "(", 2, None, None)) {
        Err(err) if !err.is_empty() => {}
        Err(_) => return Err("empty regex error".into()),
        Ok(()) => return Err("invalid regex was accepted".into()),
    }
    match bad.set_format(&FormatSpec::regex("wide", "a*", 2, None, None)) {
        Err(err) if !err.is_empty() => {}
        other => return Err(format!("zero-width pattern: {other:?}")),
    }
    Ok(())
}

fn expect_row(row: &Row, fields: &[&str], level: Option<u8>, pid: Option<u32>) -> Result<(), String> {
    if row.fields.iter().map(String::as_str).ne(fields.iter().copied())
        || row.level != level
        || row.pid != pid
    {
        return Err(format!("row {row:?} != {fields:?} level={level:?} pid={pid:?}"));
    }
    Ok(())
}

pub struct FormatScore {
    pub score_ns: u128,
    pub lines: u64,
}

pub fn run_format_race<F: Formats>(name: &str, dir: &std::path::Path) -> Result<FormatScore, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let spec = FormatSpec::threadtime();
    let compiled = compile(&spec)?;
    let mut lines = Vec::with_capacity(RACE_LINES as usize);
    let mut expect = 0u64;
    for i in 0..RACE_LINES {
        let line = race_line(i);
        expect = mix_row(expect, i as usize, &split_line(&compiled, line.as_bytes()));
        lines.push(line);
    }

    let mut fmt = F::open();
    fmt.set_mark("race");
    fmt.set_format(&FormatSpec::plain())?;
    for line in &lines {
        fmt.append(line.as_bytes());
    }
    if fmt.len() != RACE_LINES as usize {
        return Err(format!("loaded {} lines", fmt.len()));
    }

    let started = Instant::now();
    fmt.set_format(&spec)?;
    let mut got = 0u64;
    for i in 0..RACE_LINES as usize {
        got = mix_row(got, i, &fmt.columns(i)?);
    }
    let score_ns = started.elapsed().as_nanos();
    std::hint::black_box(got);
    if got != expect {
        return Err(format!("checksum {got:#x} != {expect:#x}"));
    }
    if fmt.mark() != "race" || fmt.len() != RACE_LINES as usize {
        return Err("set_format changed the mark or the line count".into());
    }
    for i in [0u32, 1, 7, 100, RACE_LINES - 1] {
        let row = fmt.columns(i as usize)?;
        let oracle = split_line(&compiled, lines[i as usize].as_bytes());
        if row != oracle {
            return Err(format!("line {i}: {row:?} != {oracle:?}"));
        }
    }

    let score = FormatScore {
        score_ns,
        lines: RACE_LINES as u64,
    };
    let sample = sample_from_elapsed(
        "format",
        name,
        lines.iter().map(|line| line.len() as u64 + 1).sum(),
        score.lines,
        1,
        score.score_ns,
        "format",
        "threadtime set_format + columns",
    );
    write_report(&dir.join("results.json"), &Machine::current(), &[sample]).map_err(|e| e.to_string())?;
    Ok(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ref {
        lines: Vec<Vec<u8>>,
        compiled: Option<Compiled>,
        mark: String,
    }

    impl Formats for Ref {
        fn open() -> Self {
            Self {
                lines: Vec::new(),
                compiled: None,
                mark: String::new(),
            }
        }
        fn set_format(&mut self, spec: &FormatSpec) -> Result<(), String> {
            self.compiled = Some(compile(spec)?);
            Ok(())
        }
        fn append(&mut self, line: &[u8]) {
            self.lines.push(line.to_vec());
        }
        fn len(&self) -> usize {
            self.lines.len()
        }
        fn columns(&self, index: usize) -> Result<Row, String> {
            let line = self.lines.get(index).ok_or("out of range")?;
            let compiled = self.compiled.as_ref().ok_or("no format")?;
            Ok(split_line(compiled, line))
        }
        fn set_mark(&mut self, mark: &str) {
            self.mark = mark.to_string();
        }
        fn mark(&self) -> &str {
            &self.mark
        }
    }

    #[test]
    fn oracle_and_race() {
        check_format::<Ref>().unwrap();
        let dir = std::env::temp_dir().join(format!("logbat-format-{}", std::process::id()));
        let score = run_format_race::<Ref>("ref", &dir).unwrap();
        assert!(score.score_ns > 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
