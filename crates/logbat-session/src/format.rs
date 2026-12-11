//! lognote 自带的几种日志格式，外加用户指定的分隔符。

use logbat_parse::parse_chosen;

#[derive(Clone, Debug)]
pub struct LogFormat {
    pub name: String,
    pub columns: Vec<String>,
    pub level_column: Option<usize>,
    pub log_column: usize,
    pub package_column: Option<usize>,
    pub pid_column: Option<usize>,
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    Plain,
    Threadtime,
    LogcatTime,
    AndroidStudio,
    /// 分隔符按顺序尝试。最后一列是剩下的正文。
    Split(Vec<String>),
}

impl LogFormat {
    pub fn plain() -> Self {
        Self {
            name: "plain text".into(),
            columns: vec!["Log".into()],
            level_column: None,
            log_column: 0,
            package_column: None,
            pid_column: None,
            kind: Kind::Plain,
        }
    }

    pub fn threadtime() -> Self {
        Self {
            name: "logcat".into(),
            columns: ["Date", "Time", "PID", "TID", "Level", "Tag", "Log"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            level_column: Some(4),
            log_column: 6,
            package_column: None,
            pid_column: Some(2),
            kind: Kind::Threadtime,
        }
    }

    pub fn logcat_time() -> Self {
        Self {
            name: "logcat -v time".into(),
            columns: ["Date", "Time", "Level", "Tag", "PID", "Log"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            level_column: Some(2),
            log_column: 5,
            package_column: None,
            pid_column: Some(4),
            kind: Kind::LogcatTime,
        }
    }

    pub fn android_studio() -> Self {
        Self {
            name: "android studio".into(),
            columns: ["Date", "Time", "PID", "Tag", "Package", "Level", "Log"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            level_column: Some(5),
            log_column: 6,
            package_column: Some(4),
            pid_column: Some(2),
            kind: Kind::AndroidStudio,
        }
    }

    /// `separators` 里每一段都是分隔符本身，不是正则。多种分隔符按写出的顺序切开。
    pub fn custom(
        name: impl Into<String>,
        columns: Vec<String>,
        level_column: Option<usize>,
        log_column: usize,
        separators: Vec<String>,
    ) -> Self {
        let package_column = columns.iter().position(|c| c == "Package");
        let pid_column = columns.iter().position(|c| c == "PID");
        Self {
            name: name.into(),
            columns,
            level_column,
            log_column,
            package_column,
            pid_column,
            kind: Kind::Split(separators),
        }
    }

    pub fn multi_separator() -> Self {
        Self::custom(
            "logcat multi separator",
            ["Date", "Time", "PID", "TID", "Level", "Tag", "Log"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            Some(4),
            6,
            vec![" ".into(), ":".into()],
        )
    }

    pub(crate) fn named(&self) -> crate::backend::NamedFormat {
        use crate::backend::{FormatSpec, NamedFormat};
        let spec = match &self.kind {
            Kind::Plain => FormatSpec::plain(),
            Kind::Threadtime => FormatSpec::threadtime(),
            Kind::AndroidStudio => FormatSpec::android_studio(),
            Kind::LogcatTime => FormatSpec::logcat_time(),
            Kind::Split(_) => FormatSpec::regex(
                &self.name,
                r"\s+",
                self.columns.len(),
                self.level_column,
                self.pid_column,
            ),
        };
        let mut format = NamedFormat::new(spec, self.columns.clone());
        if let Kind::Split(separators) = &self.kind {
            format.legacy_separators = Some(separators.clone());
        }
        format
    }

    pub fn columns_of(&self, line: &[u8]) -> (Vec<String>, Option<u8>, Option<u32>) {
        match &self.kind {
            Kind::Plain => (vec![String::from_utf8_lossy(line).into_owned()], None, None),
            Kind::Threadtime => threadtime_columns(line),
            Kind::LogcatTime => logcat_time_columns(line),
            Kind::AndroidStudio => studio_columns(line),
            Kind::Split(seps) => split_columns(line, seps, self.columns.len(), self.level_column, self.pid_column),
        }
    }
}

fn threadtime_columns(line: &[u8]) -> (Vec<String>, Option<u8>, Option<u32>) {
    let parsed = parse_chosen(0, line);
    if !parsed.well_formed {
        return (vec![String::from_utf8_lossy(line).into_owned()], None, None);
    }
    let text = std::str::from_utf8(line).unwrap_or("");
    let mut tokens = text.split_whitespace();
    let date = tokens.next().unwrap_or("").to_string();
    let time = tokens.next().unwrap_or("").to_string();
    let pid = parsed.pid.unwrap_or(0);
    let tid = parsed.tid.unwrap_or(0);
    let level = parsed.level.and_then(|l| l.as_byte()).unwrap_or(b'?');
    let tag = slice_str(line, parsed.tag.start, parsed.tag.end);
    let msg = slice_str(line, parsed.message.start, parsed.message.end);
    let cols = vec![
        date,
        time,
        pid.to_string(),
        tid.to_string(),
        (level as char).to_string(),
        tag,
        msg,
    ];
    (cols, severity(level), Some(pid))
}

fn logcat_time_columns(line: &[u8]) -> (Vec<String>, Option<u8>, Option<u32>) {
    let text = match std::str::from_utf8(line) {
        Ok(text) => text,
        Err(_) => return (vec![String::from_utf8_lossy(line).into_owned()], None, None),
    };
    let Some((head, msg)) = text.split_once("):") else {
        return (vec![text.to_string()], None, None);
    };
    let msg = msg.trim_start().to_string();
    let Some((before_pid, pid_raw)) = head.rsplit_once('(') else {
        return (vec![text.to_string()], None, None);
    };
    let pid: u32 = pid_raw.trim().parse().unwrap_or(0);
    let Some((date_time, level_tag)) = before_pid.trim_end().rsplit_once(' ') else {
        return (vec![text.to_string()], None, None);
    };
    let mut dt = date_time.split_whitespace();
    let date = dt.next().unwrap_or("").to_string();
    let time = dt.next().unwrap_or("").to_string();
    let Some((level, tag)) = level_tag.split_once('/') else {
        return (vec![text.to_string()], None, None);
    };
    let level_b = level.as_bytes().first().copied().unwrap_or(b'?');
    let cols = vec![date, time, level.to_string(), tag.to_string(), pid.to_string(), msg];
    (cols, severity(level_b), Some(pid))
}

fn studio_columns(line: &[u8]) -> (Vec<String>, Option<u8>, Option<u32>) {
    let text = String::from_utf8_lossy(line);
    let mut parts = text.split_whitespace();
    let mut cols = Vec::new();
    for _ in 0..6 {
        cols.push(parts.next().unwrap_or("").to_string());
    }
    cols.push(parts.collect::<Vec<_>>().join(" "));
    let level_b = cols.get(5).and_then(|s| s.as_bytes().first().copied()).unwrap_or(b'?');
    let pid = cols.get(2).and_then(|s| s.split('-').next()).and_then(|s| s.parse().ok());
    (cols, severity(level_b), pid)
}

fn split_columns(
    line: &[u8],
    seps: &[String],
    n: usize,
    level_column: Option<usize>,
    pid_column: Option<usize>,
) -> (Vec<String>, Option<u8>, Option<u32>) {
    let text = String::from_utf8_lossy(line).into_owned();
    let mut rest = text.as_str();
    let mut cols = Vec::new();
    while cols.len() + 1 < n {
        let Some(at) = seps.iter().filter_map(|sep| rest.find(sep.as_str()).map(|i| (i, sep.len()))).min_by_key(|(i, _)| *i) else {
            break;
        };
        cols.push(rest[..at.0].trim().to_string());
        rest = &rest[at.0 + at.1..];
    }
    cols.push(rest.trim().to_string());
    while cols.len() < n {
        cols.push(String::new());
    }
    let level_b = level_column
        .and_then(|i| cols.get(i))
        .and_then(|s| s.as_bytes().first().copied())
        .unwrap_or(b'?');
    let pid = pid_column.and_then(|i| cols.get(i)).and_then(|s| s.parse().ok());
    (cols, severity(level_b), pid)
}

fn slice_str(line: &[u8], start: u64, end: u64) -> String {
    let s = start as usize;
    let e = (end as usize).min(line.len());
    String::from_utf8_lossy(&line[s.min(line.len())..e]).into_owned()
}

fn severity(b: u8) -> Option<u8> {
    Some(match b {
        b'V' => 1,
        b'D' => 2,
        b'I' => 3,
        b'W' => 4,
        b'E' => 5,
        b'F' => 6,
        _ => return None,
    })
}
