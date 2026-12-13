//! Private newline-delimited JSON protocol for the local desktop host.
//! Paths are host-owned. This process does not listen on a network interface.
use logbat_session::backend::{
    Backend, DisplayRow, FieldRule, NamedFormat, Options, PageLimits, PageResult, ReadContent,
    ReadField, ReadScope, Revision, RowId, Selection, Settings, Snapshot, ViewSpec,
};
#[path = "logbat_bridge/capture.rs"]
mod capture;
use logbat_session::backend::{Action, CustomFormat, JobState, TriggerMode};
use logbat_session::backend::{FormatSpec, SourceHandle, SourceKey, SourceState};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    error::Error,
    fmt::Write as FmtWrite,
    io::{self, BufRead, BufWriter, Write},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const PAGE_ROWS: usize = 512;
const PAGE_BYTES: usize = 4 << 20;
const MESSAGE_BYTES: usize = 1 << 20;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FilterRule {
    field: String,
    pattern: String,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    case_on: bool,
    #[serde(default)]
    exclude: bool,
    #[serde(default = "enabled")]
    on: bool,
}
fn enabled() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Command {
    New,
    Open {
        paths: Vec<PathBuf>,
        names: Option<Vec<String>>,
    },
    #[serde(rename = "setProcesses")]
    SetProcesses {
        session: String,
        #[serde(rename = "sourceKey")]
        source_key: SourceKey,
        processes: HashMap<String, String>,
    },
    Sources {
        session: String,
    },
    Filter {
        session: String,
        rules: Vec<FilterRule>,
        #[serde(default)]
        level: String,
    },
    #[serde(rename = "previewFilter")]
    PreviewFilter {
        session: String,
        rules: Vec<FilterRule>,
        #[serde(default)]
        level: String,
        limit: Option<usize>,
    },
    Page {
        session: String,
        scope: Scope,
        start: u64,
        limit: usize,
        #[serde(default)]
        tail: bool,
    },
    Export {
        session: String,
        scope: Scope,
        format: Content,
        #[serde(rename = "sourceKey")]
        source_key: Option<SourceKey>,
        path: PathBuf,
    },
    #[serde(rename = "previewFormat")]
    PreviewFormat {
        session: String,
        format: String,
        limit: Option<usize>,
        #[serde(flatten)]
        config: serde_json::Map<String, Value>,
    },
    Format {
        session: String,
        format: String,
        #[serde(flatten)]
        config: serde_json::Map<String, Value>,
    },
    Bookmark {
        session: String,
        id: Option<u64>,
        ids: Option<Vec<u64>>,
        on: bool,
    },
    Find {
        session: String,
        scope: Scope,
        pattern: String,
        #[serde(default)]
        regex: bool,
        #[serde(rename = "caseOn", default)]
        case_on: bool,
        after: Option<u64>,
        #[serde(default)]
        backwards: bool,
    },
    #[serde(rename = "parseLognoteFilter")]
    ParseLognoteFilter {
        text: String,
    },
    #[serde(rename = "recentEntries")]
    RecentEntries {
        xml: String,
    },
    #[serde(rename = "importRecent")]
    ImportRecent {
        session: String,
        xml: String,
        #[serde(rename = "recordedPath")]
        recorded_path: String,
        #[serde(rename = "allowRelink", default)]
        allow_relink: bool,
    },
    #[serde(rename = "lineChunk")]
    LineChunk {
        session: String,
        id: u64,
        offset: u64,
        limit: usize,
    },
    #[serde(rename = "triggerAdd")]
    TriggerAdd {
        session: String,
        name: String,
        pattern: String,
        regex: bool,
        #[serde(rename = "caseOn", default)]
        case_on: bool,
        once: bool,
        action: String,
        script: Option<String>,
    },
    #[serde(rename = "triggerSet")]
    TriggerSet {
        session: String,
        id: u64,
        on: bool,
    },
    #[serde(rename = "triggerDelete")]
    TriggerDelete {
        session: String,
        id: u64,
    },
    Triggers {
        session: String,
    },
    #[serde(rename = "captureStart")]
    CaptureStart {
        session: String,
        #[serde(flatten)]
        config: serde_json::Map<String, Value>,
    },
    #[serde(rename = "captureStop")]
    CaptureStop {
        session: String,
    },
    #[serde(rename = "capturePause")]
    CapturePause {
        session: String,
    },
    #[serde(rename = "captureResume")]
    CaptureResume {
        session: String,
    },
    #[serde(rename = "captureStatus")]
    CaptureStatus {
        session: String,
    },
    Close {
        session: String,
    },
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Scope {
    Full,
    Filtered,
    WithBookmarks,
    Bookmarks,
}
impl From<Scope> for ReadScope {
    fn from(scope: Scope) -> Self {
        match scope {
            Scope::Full => Self::Full,
            Scope::Filtered => Self::Filtered,
            Scope::WithBookmarks => Self::FilteredWithBookmarks,
            Scope::Bookmarks => Self::Bookmarks,
        }
    }
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Content {
    Msg,
    Raw,
    Source,
}

struct Session {
    backend: Backend,
    request: u64,
    display_names: HashMap<SourceKey, String>,
    capture: Option<SourceHandle>,
}
impl Drop for Session {
    fn drop(&mut self) {
        // Stop while the backend can still acknowledge and seal the last batch.
        if let Some(handle) = self.capture.take() {
            handle.stop();
        }
        self.backend.close()
    }
}
impl Session {
    fn snapshot(&self) -> Result<Snapshot> {
        Ok(self.backend.current_snapshot()?)
    }
    fn revision(&self) -> Revision {
        self.backend.status().revision
    }
    fn next_request(&mut self) -> Result<u64> {
        self.request = self
            .request
            .checked_add(1)
            .ok_or("request counter overflow")?;
        Ok(self.request)
    }
    fn stats(&self) -> Value {
        let s = self.backend.status();
        json!({"ok":true,"session":s.revision.session.to_string(),"total":s.rows,"matched":s.matches})
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserFormat {
    name: Option<String>,
    delimiter: String,
    #[serde(default)]
    delimiter_regex: bool,
    columns: Vec<String>,
    pid_at: Option<usize>,
    level_at: Option<usize>,
    message_at: usize,
    #[serde(default)]
    levels: std::collections::BTreeMap<String, String>,
}
impl UserFormat {
    fn into_format(self) -> Result<CustomFormat> {
        let mut levels = std::collections::BTreeMap::new();
        for (key, val) in self.levels {
            let [level] = val.as_bytes() else {
                return Err("mapped level must be a single level letter".into());
            };
            levels.insert(key, *level);
        }
        Ok(CustomFormat {
            name: self.name.unwrap_or_else(|| "Custom".into()),
            delimiter: self.delimiter,
            delimiter_regex: self.delimiter_regex,
            columns: self.columns,
            pid_at: self.pid_at,
            level_at: self.level_at,
            message_at: self.message_at,
            levels,
        })
    }
}
fn parse_format(
    format: &str,
    config: serde_json::Map<String, Value>,
) -> Result<(NamedFormat, Option<CustomFormat>)> {
    let named = match format {
        "plain" => NamedFormat::plain(),
        "threadtime" => NamedFormat::threadtime(),
        "studio" => NamedFormat::android_studio(),
        "time" => NamedFormat::logcat_time(),
        "multi" => NamedFormat::new(
            FormatSpec::multi_separator(),
            ["Date", "Time", "PID", "TID", "Level", "Tag", "Log"],
        ),
        "custom" => {
            let custom =
                serde_json::from_value::<UserFormat>(Value::Object(config))?.into_format()?;
            return Ok((NamedFormat::plain(), Some(custom)));
        }
        _ => return Err("unknown input format".into()),
    };
    Ok((named, None))
}

fn parse_filter(rules: Vec<FilterRule>, level: String) -> Result<(ViewSpec, Vec<FieldRule>)> {
    if rules.len() > 256 {
        return Err("too many filter conditions".into());
    }
    let mut compiled = Vec::new();
    for r in rules.into_iter().filter(|r| r.on && !r.pattern.is_empty()) {
        let field = match r.field.as_str() {
            "msg" => ReadField::Message,
            "tag" => ReadField::Tag,
            "pid" => ReadField::Pid,
            "tid" => ReadField::Tid,
            "raw" => ReadField::Raw,
            _ => return Err("unknown filter field".into()),
        };
        compiled.push(FieldRule {
            field,
            pattern: r.pattern,
            regex: r.regex,
            case_sensitive: r.case_on,
            exclude: r.exclude,
        });
    }
    let min_level = match level.as_bytes() {
        [] => None,
        [x] if b"VDIWEF".contains(x) => Some(*x),
        _ => return Err("unknown log level".into()),
    };
    Ok((
        ViewSpec {
            min_level,
            ..Default::default()
        },
        compiled,
    ))
}

fn wire_rule(rule: &FieldRule) -> Value {
    let field = match rule.field {
        ReadField::Raw => "raw",
        ReadField::Message => "msg",
        ReadField::Tag => "tag",
        ReadField::Pid => "pid",
        ReadField::Tid => "tid",
    };
    json!({"field":field,"pattern":rule.pattern,"regex":rule.regex,"caseOn":rule.case_sensitive,
        "exclude":rule.exclude,"on":true})
}
fn wire_row(snap: &Snapshot, cols: &[String], row: DisplayRow) -> Result<Value> {
    if row.range.end - row.range.start > PAGE_BYTES as u64 {
        return Err("log line exceeds the desktop page byte limit".into());
    }
    let raw = snap.line_text(row.id)?;
    let complete = cols.len() == row.columns.len();
    let field = |index: usize| {
        complete
            .then(|| row.columns.get(index).map(String::as_str))
            .flatten()
    };
    let at = |key: &str| {
        cols.iter()
            .position(|s| s.eq_ignore_ascii_case(key))
            .and_then(field)
    };
    let pid = snap
        .settings()
        .format
        .spec
        .pid_at
        .and_then(field)
        .or_else(|| at("PID"))
        .unwrap_or_default();
    let level = snap
        .display_level(&row)
        .map(|l| char::from(l).to_string())
        .unwrap_or_default();
    let mut value = json!({"id":row.id.sequence,"time":at("Time").unwrap_or_default(),
        "pid":pid,"tid":at("TID").unwrap_or_default(),"lv":level,"tag":at("Tag").unwrap_or_default(),"process": row.process,
        "msg":field(snap.message_column()).unwrap_or(&raw),"bookmarked":row.bookmarked});
    // Move owned strings into the reply instead of cloning via to_value.
    value["raw"] = Value::String(raw);
    value["columns"] = Value::Array(row.columns.into_iter().map(Value::String).collect());
    Ok(value)
}
fn page(snap: &Snapshot, scope: Scope, start: u64, limit: usize, tail: bool) -> Result<Value> {
    if !(1..=PAGE_ROWS).contains(&limit) {
        return Err("page limit must be between 1 and 512".into());
    }
    let pane = snap.read_pane(scope.into())?;
    // A live source can append between the status poll and this read.
    // Resolve both ends of a tail request on the same immutable pane.
    let start = if tail {
        pane.len().saturating_sub(limit as u64)
    } else {
        start
    };
    let mut out = Vec::with_capacity(limit);
    // Reuse scratch storage, still accounting for every JSON escape on the wire.
    let mut scratch = Vec::new();
    let mut encoded_len = |value: &Value| -> serde_json::Result<usize> {
        scratch.clear();
        serde_json::to_writer(&mut scratch, value)?;
        Ok(scratch.len())
    };
    let mut bytes = 0;
    const PREFIX_BYTES: usize = 4096;
    let end = pane.len().min(start.saturating_add(limit as u64));
    let mut pos = start;
    while pos < end {
        let (id, length, bookmarked) = pane.row_info(pos)?;
        if length > PREFIX_BYTES as u64 {
            let (_, mut prefix) = snap.line_bytes(id, 0, PREFIX_BYTES)?;
            // Preserve invalid bytes inside the preview, but omit a character split
            // by our byte cutoff. lineChunk exposes the exact original range.
            let partial = prefix
                .utf8_chunks()
                .last()
                .map(|c| c.invalid())
                .unwrap_or(&[]);
            if std::str::from_utf8(partial).is_err_and(|e| e.error_len().is_none()) {
                prefix.truncate(prefix.len() - partial.len());
            }
            let text = String::from_utf8_lossy(&prefix);
            let value = json!({"id":id.sequence,"time":"","pid":"","tid":"","lv":"","tag":"","msg":text,"raw":text,
                "bookmarked":bookmarked,"truncated":true,"byteLength":length});
            let size = encoded_len(&value)?;
            if !out.is_empty() && bytes + size > PAGE_BYTES * 2 + 4096 {
                break;
            }
            bytes += size;
            out.push(value);
            pos += 1;
            continue;
        }
        let mut stop = pos + 1;
        while stop < end && pane.row_info(stop)?.1 <= PREFIX_BYTES as u64 {
            stop += 1
        }
        let PageResult::Page {
            columns,
            rows,
            next,
            ..
        } = pane.page(
            pos,
            PageLimits {
                rows: (stop - pos) as usize,
                bytes: PAGE_BYTES,
            },
        )?
        else {
            return Err("unexpected end of indexed page".into());
        };
        for row in rows {
            let val = wire_row(snap, &columns, row)?;
            let n = encoded_len(&val)?;
            if bytes + n > PAGE_BYTES * 2 + 4096 {
                break;
            }
            bytes += n;
            out.push(val);
            pos += 1
        }
        if pos < next || next < stop {
            break;
        }
    }
    let mut result = json!({"ok":true,"total":pane.len(),"start":start,"next":pos,
        "columnNames":snap.settings().format.columns});
    // The combined pane can include bookmarks outside the active filter.
    if matches!(scope, Scope::WithBookmarks) {
        result["matched"] = json!(snap.len(true));
    }
    result["rows"] = Value::Array(out);
    Ok(result)
}
fn export(
    snap: &Snapshot,
    scope: Scope,
    format: Content,
    source_key: Option<SourceKey>,
    path: &Path,
) -> Result<Value> {
    if source_key.is_some() && !matches!(format, Content::Source) {
        return Err("sourceKey is only available for original source exports".into());
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut target = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(target.as_file_mut());
        match format {
            Content::Source => {
                let keys = snap.sources();
                if !matches!(scope, Scope::Full) {
                    return Err("original source exports require full scope".into());
                }
                let key = match source_key {
                    Some(key) if keys.iter().any(|k| k.0 == key) => key,
                    None if keys.len() == 1 => keys[0].0,
                    _ => return Err("select an original source and generation".into()),
                };
                snap.export_to(Selection::Source(key), &mut writer)?;
            }
            Content::Msg | Content::Raw => snap.read_pane(scope.into())?.export_to(
                if matches!(format, Content::Msg) {
                    ReadContent::Message
                } else {
                    ReadContent::Raw
                },
                &mut writer,
            )?,
        }
        writer.flush()?;
    }
    let bytes = target.as_file().metadata()?.len();
    target.persist(path)?;
    Ok(json!({"ok":true,"bytes":bytes}))
}

fn find(
    snap: &Snapshot,
    scope: Scope,
    pattern: &str,
    regex: bool,
    case_on: bool,
    after: Option<u64>,
    backwards: bool,
) -> Result<Value> {
    if pattern.is_empty() {
        return Err("empty find expression".into());
    }
    let pane = snap.read_pane(scope.into())?;
    let cursor = after.map(|sequence| RowId {
        session: snap.revision().session,
        sequence,
    });
    if let Some(id) = pane.find_text_id(cursor, !backwards, pattern, regex, case_on)? {
        let offset = pane
            .rank_of(id)?
            .ok_or("find result left its own snapshot")?;
        return Ok(json!({"ok":true, "id":id.sequence,"offset":offset}));
    }
    Ok(json!({"ok":true,"id":null,"offset":null}))
}

#[derive(Default)]
struct Bridge {
    sessions: HashMap<String, Session>,
}
impl Bridge {
    fn session(&mut self, key: &str) -> Result<&mut Session> {
        self.sessions
            .get_mut(key)
            .ok_or_else(|| "unknown or closed session".into())
    }
    fn new_session(&mut self, open: Option<(Vec<PathBuf>, Vec<String>)>) -> Result<Value> {
        if self.sessions.len() >= 32 {
            return Err("too many open sessions".into());
        }
        let backend = Backend::new(Options {
            settings: Settings {
                format: NamedFormat::threadtime(),
                ..Default::default()
            },
            ..Default::default()
        })?;
        let mut s = Session {
            backend,
            request: 0,
            display_names: HashMap::new(),
            capture: None,
        };
        if let Some((paths, names)) = open {
            let revision = s
                .backend
                .start_reading_files(&paths, &names, None)?
                .wait()?;
            // Original SourceKeys are allocated in input order, excluding separators.
            for ((key, _), name) in s
                .backend
                .snapshot(revision)?
                .sources()
                .into_iter()
                .zip(names)
            {
                s.display_names.insert(key, name);
            }
        }
        let info = s.stats();
        self.sessions.insert(s.revision().session.to_string(), s);
        Ok(info)
    }
    fn run(&mut self, cmd: Command) -> Result<Value> {
        match cmd {
            Command::New => self.new_session(None),
            Command::Open { paths, names } => {
                if paths.is_empty() || paths.len() > 128 {
                    return Err("open needs 1–128 files".into());
                }
                let names = names.unwrap_or_else(|| {
                    paths
                        .iter()
                        .map(|p| {
                            p.file_name()
                                .unwrap_or(p.as_os_str())
                                .to_string_lossy()
                                .into_owned()
                        })
                        .collect()
                });
                self.new_session(Some((paths, names)))
            }
            Command::SetProcesses {
                session,
                source_key,
                processes,
            } => {
                let mut table = HashMap::with_capacity(processes.len());
                for (pid, name) in processes {
                    let number = pid.parse::<u32>().map_err(|_| "invalid process ID")?;
                    if number.to_string() != pid {
                        return Err("expected canonical decimal process ID".into());
                    }
                    table.insert(number, name);
                }
                let sess = self.session(&session)?;
                let request = sess.next_request()?;
                sess.backend
                    .set_processes(sess.revision().session, request, source_key, table)?;
                Ok(sess.stats())
            }
            Command::Sources { session } => {
                let sess = self.session(&session)?;
                let sources = sess.snapshot()?.sources().into_iter().map(|(key, name)| {
                    json!({"key":key,"name":sess.display_names.get(&key).unwrap_or(&name)})
                }).collect::<Vec<_>>();
                Ok(json!({"ok":true,"sources":sources}))
            }
            Command::Filter {
                session,
                rules,
                level,
            } => {
                let (view, rules) = parse_filter(rules, level)?;
                let sess = self.session(&session)?;
                let req = sess.next_request()?;
                sess.backend
                    .set_read_filter(sess.revision().session, req, view, rules)?;
                Ok(sess.stats())
            }
            Command::PreviewFilter {
                session,
                rules,
                level,
                limit,
            } => {
                let limit = limit.unwrap_or(4);
                if !(1..=20).contains(&limit) {
                    return Err("preview limit must be between 1 and 20".into());
                }
                let (view, rules) = parse_filter(rules, level)?;
                let snap = self
                    .session(&session)?
                    .snapshot()?
                    .preview_read_filter(view, &rules)?;
                let mut result = page(&snap, Scope::Filtered, 0, limit, false)?;
                result["matched"] = json!(snap.len(true));
                Ok(result)
            }
            Command::Page {
                session,
                scope,
                start,
                limit,
                tail,
            } => page(
                &self.session(&session)?.snapshot()?,
                scope,
                start,
                limit,
                tail,
            ),
            Command::Export {
                session,
                scope,
                format,
                source_key,
                path,
            } => export(
                &self.session(&session)?.snapshot()?,
                scope,
                format,
                source_key,
                &path,
            ),
            Command::PreviewFormat {
                session,
                format,
                config,
                limit,
            } => {
                let limit = limit.unwrap_or(5);
                if !(1..=20).contains(&limit) {
                    return Err("preview limit must be between 1 and 20".into());
                }
                let snap = self.session(&session)?.snapshot()?;
                let (named, custom) = parse_format(&format, config)?;
                match snap.preview_format(
                    named,
                    custom,
                    PageLimits {
                        rows: limit,
                        bytes: PAGE_BYTES,
                    },
                )? {
                    PageResult::Page { columns, rows, .. } => {
                        let rows = rows
                            .into_iter()
                            .map(|r| json!({"id":r.id.sequence,"columns":r.columns}))
                            .collect::<Vec<_>>();
                        Ok(json!({"ok":true,"columns":columns,"rows":rows}))
                    }
                    PageResult::End { .. } => Ok(json!({"ok":true,"columns":[],"rows":[]})),
                    PageResult::Pending { .. } => Err("source is still indexing".into()),
                }
            }
            Command::Format {
                session,
                format,
                config,
            } => {
                let (named, custom) = parse_format(&format, config)?;
                let sess = self.session(&session)?;
                let req = sess.next_request()?;
                if let Some(custom) = custom {
                    sess.backend
                        .set_custom_format(sess.revision().session, req, custom)?;
                } else {
                    sess.backend
                        .set_format(sess.revision().session, req, named)?;
                }
                Ok(sess.stats())
            }
            Command::Bookmark {
                session,
                id,
                ids,
                on,
            } => {
                let sess = self.session(&session)?;
                let session = sess.revision().session;
                match (id, ids) {
                    (Some(sequence), None) => {
                        sess.backend.set_bookmark(RowId { session, sequence }, on)?
                    }
                    (None, Some(mut ids)) => {
                        ids.sort_unstable();
                        sess.backend.set_bookmarks(session, &ids, on)?
                    }
                    _ => return Err("supply exactly one of id or ids".into()),
                };
                Ok(sess.stats())
            }
            Command::Find {
                session,
                scope,
                pattern,
                regex,
                case_on,
                after,
                backwards,
            } => find(
                &self.session(&session)?.snapshot()?,
                scope,
                &pattern,
                regex,
                case_on,
                after,
                backwards,
            ),
            Command::ParseLognoteFilter { text } => {
                let (rules, colors) =
                    logbat_session::backend::parse_lognote_filter(&text, ReadField::Message);
                let rules = rules.iter().map(wire_rule).collect::<Vec<_>>();
                let colors = colors
                    .into_iter()
                    .map(|(index, pattern)| json!({"index":index,"pattern":pattern}))
                    .collect::<Vec<_>>();
                Ok(json!({"ok":true,"rules":rules,"colors":colors}))
            }
            Command::RecentEntries { xml } => {
                let entries = logbat_session::backend::lognote_recent_entries(&xml)?;
                Ok(json!({"ok":true,"entries":entries}))
            }
            Command::ImportRecent {
                session,
                xml,
                recorded_path,
                allow_relink,
            } => {
                let sess = self.session(&session)?;
                let req = sess.next_request()?;
                let report = sess.backend.import_lognote_recent(
                    sess.revision(),
                    req,
                    &xml,
                    &recorded_path,
                    allow_relink,
                )?;
                let snapshot = sess.backend.snapshot(report.revision)?;
                let bookmarks = snapshot
                    .bookmarks()?
                    .into_iter()
                    .map(|r| r.sequence)
                    .collect::<Vec<_>>();
                let rules = snapshot
                    .field_rules()
                    .iter()
                    .map(wire_rule)
                    .collect::<Vec<_>>();
                let settings = snapshot.settings();
                Ok(
                    json!({"ok":true,"total":snapshot.len(false),"matched":snapshot.len(true),"loaded":bookmarks.len(),
                    "bookmarks":bookmarks,"rules":rules,"level":settings.view.min_level.map(char::from).map(|c|c.to_string()).unwrap_or_default(),
                    "search":settings.find.text,"searchCaseOn":!settings.find.case_insensitive,"omitted":report.omitted,"unresolved":report.unresolved}),
                )
            }
            Command::LineChunk {
                session,
                id,
                offset,
                limit,
            } => {
                let snap = self.session(&session)?.snapshot()?;
                let (length, bytes) = snap.line_bytes(
                    RowId {
                        session: snap.revision().session,
                        sequence: id,
                    },
                    offset,
                    limit,
                )?;
                let mut hex = String::with_capacity(bytes.len() * 2);
                for b in &bytes {
                    write!(hex, "{b:02x}")?
                }
                Ok(
                    json!({"ok":true,"byteLength":length,"next":offset+bytes.len() as u64,"hex":hex}),
                )
            }
            Command::TriggerAdd {
                session,
                name,
                pattern,
                regex,
                case_on,
                once,
                action,
                script,
            } => {
                let sess = self.session(&session)?;
                let action = match action.as_str() {
                    "record" => Action::Record,
                    "shell" => Action::Shell(
                        script
                            .filter(|s| !s.trim().is_empty())
                            .ok_or("missing trigger command")?,
                    ),
                    _ => return Err("unknown trigger action".into()),
                };
                let id = sess.backend.add_trigger(
                    sess.revision().session,
                    &name,
                    &pattern,
                    action,
                    TriggerMode {
                        regex,
                        case_sensitive: case_on,
                        once,
                    },
                )?;
                Ok(json!({"ok":true,"id":id}))
            }
            Command::TriggerSet { session, id, on } => {
                let sess = self.session(&session)?;
                sess.backend.enable_rule(sess.revision().session, id, on)?;
                Ok(json!({"ok":true}))
            }
            Command::TriggerDelete { session, id } => {
                let sess = self.session(&session)?;
                sess.backend.delete_rule(sess.revision().session, id)?;
                Ok(json!({"ok":true}))
            }
            Command::Triggers { session } => {
                let sess = self.session(&session)?;
                let rules = sess.backend.rules(sess.revision().session)?.into_iter().map(|rule| {
                    let mode = rule.mode.unwrap_or(TriggerMode {
                        regex: false, case_sensitive: true, once: false,
                    });
                    let (action, script) = match rule.action {
                        Action::Record => ("record", None),
                        Action::Shell(script) => ("shell", Some(script)),
                    };
                    json!({
                        "id": rule.id, "name": rule.name, "pattern": rule.pattern, "regex": mode.regex,
                        "caseOn": mode.case_sensitive, "once": mode.once, "on": rule.enabled,
                        "action": action, "script": script
                    })
                }).collect::<Vec<_>>();
                let (count, history) = sess.backend.latest_jobs(200);
                let jobs = history.into_iter().map(|job| {
                    let (state, error) = match job.state {
                        JobState::Queued => ("queued", None),
                        JobState::Running => ("running", None),
                        JobState::Completed(_) => ("completed", None),
                        JobState::Failed(error) => ("failed", Some(error)),
                    };
                    json!({"id":job.rule,"row":job.row.sequence,"version":job.rule_version,"state":state,"error":error})
                }).collect::<Vec<_>>();
                Ok(json!({"ok":true,"rules":rules,"jobs":jobs,"jobCount":count}))
            }
            Command::CaptureStart { session, config } => {
                let sess = self.session(&session)?;
                if sess
                    .capture
                    .as_ref()
                    .is_some_and(|previous| !previous.can_restart())
                {
                    return Err("previous capture is active or has unresolved writes".into());
                }
                let handle =
                    capture::start(&sess.backend, &Value::Object(config), sess.capture.as_ref())?;
                let result = capture::status(&handle, false);
                sess.capture = Some(handle);
                Ok(result)
            }
            Command::CapturePause { ref session } | Command::CaptureResume { ref session } => {
                let sess = self.session(session)?;
                let handle = sess
                    .capture
                    .as_ref()
                    .ok_or("session has no capture source")?;
                if matches!(cmd, Command::CapturePause { .. }) {
                    if !matches!(
                        handle.status().state,
                        SourceState::Running | SourceState::Paused
                    ) {
                        return Err("capture is not running".into());
                    }
                    handle.pause();
                } else {
                    handle.resume();
                }
                Ok(capture::status(handle, false))
            }
            Command::CaptureStatus { ref session } | Command::CaptureStop { ref session } => {
                let sess = self.session(session)?;
                let handle = sess
                    .capture
                    .as_ref()
                    .ok_or("session has no capture source")?;
                let mut result =
                    capture::status(handle, matches!(cmd, Command::CaptureStop { .. }));
                let stats = sess.backend.status();
                result["total"] = json!(stats.rows);
                result["matched"] = json!(stats.matches);
                Ok(result)
            }
            Command::Close { session } => {
                if let Some(handle) = self.session(&session)?.capture.as_ref() {
                    let status = handle.stop_and_drain();
                    if !handle.can_restart() {
                        return Err(format!(
                            "capture not safely closed: {:?}, {} pending bytes",
                            status.state, status.pending_bytes
                        )
                        .into());
                    }
                }
                self.sessions
                    .remove(&session)
                    .ok_or("unknown or closed session")?;
                Ok(json!({"ok":true}))
            }
        }
    }
}

fn main() -> io::Result<()> {
    let mut bridge = Bridge::default();
    let mut reader = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut frame = Vec::new();
    loop {
        frame.clear();
        let mut capped = io::Read::take(&mut reader, (MESSAGE_BYTES + 1) as u64);
        if capped.read_until(b'\n', &mut frame)? == 0 {
            return Ok(());
        }
        let result = if frame.len() > MESSAGE_BYTES {
            if frame.last() != Some(&b'\n') {
                reader.skip_until(b'\n')?;
            }
            Err("request is too large".into())
        } else {
            serde_json::from_slice(&frame)
                .map_err(Into::into)
                .and_then(|cmd| bridge.run(cmd))
        };
        let response = result.unwrap_or_else(|e| json!({"ok":false,"error":e.to_string()}));
        serde_json::to_writer(&mut output, &response)?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
}
