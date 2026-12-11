use super::index::Record;
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum Bookmark {
    Source {
        lineage: String,
        archive: Option<ArchiveRef>,
        source: SourceKey,
        #[serde(with = "types::decimal")]
        start: u64,
        #[serde(with = "types::decimal")]
        end: u64,
        sha256: String,
        sealed: bool,
    },
    Legacy {
        #[serde(with = "types::decimal")]
        rank: u64,
    },
}
#[derive(Clone, Copy, Debug)]
pub enum LegacyFormat {
    Auto,
    Keyed,
    Positional,
}
#[derive(Clone, Debug)]
pub struct LoadReport {
    pub revision: Revision,
    pub unresolved: Vec<Bookmark>,
    pub legacy: bool,
    pub omitted: Vec<&'static str>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceView {
    source: SourceKey,
    name: String,
    processes: BTreeMap<u32, String>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ViewDoc {
    #[serde(skip)]
    _allocation: Option<storage::Charge>,
    kind: String,
    version: u32,
    lineage: String,
    pub archive: Option<ArchiveRef>,
    settings: Settings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_format: Option<CustomFormat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    field_rules: Vec<FieldRule>,
    sources: Vec<SourceView>,
    bookmarks: Vec<Bookmark>,
}
fn line_hash(v: &Version, r: Record) -> Result<String> {
    let mut hash = Sha256::new();
    v.source(r.source)?.raw.visit(r.start, r.end, |b| {
        hash.update(b);
        Ok(())
    })?;
    Ok(format!("{:x}", hash.finalize()))
}
impl ViewDoc {
    pub fn from_version(v: &Version, archive: Option<ArchiveRef>) -> Result<Self> {
        let mut allocation = v.pool.reserve(storage::Class::Working, 0)?;
        for source in v.sources.values() {
            let bytes = source
                .processes
                .iter()
                .map(|(_, name)| size_of::<(u32, String)>() + name.len() + 32)
                .sum::<usize>();
            allocation.grow((bytes + source.name.len() + size_of::<SourceView>()) as u64)?;
        }
        allocation.grow((v.unresolved.len() * (size_of::<Bookmark>() + 160)) as u64)?;
        let mut bookmarks = v.unresolved.as_ref().clone();
        v.rows.visit_pages(|_, p| {
            p.visit(&p.marks, |_, r| {
                allocation.grow((size_of::<Bookmark>() + 160) as u64)?;
                bookmarks.push(Bookmark::Source {
                    lineage: v.lineage.clone(),
                    archive: archive.clone(),
                    source: r.source,
                    start: r.start,
                    end: r.end,
                    sha256: line_hash(v, r)?,
                    sealed: r.sealed,
                });
                Ok(())
            })
        })?;
        Ok(Self {
            _allocation: Some(allocation),
            kind: "logbat-view".into(),
            version: 1,
            lineage: v.lineage.clone(),
            archive,
            settings: v.plan.settings.clone(),
            custom_format: v.plan.custom.as_deref().cloned(),
            field_rules: v.plan.rules.clone(),
            sources: v
                .sources
                .iter()
                .map(|(&source, s)| SourceView {
                    source,
                    name: s.name.to_string(),
                    processes: s.processes.iter().map(|(k, v)| (*k, v.clone())).collect(),
                })
                .collect(),
            bookmarks,
        })
    }
    pub fn check_archive(&self, v: &Version) -> Result<()> {
        let keys: std::collections::BTreeSet<_> = self.sources.iter().map(|s| s.source).collect();
        if self.archive != v.archive
            || self.lineage != v.lineage
            || self.sources.len() != v.sources.len()
            || !keys.iter().eq(v.sources.keys())
        {
            return Err(Error::Corrupt(
                "view refers to a different source set or archive version".into(),
            ));
        }
        Ok(())
    }
    pub fn apply(self, v: &mut Version, allow_ranks: bool) -> Result<()> {
        if self.kind != "logbat-view" || self.version != 1 {
            return Err(Error::invalid("unknown view format or version"));
        }
        let plan = Plan::with_schema(
            self.settings,
            &self.field_rules,
            self.custom_format.map(Arc::new),
            &v.pool,
        )?;
        let same = self.lineage == v.lineage && self.archive == v.archive;
        if same {
            let mut seen = std::collections::BTreeSet::new();
            for entry in self.sources {
                if !seen.insert(entry.source) {
                    return Err(Error::invalid("duplicate source in view"));
                }
                if let Some(s) = v.sources.edit(&v.pool, 0)?.get_mut(&entry.source) {
                    s.set_processes(Arc::new(entry.processes.into_iter().collect()), &v.pool)?;
                }
            }
        }
        v.plan = plan;
        let old = v.rows.clone();
        old.visit_pages(|n, p| {
            if p.marks.indices().next().is_some() {
                let mut page = p.clone();
                page.marks = Default::default();
                v.rows.set_page(n, page, &v.pool)?;
            }
            Ok(())
        })?;
        v.unresolved = Default::default();
        for mark in self.bookmarks {
            let found = match &mark {
                Bookmark::Legacy { rank } if allow_ranks => v.rows.id_at(*rank, false),
                Bookmark::Source {
                    lineage,
                    archive,
                    source,
                    start,
                    end,
                    sha256,
                    sealed,
                } => {
                    if *end < *start
                        || sha256.len() != 64
                        || !sha256.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        return Err(Error::invalid("invalid bookmark range or digest"));
                    }
                    if same
                        && lineage == &v.lineage
                        && archive == &v.archive
                        && (*sealed || archive.is_some())
                    {
                        let id = match v.sources.get(source) {
                            Some(s) => s.offsets.locate(*start, &v.rows)?,
                            None => None,
                        };
                        if let Some(id) = id {
                            let r = v.rows.at(id)?.unwrap();
                            if r.source == *source
                                && r.start == *start
                                && r.end == *end
                                && line_hash(v, r)? == *sha256
                            {
                                Some(id)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(id) = found {
                v.mark(id, true)?;
            } else {
                Arc::make_mut(&mut v.unresolved).push(mark);
            }
        }
        v.rebuild(None, || Ok(()))
    }
}
pub(super) fn json_err(e: serde_json::Error) -> Error {
    if e.is_io() {
        Error::io("<JSON>", std::io::Error::from(e))
    } else {
        Error::Invalid(e.to_string())
    }
}
fn legacy(text: &str, format: LegacyFormat) -> Result<(ViewSpec, Vec<u64>, LegacyFormat)> {
    fn flag(s: &str) -> Result<bool> {
        match s {
            "0" => Ok(false),
            "1" => Ok(true),
            _ => Err(Error::invalid("invalid legacy flag")),
        }
    }
    fn number(s: &str) -> Result<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::invalid("invalid legacy number"));
        }
        s.parse().map_err(|_| Error::Overflow)
    }
    let lines: Vec<_> = text.lines().collect();
    let positional = || {
        if lines.len() != 5 {
            return Err(Error::invalid("expected five positional view lines"));
        }
        let level = match lines[3] {
            "" => None,
            s => Some(
                *b"VDIWEF"
                    .get(
                        number(s)?
                            .checked_sub(1)
                            .ok_or_else(|| Error::invalid("invalid level"))?
                            as usize,
                    )
                    .ok_or_else(|| Error::invalid("invalid level"))?,
            ),
        };
        let mut marks = Vec::new();
        let nums = lines[4].strip_suffix(',').unwrap_or(lines[4]);
        if !nums.is_empty() {
            for n in nums.split(',') {
                marks.push(number(n)?);
            }
        }
        Ok((
            ViewSpec {
                show: lines[0].into(),
                hide: lines[1].into(),
                case_insensitive: flag(lines[2])?,
                min_level: level,
                ..ViewSpec::default()
            },
            marks,
        ))
    };
    let keyed = || {
        let mut spec = ViewSpec::default();
        let mut marks = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for line in &lines {
            let (key, value) = line.split_once(' ').unwrap_or((line, ""));
            if ["show", "hide", "case", "level"].contains(&key) && !seen.insert(key) {
                return Err(Error::invalid("duplicate legacy key"));
            }
            match key {
                "show" | "hide" if !line.contains(' ') => {
                    return Err(Error::invalid("missing legacy value"))
                }
                "show" => spec.show = value.into(),
                "hide" => spec.hide = value.into(),
                "case" => spec.case_insensitive = flag(value)?,
                "level" => {
                    spec.min_level = match value.as_bytes() {
                        [] => None,
                        [b] if logbat_view::rank(*b).is_some() => Some(*b),
                        _ => return Err(Error::invalid("invalid legacy level")),
                    }
                }
                "package" => spec.packages.push(value.into()),
                "bookmark" => marks.push(number(value)?),
                "column" => {
                    let (i, t) = value
                        .split_once(' ')
                        .ok_or_else(|| Error::invalid("missing legacy column"))?;
                    spec.columns.push((
                        usize::try_from(number(i)?).map_err(|_| Error::Overflow)?,
                        t.into(),
                    ));
                }
                _ => return Err(Error::invalid("unknown legacy key")),
            }
        }
        if seen.len() != 4 {
            return Err(Error::invalid("legacy view lacks required settings"));
        }
        Ok((spec, marks))
    };
    match format {
        LegacyFormat::Keyed => keyed().map(|(v, m)| (v, m, format)),
        LegacyFormat::Positional => positional().map(|(v, m)| (v, m, format)),
        LegacyFormat::Auto => match (keyed(), positional()) {
            (Ok(_), Ok(_)) => Err(Error::invalid("ambiguous legacy view format")),
            (Ok((v, m)), Err(_)) => Ok((v, m, LegacyFormat::Keyed)),
            (Err(_), Ok((v, m))) => Ok((v, m, LegacyFormat::Positional)),
            (Err(e), Err(_)) => Err(e),
        },
    }
}
impl Backend {
    pub fn save_view(&self, r: Revision, path: impl AsRef<Path>) -> Result<()> {
        let s = self.snapshot(r)?;
        let archive = self
            .shared()
            .lock()
            .last_saved
            .as_ref()
            .filter(|(rev, _)| *rev == r)
            .map(|(_, a)| a.clone())
            .or_else(|| s.version.archive.clone());
        let view = ViewDoc::from_version(&s.version, archive)?;
        open::atomic_file(path.as_ref(), |f| {
            serde_json::to_writer(f, &view).map_err(json_err)
        })
    }
    pub fn load_view(&self, id: u64, request: u64, path: impl AsRef<Path>) -> Result<LoadReport> {
        self.import_view(id, request, path, LegacyFormat::Auto, false)
    }
    pub fn import_view(
        &self,
        id: u64,
        request: u64,
        path: impl AsRef<Path>,
        format: LegacyFormat,
        migrate_ranks: bool,
    ) -> Result<LoadReport> {
        let path = path.as_ref();
        let bytes = read_bounded(path, &self.shared().pool)?;
        let text =
            std::str::from_utf8(&bytes.0).map_err(|_| Error::invalid("view must be UTF-8"))?;
        self.shared().edit(id, |v, _, _| {
            for kind in 0..4 {
                request_check(v, (kind, None), request)?;
            }
            let is_legacy =
                !text.trim_start().starts_with('{') || !matches!(format, LegacyFormat::Auto);
            let mut omitted = Vec::new();
            let doc = if is_legacy {
                let (view, marks, kind) = legacy(text, format)?;
                omitted.extend([
                    "format",
                    "find",
                    "bookmarks_only",
                    "source identities",
                    "processes",
                ]);
                if matches!(kind, LegacyFormat::Positional) {
                    omitted.extend(["columns", "packages"]);
                }
                let mut settings = v.plan.settings.clone();
                settings.view = view;
                ViewDoc {
                    _allocation: None,
                    kind: "logbat-view".into(),
                    version: 1,
                    lineage: v.lineage.clone(),
                    archive: v.archive.clone(),
                    settings,
                    custom_format: v.plan.custom.as_deref().cloned(),
                    field_rules: Vec::new(),
                    sources: vec![],
                    bookmarks: marks
                        .into_iter()
                        .map(|rank| Bookmark::Legacy { rank })
                        .collect(),
                }
            } else {
                serde_json::from_str(text).map_err(json_err)?
            };
            let origin = v.archive.clone();
            let saved = self.shared().lock().last_saved.clone();
            if let Some((r, archive)) = saved {
                if r == v.rev && doc.archive.as_ref() == Some(&archive) {
                    v.archive = Some(archive);
                }
            }
            if doc.lineage == v.lineage && doc.archive == v.archive {
                for entry in &doc.sources {
                    if v.sources.contains_key(&entry.source) {
                        request_check(v, (4, Some(entry.source)), request)?;
                    }
                }
            }
            doc.apply(v, migrate_ranks)?;
            v.archive = origin;
            v.rev.view += 1;
            Ok((
                LoadReport {
                    revision: v.rev,
                    unresolved: v.unresolved.as_ref().clone(),
                    legacy: is_legacy,
                    omitted,
                },
                true,
            ))
        })
    }
    pub fn save_preset_file(&self, r: Revision, path: impl AsRef<Path>) -> Result<()> {
        let v = self.shared().read(r)?;
        open::atomic_file(path.as_ref(), |f| {
            serde_json::to_writer(
                f,
                &Preset {
                    kind: "logbat-preset".into(),
                    version: 1,
                    view: v.plan.settings.view.clone(),
                    field_rules: v.plan.rules.clone(),
                },
            )
            .map_err(json_err)
        })
    }
    pub fn load_preset_file(
        &self,
        id: u64,
        request: u64,
        path: impl AsRef<Path>,
    ) -> Result<Revision> {
        let bytes = read_bounded(path.as_ref(), &self.shared().pool)?;
        let p: Preset = serde_json::from_slice(&bytes.0).map_err(json_err)?;
        if p.kind != "logbat-preset" || p.version != 1 {
            return Err(Error::invalid("unknown preset format or version"));
        }
        self.set_read_filter(id, request, p.view, p.field_rules)
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preset {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    field_rules: Vec<FieldRule>,
    kind: String,
    version: u32,
    view: ViewSpec,
}
pub(super) fn read_bounded(path: &Path, pool: &Arc<Pool>) -> Result<(Vec<u8>, storage::Charge)> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|e| Error::io(path, e))?;
    let len = f.metadata().map_err(|e| Error::io(path, e))?.len();
    let charge = pool.reserve(
        storage::Class::Working,
        len.checked_add(1).ok_or(Error::Overflow)?,
    )?;
    let mut bytes = Vec::with_capacity(usize::try_from(len).map_err(|_| Error::Overflow)?);
    f.take(len + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Error::io(path, e))?;
    if bytes.len() as u64 != len {
        return Err(Error::SourceChanged {
            path: path.into(),
            offset: len,
        });
    }
    Ok((bytes, charge))
}
