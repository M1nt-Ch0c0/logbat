//! Import the Java Properties XML produced by LogNote 1.2. The document can
//! describe multiple files; applying a record always targets one open source.
use super::*;
use roxmltree::{Document, ParsingOptions};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const MAX_XML: usize = 4 << 20;
const JAVA_DOCTYPE: &str =
    r#"<!DOCTYPE properties SYSTEM "http://java.sun.com/dtd/properties.dtd">"#;

#[derive(Clone, Debug, serde::Serialize)]
pub struct RecentEntry {
    pub path: String,
    pub show: String,
    pub show_enabled: bool,
    pub bookmarks: Vec<u64>,
    pub search: String,
    pub search_match_case: bool,
    pub highlight: String,
    pub highlight_enabled: bool,
    pub token_filters: BTreeMap<String, String>,
    pub token_enabled: BTreeMap<String, bool>,
}

pub fn lognote_recent_entries(xml: &str) -> Result<Vec<RecentEntry>> {
    if xml.len() > MAX_XML {
        return Err(Error::limit(
            "LogNote recent XML bytes",
            xml.len() as u64,
            MAX_XML as u64,
        ));
    }
    // Remove only the fixed Java declaration. Any remaining DTD, including an
    // internal subset or a different URI, is rejected; nothing is fetched.
    let xml = xml.replacen(JAVA_DOCTYPE, "", 1);
    let doc = Document::parse_with_options(
        &xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 65536,
        },
    )
    .map_err(|e| Error::invalid(e.to_string()))?;
    let root = doc.root_element();
    if !root.has_tag_name("properties") {
        return Err(Error::invalid("expected LogNote Java properties"));
    }
    let mut map = BTreeMap::new();
    for item in root.children().filter(|n| n.is_element()) {
        if item.has_tag_name("comment") {
            continue;
        }
        if !item.has_tag_name("entry") || item.children().any(|n| n.is_element()) {
            return Err(Error::invalid("invalid Java properties entry"));
        }
        let key = item
            .attribute("key")
            .ok_or_else(|| Error::invalid("missing Java properties key"))?;
        let value = item
            .children()
            .filter(|n| n.is_text())
            .filter_map(|n| n.text())
            .collect::<String>();
        if map.insert(key, value).is_some() {
            return Err(Error::invalid("duplicate Java properties key"));
        }
    }
    if map.get("RECENT_VERSION").map(String::as_str) != Some("1") {
        return Err(Error::invalid("unknown LogNote recent-file version"));
    }
    let mut entries = Vec::new();
    let mut paths = BTreeSet::new();
    for i in 0..30 {
        let get = |suffix: &str| {
            map.get(format!("{i}_{suffix}").as_str())
                .map(String::as_str)
                .unwrap_or("")
        };
        let path = get("PATH");
        if path.is_empty() {
            continue;
        }
        if !paths.insert(path) {
            return Err(Error::invalid("duplicate recent-file path"));
        }
        let marks = get("BOOKMARKS")
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                s.trim()
                    .parse::<u64>()
                    .map_err(|_| Error::invalid("invalid recent-file bookmark"))
            })
            .collect::<Result<BTreeSet<_>>>()?;
        let prefix = format!("{i}_TOKEN_FILTER_");
        let token_filters = map
            .iter()
            .filter_map(|(k, v)| {
                k.strip_prefix(&prefix)
                    .map(|name| (name.to_owned(), v.clone()))
            })
            .collect::<BTreeMap<_, _>>();
        let token_enabled = token_filters
            .keys()
            .map(|k| {
                (
                    k.clone(),
                    get(&format!("TOKEN_CHECK_{k}")).eq_ignore_ascii_case("true"),
                )
            })
            .collect();
        entries.push(RecentEntry {
            path: path.to_string(),
            show: get("SHOW_LOG").into(),
            show_enabled: get("SHOW_LOG_CHECK").eq_ignore_ascii_case("true"),
            bookmarks: marks.into_iter().collect(),
            search: get("SEARCH_LOG").into(),
            search_match_case: get("SEARCH_MATCH_CASE").eq_ignore_ascii_case("true"),
            highlight: get("HIGHLIGHT_LOG").into(),
            highlight_enabled: get("HIGHLIGHT_LOG_CHECK").eq_ignore_ascii_case("true"),
            token_filters,
            token_enabled,
        });
    }
    Ok(entries)
}

