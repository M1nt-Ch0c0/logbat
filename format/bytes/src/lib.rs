//! 字节快速路径。threadtime、android studio、多种分隔符按空白和冒号扫描。
//! logcat -v time 和认不出的自定义正则才编译 `regex`（unicode 关闭）。

use logbat_format::{FormatSpec, Formats, Row, Split};
use regex::Regex;

const THREADTIME: &str = r"\s+:\s+|:?\s+";
const SPACES: &str = r"\s+";
const MULTI_LAST: &str = r"\s+:\s+|:\s+";

/// `unicode(false)` 时 `\s` 是水平制表、换行、垂直制表、换页、回车和空格。
#[inline(always)]
fn is_ws(b: u8) -> bool {
    b == b' ' || b.wrapping_sub(b'\t') <= (b'\r' - b'\t')
}

enum Kind {
    Plain {
        level_at: Option<usize>,
        pid_at: Option<usize>,
    },
    /// `\s+`，最多切 `columns - 1` 刀。
    Spaces {
        columns: usize,
        level_at: Option<usize>,
        pid_at: Option<usize>,
    },
    /// `\s+:\s+|:?\s+`，最多切 `columns - 1` 刀。
    Threadtime {
        columns: usize,
        level_at: Option<usize>,
        pid_at: Option<usize>,
    },
    /// 五次 `\s+`，再 `\s+:\s+|:\s+`。
    Multi {
        level_at: Option<usize>,
        pid_at: Option<usize>,
    },
    Regex {
        re: Regex,
        columns: usize,
        level_at: Option<usize>,
        pid_at: Option<usize>,
    },
    Steps {
        res: Vec<Regex>,
        level_at: Option<usize>,
        pid_at: Option<usize>,
    },
}

pub struct Bytes {
    buf: Vec<u8>,
    /// 每行起点。行 `i` 是 `buf[starts[i] .. starts[i+1]]`，最后一行到 `buf.len()`。
    starts: Vec<usize>,
    /// 1 表示该行是合法 UTF-8。非法 UTF-8 不切。
    utf8: Vec<u8>,
    kind: Option<Kind>,
    mark: String,
}

impl Bytes {
    fn line(&self, index: usize) -> Option<&[u8]> {
        let start = *self.starts.get(index)?;
        let end = self.starts.get(index + 1).copied().unwrap_or(self.buf.len());
        Some(&self.buf[start..end])
    }
}

impl Formats for Bytes {
    fn open() -> Self {
        Self {
            buf: Vec::new(),
            starts: Vec::new(),
            utf8: Vec::new(),
            kind: None,
            mark: String::new(),
        }
    }

    fn set_format(&mut self, spec: &FormatSpec) -> Result<(), String> {
        let kind = compile_kind(spec)?;
        self.kind = Some(kind);
        Ok(())
    }

    fn append(&mut self, line: &[u8]) {
        self.starts.push(self.buf.len());
        self.utf8.push(u8::from(std::str::from_utf8(line).is_ok()));
        self.buf.extend_from_slice(line);
    }

    fn len(&self) -> usize {
        self.starts.len()
    }

    fn columns(&self, index: usize) -> Result<Row, String> {
        let line = self.line(index).ok_or("out of range")?;
        let kind = self.kind.as_ref().ok_or("no format")?;
        if self.utf8.get(index).copied() != Some(1) {
            return Ok(invalid_row(line));
        }
        // 整行已验证，分隔符都是 ASCII，切点落在字符边界上。
        let text = unsafe { std::str::from_utf8_unchecked(line) };
        Ok(match kind {
            Kind::Plain { level_at, pid_at } => finish(vec![text.to_string()], *level_at, *pid_at),
            Kind::Spaces {
                columns,
                level_at,
                pid_at,
            } => finish(split_spaces(text, *columns), *level_at, *pid_at),
            Kind::Threadtime {
                columns,
                level_at,
                pid_at,
            } => finish(split_threadtime(text, *columns), *level_at, *pid_at),
            Kind::Multi { level_at, pid_at } => finish(split_multi(text), *level_at, *pid_at),
            Kind::Regex {
                re,
                columns,
                level_at,
                pid_at,
            } => finish(split_regex(re, text, *columns), *level_at, *pid_at),
            Kind::Steps {
                res,
                level_at,
                pid_at,
            } => finish(split_steps(res, text), *level_at, *pid_at),
        })
    }

    fn set_mark(&mut self, mark: &str) {
        self.mark.clear();
        self.mark.push_str(mark);
    }

    fn mark(&self) -> &str {
        &self.mark
    }
}

