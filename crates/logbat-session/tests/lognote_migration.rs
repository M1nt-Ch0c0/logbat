//! Exercise the XML emitted by the official LogNote 1.2 release (build 26)
//! when running the six-line oracle in review/lognote-parity-results.json.
use logbat_session::backend::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use tempfile::tempdir;

const XML: &str = include_str!("fixtures/lognote_1_2_recents.xml");
const RECORDED: &str = "/tmp/logbat-parity.69xxYm/case.log";
const XML_HASH: &str = "c588b2e5b6d6f22d5f05d9481edd69ab0047024f20f90314d2d401fb9927f6f2";

fn oracle(path: &Path) {
    let reference: serde_json::Value =
        serde_json::from_str(include_str!("../../../review/lognote-parity-results.json")).unwrap();
    let mut raw = String::new();
    for line in reference["fixture"]["case_lines"].as_array().unwrap() {
        raw.push_str(line.as_str().unwrap());
        raw.push('\n');
    }
    fs::write(path, raw).unwrap();
}

fn rows(snapshot: &Snapshot, scope: ReadScope) -> Vec<DisplayRow> {
    match snapshot
        .read_pane(scope)
        .unwrap()
        .page(0, PageLimits::default())
        .unwrap()
    {
        PageResult::Page { rows, .. } => rows,
        PageResult::End { .. } => Vec::new(),
        PageResult::Pending { .. } => panic!("sealed input was pending"),
    }
}

#[test]
fn imports_official_recent_without_mutating_source_or_silently_remapping() {
    assert_eq!(format!("{:x}", Sha256::digest(XML)), XML_HASH);
    let entries = lognote_recent_entries(XML).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, RECORDED);
    assert_eq!(entries[0].bookmarks, [2]);
    assert!(entries[0].show_enabled);
    assert_eq!(entries[0].show, "timeout");

    let dir = tempdir().unwrap();
    let xml_file = dir.path().join("lognote_recents.xml");
    fs::write(&xml_file, XML).unwrap();
    let xml = fs::read_to_string(&xml_file).unwrap();
    let path = dir.path().join("six.log");
    oracle(&path);
    let before = fs::read(&path).unwrap();
    let backend = Backend::new(Options::default()).unwrap();
    let settings = Settings {
        format: NamedFormat::threadtime(),
        ..Default::default()
    };
    let rev = backend
        .start_open(std::slice::from_ref(&path), Some(settings))
        .unwrap()
        .wait()
        .unwrap();
    assert!(backend
        .import_lognote_recent(rev, 1, &xml, RECORDED, false)
        .is_err());
    assert_eq!(backend.status().revision, rev);
    let report = backend
        .import_lognote_recent(rev, 1, &xml, RECORDED, true)
        .unwrap();
    assert!(report.legacy && report.unresolved.is_empty() && report.omitted.is_empty());
    let snap = backend.snapshot(report.revision).unwrap();
    let ids = |scope| {
        rows(&snap, scope)
            .iter()
            .map(|r| r.id.sequence)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(ReadScope::Filtered), [0, 1]);
    assert_eq!(ids(ReadScope::FilteredWithBookmarks), [0, 1, 2]);
    assert_eq!(ids(ReadScope::Bookmarks), [2]);
    assert!(backend
        .import_lognote_recent(rev, 2, &xml, RECORDED, true)
        .is_err());

    let local_path = path.to_str().unwrap();
    let local = xml.replace(RECORDED, local_path).replace(">2,<", ">2,99,<");
    let unresolved = backend
        .import_lognote_recent(report.revision, 2, &local, local_path, false)
        .unwrap();
    assert_eq!(unresolved.unresolved, [Bookmark::Legacy { rank: 99 }]);
    let complex = local
        .replace(">timeout<", ">#1^(timeout|panic)|-#2ignore<")
        .replace(
            "0_TOKEN_FILTER_logcat_PID\"></entry>",
            "0_TOKEN_FILTER_logcat_PID\">101|104</entry>",
        )
        .replace("0_SEARCH_LOG\"></entry>", "0_SEARCH_LOG\">idle</entry>");
    let report = backend
        .import_lognote_recent(unresolved.revision, 3, &complex, local_path, false)
        .unwrap();
    assert_eq!(report.omitted, ["inline coloring"]);
    let snap = backend.snapshot(report.revision).unwrap();
    assert_eq!(
        rows(&snap, ReadScope::Filtered)
            .iter()
            .map(|r| r.id.sequence)
            .collect::<Vec<_>>(),
        [0, 3]
    );
    assert_eq!(
        snap.read_pane(ReadScope::Full)
            .unwrap()
            .find_next(None)
            .unwrap()
            .unwrap()
            .id
            .sequence,
        2
    );
    assert!(lognote_recent_entries(&xml.replace(">1</entry>", ">2</entry>")).is_err());
    let forged = xml.replace(
        "<properties>",
        "<!DOCTYPE properties [<!ENTITY ext SYSTEM 'file:///ignored'>]><properties>",
    );
    assert!(lognote_recent_entries(&forged).is_err());
    let other = dir.path().join("other.log");
    oracle(&other);
    let both = backend
        .start_open(&[other, path.clone()], None)
        .unwrap()
        .wait()
        .unwrap();
    assert!(backend
        .import_lognote_recent(both, 3, &xml, RECORDED, true)
        .is_err());
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(fs::read(xml_file).unwrap(), XML.as_bytes());
}