/// Decode the 1.2 include/exclude expression shared by the import dialog and
/// per-file settings. Color numbers follow the upstream table, from 0 to 9.
pub fn parse_lognote_filter(text: &str, field: ReadField) -> (Vec<FieldRule>, Vec<(u8, String)>) {
    let mut colors = Vec::new();
    let mut words = Vec::new();
    let mut start = 0;
    let mut escape = false;
    for (i, ch) in text.char_indices() {
        if !escape && ch == '|' {
            words.push(&text[start..i]);
            start = i + 1
        }
        escape = ch == '\\' && !escape;
    }
    words.push(&text[start..]);
    let mut groups = [Vec::new(), Vec::new()];
    for word in words.into_iter().filter(|w| !w.is_empty()) {
        let exclude = word.starts_with('-');
        let mut pattern = word.strip_prefix('-').unwrap_or(word);
        if pattern.len() > 2 && pattern.starts_with('#') && pattern.as_bytes()[1].is_ascii_digit() {
            let color = pattern.as_bytes()[1] - b'0';
            pattern = &pattern[2..];
            if !exclude {
                colors.push((color, pattern.to_string()));
            }
        }
        if !pattern.is_empty() {
            groups[usize::from(exclude)].push(pattern)
        }
    }
    let rules = groups
        .into_iter()
        .enumerate()
        .filter(|(_, g)| !g.is_empty())
        .map(|(neg, group)| {
            let regex = group.len() > 1 || group[0].bytes().any(|b| br".[]{}()*+?^$\".contains(&b));
            let pattern = group.join("|");
            FieldRule {
                field,
                pattern,
                regex,
                case_sensitive: false,
                exclude: neg != 0,
            }
        })
        .collect();
    (rules, colors)
}

impl Backend {
    /// Path and physical row rank are the only identities available in the
    /// legacy XML. A moved file therefore requires an explicit user mapping.
    pub fn import_lognote_recent(
        &self,
        revision: Revision,
        request: u64,
        xml: &str,
        recorded_path: &str,
        allow_relink: bool,
    ) -> Result<LoadReport> {
        let entry = lognote_recent_entries(xml)?
            .into_iter()
            .find(|e| e.path == recorded_path)
            .ok_or_else(|| Error::invalid("selected path is absent from LogNote recent files"))?;
        self.shared().edit(revision.session, |v, _, _| {
            if revision != v.rev {
                return Err(Error::Stale);
            }
            if v.sources.len() != 1 || v.rows.len(false) != v.rows.next {
                return Err(Error::invalid(
                    "recent-file bookmarks require one complete original source",
                ));
            }
            let only = v.sources.values().next().ok_or(Error::Stale)?;
            if !only.ended || only.raw.base != 0 {
                return Err(Error::invalid(
                    "recent-file bookmarks require an untrimmed, complete source",
                ));
            }
            let target = Path::new(only.name.as_ref());
            let recorded = Path::new(&entry.path);
            let same = target == recorded
                || target
                    .canonicalize()
                    .ok()
                    .zip(recorded.canonicalize().ok())
                    .is_some_and(|(a, b)| a == b);
            if !same && !allow_relink {
                return Err(Error::invalid(
                    "recorded path differs from open source; confirm an explicit mapping",
                ));
            }
            for kind in [1, 2, 3] {
                request_check(v, (kind, None), request)?
            }
            let mut omitted = BTreeSet::new();
            let mut rules = Vec::new();
            let mut append_rules = |text: &str, field, omitted: &mut BTreeSet<_>| {
                let (parsed, colors) = parse_lognote_filter(text, field);
                rules.extend(parsed);
                if !colors.is_empty() {
                    omitted.insert("inline coloring");
                }
            };
            if entry.show_enabled {
                append_rules(&entry.show, ReadField::Message, &mut omitted);
            }
            let format_prefix = format!("{}_", v.plan.settings.format.spec.name);
            for (key, text) in &entry.token_filters {
                if text.is_empty() || !entry.token_enabled[key] {
                    continue;
                }
                let field = match key.strip_prefix(&format_prefix) {
                    Some("PID") => ReadField::Pid,
                    Some("TID") => ReadField::Tid,
                    Some("Tag") => ReadField::Tag,
                    _ => {
                        omitted.insert("inactive or unsupported token filter");
                        continue;
                    }
                };
                append_rules(text, field, &mut omitted);
            }
            if entry.highlight_enabled && !entry.highlight.is_empty() {
                omitted.insert("independent highlight");
            }
            let mut settings = v.plan.settings.clone();
            settings.view = ViewSpec::default();
            settings.bookmarks_only = false;
            settings.find = Find {
                text: entry.search.clone(),
                case_insensitive: !entry.search_match_case,
            };
            let plan = Plan::with_schema(settings, &rules, v.plan.custom.clone(), &v.pool)?;
            v.plan = plan;
            let old = v.rows.clone();
            old.visit_pages(|n, page| {
                if page.marks.indices().next().is_none() {
                    return Ok(());
                }
                let mut next = page.clone();
                next.marks = Default::default();
                v.rows.set_page(n, next, &v.pool)
            })?;
            let mut unresolved = Vec::new();
            for rank in &entry.bookmarks {
                if let Some(seq) = v.rows.id_at(*rank, false) {
                    v.mark(seq, true)?;
                } else {
                    unresolved.push(Bookmark::Legacy { rank: *rank });
                }
            }
            v.unresolved = Arc::new(unresolved.clone());
            v.rebuild(None, || Ok(()))?;
            v.rev.view += 1;
            Ok((
                LoadReport {
                    revision: v.rev,
                    unresolved,
                    omitted: omitted.into_iter().collect(),
                    legacy: true,
                },
                true,
            ))
        })
    }
}