fn compile_kind(spec: &FormatSpec) -> Result<Kind, String> {
    let level_at = spec.level_at;
    let pid_at = spec.pid_at;
    match &spec.split {
        Split::Plain => Ok(Kind::Plain { level_at, pid_at }),
        Split::Regex { pattern, columns } => {
            if *columns == 0 {
                return Err("column count is 0".into());
            }
            if pattern == SPACES {
                return Ok(Kind::Spaces {
                    columns: *columns,
                    level_at,
                    pid_at,
                });
            }
            if pattern == THREADTIME {
                return Ok(Kind::Threadtime {
                    columns: *columns,
                    level_at,
                    pid_at,
                });
            }
            Ok(Kind::Regex {
                re: compile_one(pattern)?,
                columns: *columns,
                level_at,
                pid_at,
            })
        }
        Split::Steps { patterns } => {
            if patterns.is_empty() {
                return Err("no steps".into());
            }
            if is_multi(patterns) {
                return Ok(Kind::Multi { level_at, pid_at });
            }
            let mut res = Vec::with_capacity(patterns.len());
            for pattern in patterns {
                res.push(compile_one(pattern)?);
            }
            Ok(Kind::Steps {
                res,
                level_at,
                pid_at,
            })
        }
    }
}

fn is_multi(patterns: &[String]) -> bool {
    patterns.len() == 6
        && patterns[5] == MULTI_LAST
        && patterns[..5].iter().all(|p| p == SPACES)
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

fn invalid_row(line: &[u8]) -> Row {
    Row {
        fields: vec![String::from_utf8_lossy(line).into_owned()],
        level: None,
        pid: None,
    }
}

fn finish(fields: Vec<String>, level_at: Option<usize>, pid_at: Option<usize>) -> Row {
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

/// 最多切 `columns - 1` 刀。匹配不到就停，不补空列。
fn split_limited(
    text: &str,
    columns: usize,
    mut find: impl FnMut(&[u8], usize) -> Option<(usize, usize)>,
) -> Vec<String> {
    let bytes = text.as_bytes();
    let max_cuts = columns - 1;
    let mut out = Vec::with_capacity(max_cuts.min(8) + 1);
    let mut last = 0usize;
    let mut from = 0usize;
    let mut cuts = 0usize;
    while cuts < max_cuts {
        let Some((start, end)) = find(bytes, from) else {
            break;
        };
        debug_assert!(start >= from && end > start);
        out.push(text[last..start].to_string());
        last = end;
        from = end;
        cuts += 1;
    }
    out.push(text[last..].to_string());
    out
}

fn split_spaces(text: &str, columns: usize) -> Vec<String> {
    split_limited(text, columns, find_ws)
}

fn split_threadtime(text: &str, columns: usize) -> Vec<String> {
    split_limited(text, columns, find_threadtime)
}

/// 第一处 `\s+`。
fn find_ws(bytes: &[u8], mut i: usize) -> Option<(usize, usize)> {
    let n = bytes.len();
    while i < n {
        if is_ws(bytes[i]) {
            let start = i;
            i += 1;
            while i < n && is_ws(bytes[i]) {
                i += 1;
            }
            return Some((start, i));
        }
        i += 1;
    }
    None
}

/// `\s+:\s+|:?\s+` 的最左优先匹配。空白处先试「空白 + 冒号 + 空白」。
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

/// `\s+:\s+|:\s+`。纯空白不是分隔符。
fn find_colon_sep(bytes: &[u8], mut i: usize) -> Option<(usize, usize)> {
    let n = bytes.len();
    while i < n {
        if is_ws(bytes[i]) {
            let start = i;
            let mut j = i + 1;
            while j < n && is_ws(bytes[j]) {
                j += 1;
            }
            if let Some(end) = colon_ws(bytes, j) {
                return Some((start, end));
            }
            i = j;
            continue;
        }
        if bytes[i] == b':' {
            if let Some(end) = colon_ws(bytes, i) {
                return Some((i, end));
            }
        }
        i += 1;
    }
    None
}

fn split_multi(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(7);
    let mut rest = 0usize;
    for _ in 0..5 {
        match find_ws(bytes, rest) {
            Some((start, end)) => {
                out.push(text[rest..start].to_string());
                rest = end;
            }
            None => {
                push_twice(&mut out, &text[rest..]);
                return out;
            }
        }
    }
    match find_colon_sep(bytes, rest) {
        Some((start, end)) => {
            out.push(text[rest..start].to_string());
            rest = end;
        }
        None => {
            push_twice(&mut out, &text[rest..]);
            return out;
        }
    }
    out.push(text[rest..].to_string());
    out
}

/// 某一刀匹配不到时，剩余内容放进两列。
fn push_twice(out: &mut Vec<String>, rest: &str) {
    out.push(rest.to_string());
    out.push(rest.to_string());
}

fn split_regex(re: &Regex, line: &str, columns: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0usize;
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

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_format::{check_format, compile, split_line};

    fn expect(spec: &FormatSpec, line: &[u8]) {
        let mut fmt = Bytes::open();
        fmt.set_mark("keep");
        fmt.append(line);
        fmt.set_format(spec).unwrap();
        let got = fmt.columns(0).unwrap();
        let oracle = split_line(&compile(spec).unwrap(), line);
        assert_eq!(
            got,
            oracle,
            "spec {} line {:?}",
            spec.name,
            String::from_utf8_lossy(line)
        );
        assert_eq!(fmt.mark(), "keep");
        assert_eq!(fmt.len(), 1);
    }

    #[test]
    fn matches_oracle() {
        check_format::<Bytes>().unwrap();

        let specs = [
            FormatSpec::plain(),
            FormatSpec::threadtime(),
            FormatSpec::android_studio(),
            FormatSpec::logcat_time(),
            FormatSpec::multi_separator(),
            FormatSpec::regex("custom", r"\s+", 3, Some(1), None),
            FormatSpec::regex("custom7", THREADTIME, 4, Some(1), Some(0)),
            FormatSpec::steps("miss", &["z"], None, None),
            FormatSpec::steps("two", &[r"\s+", "z"], None, None),
        ];

        let mut lines: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b" ".to_vec(),
            b"   ".to_vec(),
            b"  :  ".to_vec(),
            b": ".to_vec(),
            b" :".to_vec(),
            b"a".to_vec(),
            b"a b".to_vec(),
            b"a  b".to_vec(),
            b"not a log".to_vec(),
            b"hello  world".to_vec(),
            b"alpha I hello  world".to_vec(),
            b"11-20 23:29:26.908  1376  3136 V Test0  : This line is sample 0".to_vec(),
            b"11-20 23:29:26.908  1376  3136 I Test2 test  : This line is sample 2".to_vec(),
            b"11-20 23:29:26.908  1376  3136 E   : This line is sample 4".to_vec(),
            b"11-20 23:29:26.908  V/Test0(  1376): This line is sample 0".to_vec(),
            b"2024-12-24 11:47:05.005  1351-2455  Test0        TestPackage                          V  hello  world".to_vec(),
            b"a\xff b".to_vec(),
            b"\xff".to_vec(),
            "你 好  世界".as_bytes().to_vec(),
            "a\u{00a0}b c".as_bytes().to_vec(),
            b"a\x0bb".to_vec(),
            b"a\x0cb".to_vec(),
            b"a\tb\nc\rd".to_vec(),
            b":: x".to_vec(),
            b": : x".to_vec(),
            b"a: b: c".to_vec(),
            b"a  : b  : c".to_vec(),
            b"a\t:\tb".to_vec(),
            b"tag  :".to_vec(),
            b"  :".to_vec(),
            b"V".to_vec(),
            b"1351-2455".to_vec(),
            b"+12".to_vec(),
            b"4294967296".to_vec(),
        ];
        for i in [0u32, 1, 7, 59, 100, 999, 1000, 49999, 50000] {
            lines.push(logbat_format::race_line(i).into_bytes());
        }
        for b in 0u8..=255 {
            lines.push(vec![b]);
            lines.push(vec![b'a', b, b'b']);
            lines.push(vec![b, b':', b' ']);
            lines.push(vec![b' ', b':', b]);
        }

        let mut state = 0x1234_5678_9abc_def0u64;
        for _ in 0..400 {
            let len = (next(&mut state) % 48) as usize;
            let mut line = Vec::with_capacity(len);
            for _ in 0..len {
                let b = next(&mut state) as u8;
                // 混合可打印字节、空白、冒号和偶尔的非法字节。
                line.push(match b % 11 {
                    0 => b' ',
                    1 => b':',
                    2 => b'\t',
                    3 => b'/',
                    4 => b'(',
                    5 => b')',
                    6 => 0xff,
                    7 => b'-',
                    _ => b'0' + (b % 10),
                });
            }
            lines.push(line);
        }

        for spec in &specs {
            for line in &lines {
                expect(spec, line);
            }
        }
    }

    #[test]
    fn plain_metadata_and_unconfigured_invalid_utf8() {
        let mut fmt = Bytes::open();
        fmt.append(&[0xff]);
        assert!(fmt.columns(0).is_err());
        expect(&FormatSpec { pid_at: Some(0), ..FormatSpec::plain() }, b"123");
        expect(&FormatSpec { level_at: Some(0), ..FormatSpec::plain() }, b"E");
    }

    #[test]
    fn failed_format_keeps_lines_and_mark() {
        let mut fmt = Bytes::open();
        fmt.set_mark("still");
        fmt.append(b"a b");
        fmt.set_format(&FormatSpec::plain()).unwrap();
        assert!(fmt
            .set_format(&FormatSpec::regex("bad", "(", 2, None, None))
            .unwrap_err()
            .len()
            > 0);
        assert!(fmt
            .set_format(&FormatSpec::regex("wide", "a*", 2, None, None))
            .unwrap_err()
            .len()
            > 0);
        assert_eq!(fmt.mark(), "still");
        assert_eq!(fmt.len(), 1);
        let row = fmt.columns(0).unwrap();
        assert_eq!(row.fields, vec!["a b".to_string()]);
        assert!(fmt.columns(1).is_err());
    }

    fn next(state: &mut u64) -> u64 {
        *state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        *state >> 33
    }
}