fn schema(message_at: usize, level_at: usize) -> CustomFormat {
    let mut columns = vec!["PID".to_owned(), String::new(), String::new()];
    columns[message_at] = "Message".into();
    columns[level_at] = "Severity".into();
    CustomFormat {
        name: "device alerts".into(),
        delimiter: ";".into(),
        delimiter_regex: false,
        columns,
        pid_at: Some(0),
        level_at: Some(level_at),
        message_at,
        levels: [("NOTICE".to_owned(), b'I'), ("ALERT".to_owned(), b'E')]
            .into_iter()
            .collect(),
    }
}

#[test]
fn custom_delimited_levels_columns_filter_export_and_reopen() {
    let dir = tempdir().unwrap();
    for (message_at, level_at, data) in [
        (2, 1, "101;NOTICE;first\n102;ALERT;second\n"),
        (1, 2, "101;first;NOTICE\n102;second;ALERT\n"),
    ] {
        let file = dir.path().join("custom.log");
        fs::write(&file, data).unwrap();
        let b = Backend::new(Options::default()).unwrap();
        let rev = b
            .start_open(std::slice::from_ref(&file), None)
            .unwrap()
            .wait()
            .unwrap();
        let custom = schema(message_at, level_at);
        let draft = b
            .snapshot(rev)
            .unwrap()
            .preview_format(
                NamedFormat::plain(),
                Some(custom.clone()),
                PageLimits::default(),
            )
            .unwrap();
        let PageResult::Page {
            rows: predicted, ..
        } = draft
        else {
            panic!("empty preview")
        };
        assert_eq!(rev, b.status().revision);
        let rv = b.set_custom_format(rev.session, 1, custom.clone()).unwrap();
        let snap = b.snapshot(rv).unwrap();
        assert_eq!(snap.message_column(), message_at);
        let full = rows(&snap, ReadScope::Full);
        assert_eq!(full.len(), 2);
        assert_eq!(predicted, full);
        assert_eq!(snap.display_level(&full[0]), Some(b'I'));
        assert_eq!(snap.display_level(&full[1]), Some(b'E'));
        assert_eq!(full[1].columns[0], "102");
        let view = ViewSpec {
            min_level: Some(b'W'),
            ..Default::default()
        };
        let rv = b
            .set_read_filter(
                rv.session,
                2,
                view,
                vec![FieldRule {
                    field: ReadField::Message,
                    pattern: "second".into(),
                    case_sensitive: true,
                    exclude: false,
                    regex: false,
                }],
            )
            .unwrap();
        let check = |s: Snapshot| {
            assert_eq!(s.custom_format(), Some(&custom));
            assert_eq!(s.field_rules().len(), 1);
            let selected = rows(&s, ReadScope::Filtered);
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].columns[message_at], "second");
            assert_eq!(s.display_level(&selected[0]), Some(b'E'));
            let mut data = Vec::new();
            s.read_pane(ReadScope::Filtered)
                .unwrap()
                .export_to(ReadContent::Message, &mut data)
                .unwrap();
            assert_eq!(data, b"second\n");
        };
        check(b.snapshot(rv).unwrap());
        let viewfile = dir.path().join("custom-view.json");
        b.save_view(rv, &viewfile).unwrap();
        b.set_format(rev.session, 3, NamedFormat::plain()).unwrap();
        let restore = b.load_view(rev.session, 4, &viewfile).unwrap();
        check(b.snapshot(restore.revision).unwrap());
        let new = b
            .start_open(std::slice::from_ref(&file), None)
            .unwrap()
            .wait()
            .unwrap();
        check(b.snapshot(new).unwrap());
        for invalid in [
            CustomFormat {
                message_at: 4,
                ..custom.clone()
            },
            CustomFormat {
                delimiter: String::new(),
                ..custom.clone()
            },
            CustomFormat {
                levels: [("ALERT".into(), b'?')].into_iter().collect(),
                ..custom.clone()
            },
        ] {
            assert!(b.set_custom_format(new.session, 5, invalid).is_err());
            assert_eq!(b.status().revision, new);
        }
    }
}

