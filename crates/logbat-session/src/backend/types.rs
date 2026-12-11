use super::storage::{Limits, Storage};
use logbat_format::{FormatSpec, Split};
use logbat_view::ViewSpec;
use serde::{Deserialize, Serialize};
use std::{
    fmt, io,
    ops::Range,
    path::{Path, PathBuf},
    time::Duration,
};

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(String),
    Stale,
    Closed,
    Cancelled,
    Overflow,
    Busy,
    Io {
        path: PathBuf,
        reason: String,
    },
    SourceChanged {
        path: PathBuf,
        offset: u64,
    },
    Limit {
        resource: &'static str,
        required: u64,
        limit: u64,
    },
    LineLimit {
        source: SourceKey,
        start: u64,
        end: u64,
        limit: u64,
    },
    PageLimit {
        row: RowId,
        limit: usize,
    },
    MissingRange {
        start: u64,
        end: u64,
    },
    Sequence {
        source: SourceKey,
        expected: u64,
        cursor: u64,
    },
    Ended(SourceKey),
    Conflict,
    Corrupt(String),
    Published {
        version: ArchiveRef,
        detail: String,
    },
}
impl Error {
    pub(super) fn invalid(s: impl Into<String>) -> Self {
        Self::Invalid(s.into())
    }
    pub(super) fn io(p: impl AsRef<Path>, e: io::Error) -> Self {
        Self::Io {
            path: p.as_ref().to_owned(),
            reason: e.to_string(),
        }
    }
    pub(super) fn limit(resource: &'static str, required: u64, limit: u64) -> Self {
        Self::Limit {
            resource,
            required,
            limit,
        }
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

pub(super) mod decimal {
    use serde::{de::Error, Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(n: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(n)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let s = String::deserialize(d)?;
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(D::Error::custom("expected unsigned decimal string"));
        }
        s.parse().map_err(D::Error::custom)
    }
}
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceKey {
    #[serde(with = "decimal")]
    pub id: u64,
    #[serde(with = "decimal")]
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowId {
    pub session: u64,
    pub sequence: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Revision {
    pub session: u64,
    pub data: u64,
    pub view: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveRef {
    pub id: String,
    #[serde(with = "decimal")]
    pub version: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NamedFormat {
    pub spec: FormatSpec,
    pub columns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_separators: Option<Vec<String>>,
}
impl NamedFormat {
    pub fn new(spec: FormatSpec, columns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            spec,
            columns: columns.into_iter().map(Into::into).collect(),
            legacy_separators: None,
        }
    }
    pub fn plain() -> Self {
        Self::new(FormatSpec::plain(), ["Log"])
    }
    pub fn threadtime() -> Self {
        Self::new(
            FormatSpec::threadtime(),
            ["Date", "Time", "PID", "TID", "Level", "Tag", "Log"],
        )
    }
    pub fn android_studio() -> Self {
        Self::new(
            FormatSpec::android_studio(),
            ["Date", "Time", "PID", "Tag", "Package", "Level", "Log"],
        )
    }
    pub fn logcat_time() -> Self {
        Self::new(
            FormatSpec::logcat_time(),
            ["Date", "Time", "Level", "Tag", "PID", "Log"],
        )
    }
    pub(super) fn validate(&self) -> Result<()> {
        if self
            .legacy_separators
            .as_ref()
            .is_some_and(|s| s.iter().any(String::is_empty))
        {
            return Err(Error::invalid("empty literal separator"));
        }
        let n = match &self.spec.split {
            Split::Plain => 1,
            Split::Regex { columns, .. } => *columns,
            Split::Steps { patterns } => patterns.len() + 1,
        };
        if n == 0
            || n != self.columns.len()
            || self.columns.iter().any(|s| s.is_empty())
            || [self.spec.level_at, self.spec.pid_at]
                .into_iter()
                .flatten()
                .any(|i| i >= n)
        {
            return Err(Error::invalid(
                "format column names or field positions do not match the split rules",
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Find {
    pub text: String,
    pub case_insensitive: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub format: NamedFormat,
    pub view: ViewSpec,
    pub find: Find,
    pub bookmarks_only: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            format: NamedFormat::plain(),
            view: ViewSpec::default(),
            find: Find::default(),
            bookmarks_only: false,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Options {
    pub storage: Storage,
    pub limits: Limits,
    pub settings: Settings,
    pub scrollback: Option<u64>,
    pub split_dir: Option<PathBuf>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            storage: Storage::Auto(std::env::temp_dir()),
            limits: Limits::default(),
            settings: Settings::default(),
            scrollback: None,
            split_dir: None,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct PageLimits {
    pub rows: usize,
    pub bytes: usize,
}
impl Default for PageLimits {
    fn default() -> Self {
        Self {
            rows: 200,
            bytes: 1 << 20,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayRow {
    pub id: RowId,
    pub source: SourceKey,
    pub range: Range<u64>,
    pub terminator_len: u8,
    pub sealed: bool,
    pub bookmarked: bool,
    pub columns: Vec<String>,
    pub process: Option<String>,
    pub raw_hits: Vec<Range<usize>>,
    /// One list per column. Endpoints are byte offsets in its displayed UTF-8 string.
    pub highlights: Vec<Vec<Range<usize>>>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageResult {
    Page {
        revision: Revision,
        columns: Vec<String>,
        rows: Vec<DisplayRow>,
        next: u64,
    },
    End {
        revision: Revision,
    },
    Pending {
        revision: Revision,
        progress: Progress,
        notification: u64,
    },
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub read: u64,
    pub total: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    Removed,
    Filtered { raw: u64 },
    Visible { raw: u64, position: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    All,
    Filtered,
    Source(SourceKey),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskState {
    Idle,
    Opening(Progress),
    Ready,
    Failed(Error),
    Cancelled,
    Closed,
}
#[derive(Clone, Debug)]
pub struct Status {
    pub revision: Revision,
    pub notification: u64,
    pub rows: u64,
    pub matches: u64,
    pub task: TaskState,
    pub longest_input_pause: Duration,
}
#[derive(Clone, Debug)]
pub enum Change {
    Changed(Status),
    Timeout,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ack {
    pub source: SourceKey,
    pub seq: u64,
}
#[derive(Clone, Copy, Debug)]
pub enum Batch<'a> {
    Data { offset: u64, bytes: &'a [u8] },
    Finish,
}
