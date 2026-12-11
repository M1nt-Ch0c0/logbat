//! 格式竞速的正则对照。内置格式和自定义都走同一条正则切分，不给 threadtime 写专门扫描。
//!
//! `set_format` 用新正则重切已经放进来的行，不清行，也不清 `set_mark`。

use logbat_format::{FormatSpec, Formats, Row, Split};
use regex::Regex;

pub struct RegexFormat {
    raw: Vec<Vec<u8>>,
    rows: Vec<Row>,
    compiled: Option<Compiled>,
    mark: String,
}

struct Compiled {
    split: CompiledSplit,
    level_at: Option<usize>,
    pid_at: Option<usize>,
}

enum CompiledSplit {
    Plain,
    Regex { re: Regex, columns: usize },
    Steps { res: Vec<Regex> },
}

impl Formats for RegexFormat {
    fn open() -> Self {
        Self {
            raw: Vec::new(),
            rows: Vec::new(),
            compiled: None,
            mark: String::new(),
        }
    }

    fn set_format(&mut self, spec: &FormatSpec) -> Result<(), String> {
        let compiled = compile(spec)?;
        self.rows = self.raw.iter().map(|line| cut(&compiled, line)).collect();
        self.compiled = Some(compiled);
        Ok(())
    }

    fn append(&mut self, line: &[u8]) {
        if let Some(compiled) = &self.compiled {
            self.rows.push(cut(compiled, line));
        }
        self.raw.push(line.to_vec());
    }

    fn len(&self) -> usize {
        self.raw.len()
    }

    fn columns(&self, index: usize) -> Result<Row, String> {
        if self.compiled.is_none() {
            return Err("no format".into());
        }
        self.rows.get(index).cloned().ok_or_else(|| "out of range".into())
    }

    fn set_mark(&mut self, mark: &str) {
        self.mark = mark.to_string();
    }

    fn mark(&self) -> &str {
        &self.mark
    }
}

fn compile(spec: &FormatSpec) -> Result<Compiled, String> {
    let split = match &spec.split {
        Split::Plain => CompiledSplit::Plain,
        Split::Regex { pattern, columns } => {
            if *columns == 0 {
                return Err("column count is 0".into());
            }
            CompiledSplit::Regex {
                re: compile_one(pattern)?,
                columns: *columns,
            }
        }
        Split::Steps { patterns } => {
            if patterns.is_empty() {
                return Err("no steps".into());
            }
            let mut res = Vec::with_capacity(patterns.len());
            for pattern in patterns {
                res.push(compile_one(pattern)?);
            }
            CompiledSplit::Steps { res }
        }
    };
    Ok(Compiled {
        split,
        level_at: spec.level_at,
        pid_at: spec.pid_at,
    })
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

fn cut(compiled: &Compiled, line: &[u8]) -> Row {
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
        .and_then(|field| logbat_format::parse_pid(field));
    Row { fields, level, pid }
}

/// 一条正则最多切 `columns - 1` 刀，最后一列是剩下的正文。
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

/// 每段只切第一刀。某段匹配不到时，把剩余内容再放一列，然后停。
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

fn level_byte(field: &str) -> Option<u8> {
    match field.as_bytes() {
        [b @ (b'V' | b'D' | b'I' | b'W' | b'E' | b'F')] => Some(*b),
        _ => None,
    }
}