#[test]
fn old_delimiters_remain_literal_and_regex_failures_do_not_replace_saved_formats() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("formats.log");
    fs::write(
        &file,
        "101[ALERT[first\n102;NOTICE;second\n103 ; ALERT ; third\n",
    )
    .unwrap();
    let b = Backend::new(Options::default()).unwrap();
    let rev = b.start_open(&[file], None).unwrap().wait().unwrap();
    let old_json = r#"{"name":"literal","delimiter":"[","columns":["PID","Level","Message"],"pid_at":0,"level_at":1,"message_at":2,"levels":{"ALERT":69,"NOTICE":73}}"#;
    let literal: CustomFormat = serde_json::from_str(old_json).unwrap();
    assert!(!literal.delimiter_regex);
    let rv = b
        .set_custom_format(rev.session, 1, literal.clone())
        .unwrap();
    let original = dir.path().join("original.json");
    b.save_view(rv, &original).unwrap();
    let saved = fs::read(&original).unwrap();
    assert!(!std::str::from_utf8(&saved)
        .unwrap()
        .contains("delimiter_regex"));
    assert_eq!(
        rows(&b.snapshot(rv).unwrap(), ReadScope::Full)[0].columns,
        ["101", "ALERT", "first"]
    );

    let copy = CustomFormat {
        name: "flexible".into(),
        delimiter: r"\s*;\s*".into(),
        delimiter_regex: true,
        ..literal.clone()
    };
    let rv = b.set_custom_format(rev.session, 2, copy.clone()).unwrap();
    let copied = dir.path().join("copy.json");
    b.save_view(rv, &copied).unwrap();
    let display = b.snapshot(rv).unwrap();
    assert_eq!(
        rows(&display, ReadScope::Full)[2].columns,
        ["103", "ALERT", "third"]
    );
    for delimiter in ["[", "a*", r"\b", r"\b|;"] {
        let invalid = CustomFormat {
            delimiter: delimiter.into(),
            ..copy.clone()
        };
        let err = b
            .set_custom_format(rv.session, 3, invalid.clone())
            .unwrap_err();
        assert!(err.to_string().contains("invalid delimiter regex"));
        assert!(display
            .preview_format(NamedFormat::plain(), Some(invalid), PageLimits::default())
            .is_err());
        assert_eq!(b.status().revision, rv);
    }
    let restored = b.load_view(rv.session, 4, &original).unwrap().revision;
    assert_eq!(
        b.snapshot(restored).unwrap().custom_format(),
        Some(&literal)
    );
    let restored = b.load_view(rv.session, 5, &copied).unwrap().revision;
    assert_eq!(b.snapshot(restored).unwrap().custom_format(), Some(&copy));
    assert_eq!(fs::read(original).unwrap(), saved);
}

#[test]
fn empty_column_format_reports_invalid_without_changing_the_active_snapshot() {
    let format = NamedFormat::new(
        FormatSpec::regex("zero", ";", 0, None, None),
        Vec::<String>::new(),
    );
    let b = Backend::new(Options::default()).unwrap();
    let rv = b.status().revision;
    assert!(b.set_format(rv.session, 1, format.clone()).is_err());
    assert_eq!(b.status().revision, rv);
    assert!(Backend::new(Options {
        settings: Settings {
            format,
            ..Default::default()
        },
        ..Default::default()
    })
    .is_err());
}
