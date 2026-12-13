//! Checks the desktop reading contract against the actual bytes used for the
//! LogNote differential, through the same file-open API that a client uses.
use logbat_session::backend::*;
use std::fs;
use tempfile::tempdir;

fn sequences(pane: &ReadPane<'_>) -> Vec<u64> {
    let mut all = Vec::new();
    let mut start = 0;
    loop {
        match pane
            .page(
                start,
                PageLimits {
                    rows: 2,
                    bytes: 65536,
                },
            )
            .unwrap()
        {
            PageResult::End { .. } => return all,
            PageResult::Page { rows, next, .. } => {
                for row in rows {
                    assert_eq!(pane.rank_of(row.id).unwrap(), Some(all.len() as u64));
                    all.push(row.id.sequence);
                }
                start = next;
            }
            PageResult::Pending { .. } => unreachable!(),
        }
    }
}

fn rule(field: ReadField, pattern: &str, regex: bool, exclude: bool) -> FieldRule {
    FieldRule {
        field,
        pattern: pattern.into(),
        regex,
        exclude,
        case_sensitive: false,
    }
}

#[test]
fn reading_real_differential_file_and_reopening_view() {
    let tmp = tempdir().unwrap();
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../review/lognote-parity-results.json")).unwrap();
    let file = tmp.path().join("six.log");
    let lines = fixture["fixture"]["case_lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect::<Vec<_>>();
    fs::write(&file, lines.join("\n") + "\n").unwrap();
    let b = Backend::new(Options::default()).unwrap();
    let rev = b
        .start_open(
            &[file],
            Some(Settings {
                format: NamedFormat::threadtime(),
                ..Default::default()
            }),
        )
        .unwrap()
        .wait()
        .unwrap();
    let id = rev.session;
    let r2 = RowId {
        session: id,
        sequence: 2,
    };
    b.set_bookmark(r2, true).unwrap();
    b.set_read_filter(
        id,
        1,
        ViewSpec::default(),
        vec![rule(ReadField::Message, "timeout", false, false)],
    )
    .unwrap();
    let rev = b
        .set_find(
            id,
            1,
            Find {
                text: "idle".into(),
                case_insensitive: false,
            },
        )
        .unwrap();
    let snap = b.snapshot(rev).unwrap();
    let filtered = snap.read_pane(ReadScope::Filtered).unwrap();
    assert_eq!(sequences(&filtered), [0, 1]);
    assert_eq!(
        sequences(&snap.read_pane(ReadScope::FilteredWithBookmarks).unwrap()),
        [0, 1, 2]
    );
    assert_eq!(
        sequences(&snap.read_pane(ReadScope::Bookmarks).unwrap()),
        [2]
    );
    let full = snap.read_pane(ReadScope::Full).unwrap();
    assert_eq!(
        full.find_text(None, true, "STRASSE", false, false)
            .unwrap()
            .unwrap()
            .id
            .sequence,
        4
    );
    assert!(full
        .find_text(None, true, "STRASSE", false, true)
        .unwrap()
        .is_none());
    assert_eq!(full.find_next(None).unwrap().unwrap().id, r2);
    assert!(filtered.find_next(None).unwrap().is_none());
    assert_eq!(
        full.find_prev(Some(RowId {
            session: id,
            sequence: 3
        }))
        .unwrap()
        .unwrap()
        .id,
        r2
    );
    let PageResult::Page { rows, .. } = full.page(5, PageLimits::default()).unwrap() else {
        panic!()
    };
    assert_eq!(rows[0].columns, ["", "", "", "", "", "", "broken row"]);
    let mut exported = Vec::new();
    filtered
        .export_to(ReadContent::Message, &mut exported)
        .unwrap();
    assert_eq!(exported, b"timeout reach\ntimeout ignore\n");
    let mut raw = Vec::new();
    filtered.export_to(ReadContent::Raw, &mut raw).unwrap();
    assert_eq!(raw, (lines[..2].join("\n") + "\n").as_bytes());

    let neg = rule(ReadField::Message, "ignore", false, true);
    let viewfile = tmp.path().join("view.json");
    let tests = [
        (
            vec![
                rule(ReadField::Message, "timeout", false, false),
                neg.clone(),
            ],
            vec![0],
        ),
        (
            vec![
                rule(ReadField::Tag, "^Net$", true, false),
                rule(ReadField::Pid, "101", false, false),
            ],
            vec![0],
        ),
        (vec![rule(ReadField::Tid, "14", false, false)], vec![3]),
        (
            vec![rule(ReadField::Message, "SoloTag", false, false)],
            vec![],
        ),
        (vec![rule(ReadField::Raw, "SoloTag", false, false)], vec![2]),
        (
            vec![rule(ReadField::Message, "STRASSE", false, false)],
            vec![4],
        ),
        (
            vec![rule(ReadField::Message, r"alpha\|beta", true, false)],
            vec![4],
        ),
        (
            vec![rule(ReadField::Message, r"(?:panic|timeout)", true, false)],
            vec![0, 1, 3],
        ),
        (
            vec![rule(ReadField::Message, "broken row", false, false)],
            vec![5],
        ),
    ];
    for (idx, (rules, expected)) in tests.into_iter().enumerate() {
        let rev = b
            .set_read_filter(id, 10 + idx as u64, ViewSpec::default(), rules)
            .unwrap();
        assert_eq!(
            sequences(
                &b.snapshot(rev)
                    .unwrap()
                    .read_pane(ReadScope::Filtered)
                    .unwrap()
            ),
            expected
        );
        if idx == 0 {
            b.save_view(rev, &viewfile).unwrap();
            b.save_preset(rev, "negative").unwrap();
            b.save_preset_file(rev, tmp.path().join("preset.json"))
                .unwrap();
        }
    }
    let rev = b.status().revision;
    assert!(b
        .set_read_filter(
            id,
            100,
            ViewSpec::default(),
            vec![rule(ReadField::Message, "[", true, false)]
        )
        .is_err());
    assert_eq!(b.status().revision, rev);
    b.load_view(id, 101, &viewfile).unwrap();
    assert_eq!(
        sequences(
            &b.snapshot(b.status().revision)
                .unwrap()
                .read_pane(ReadScope::Filtered)
                .unwrap()
        ),
        [0]
    );
    b.set_view(id, 102, ViewSpec::default()).unwrap();
    let rev = b.load_preset(id, 103, "negative").unwrap();
    assert_eq!(b.snapshot(rev).unwrap().len(true), 1);
    b.set_view(id, 104, ViewSpec::default()).unwrap();
    let rev = b
        .load_preset_file(id, 105, tmp.path().join("preset.json"))
        .unwrap();
    assert_eq!(b.snapshot(rev).unwrap().len(true), 1);
    assert_eq!(sequences(&filtered), [0, 1]); // old snapshot keeps old filters
}

#[test]
fn bookmarked_and_matched_rows_share_one_rank_across_page_boundaries() {
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("many.log");
    fs::write(
        &file,
        (0..780)
            .map(|i| if i % 50 == 0 { "hit\n" } else { "miss\n" })
            .collect::<String>(),
    )
    .unwrap();
    let b = Backend::new(Options::default()).unwrap();
    let id = b.start_open(&[file], None).unwrap().wait().unwrap().session;
    for i in [0, 1, 249, 250, 256, 511, 779] {
        b.set_bookmark(
            RowId {
                session: id,
                sequence: i,
            },
            true,
        )
        .unwrap();
    }
    let rev = b
        .set_read_filter(
            id,
            1,
            ViewSpec::default(),
            vec![rule(ReadField::Message, "hit", false, false)],
        )
        .unwrap();
    let snap = b.snapshot(rev).unwrap();
    let pane = snap.read_pane(ReadScope::FilteredWithBookmarks).unwrap();
    let expected = (0..780)
        .filter(|i| i % 50 == 0 || [1, 249, 256, 511, 779].contains(i))
        .collect::<Vec<_>>();
    assert_eq!(sequences(&pane), expected);
    assert_eq!(pane.len(), expected.len() as u64);
}

#[test]
fn desktop_appends_insert_visible_separators_without_changing_raw_data() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("six.log");
    let b = dir.path().join("second.log");
    let c = dir.path().join("empty.log");
    fs::write(&a, b"one\r\ntwo").unwrap();
    fs::write(&b, b"new-line\r\n").unwrap();
    fs::write(&c, []).unwrap();
    let files = [a.clone(), b.clone(), c.clone()];
    let display = [
        "six.log".into(),
        "C:\\my logs\\second.log".into(),
        "empty\nfile".into(),
    ];
    let backend = Backend::new(Options::default()).unwrap();
    let v1 = backend.start_open(&files, None).unwrap().wait().unwrap();
    assert_eq!(backend.snapshot(v1).unwrap().len(false), 3);
    let rev = backend
        .start_reading_files(
            &files,
            &display,
            Some(Settings {
                format: NamedFormat::threadtime(),
                ..Default::default()
            }),
        )
        .unwrap()
        .wait()
        .unwrap();
    let verify = |snap: &Snapshot| {
        let full = snap.read_pane(ReadScope::Full).unwrap();
        assert_eq!(full.len(), 5);
        let PageResult::Page { rows, .. } = full.page(0, PageLimits::default()).unwrap() else {
            panic!()
        };
        assert_eq!(rows[2].columns[..6], [""; 6]);
        assert_eq!(
            rows[2].columns[6],
            "LogNote - APPEND LOG : C:\\my logs\\second.log"
        );
        assert_eq!(rows[4].columns[6], "LogNote - APPEND LOG : empty\\nfile");
        assert_eq!(snap.display_level(&rows[2]), Some(b'E'));
        assert_eq!(rows[3].columns[6], "new-line");
        let mut all = Vec::new();
        full.export_to(ReadContent::Raw, &mut all).unwrap();
        assert_eq!(all, b"one\ntwo\nnew-line\n");
        let sources = snap.sources();
        assert_eq!(sources.len(), 3);
        for ((source, _), original) in sources.iter().zip(&files) {
            let mut raw = Vec::new();
            snap.export_to(Selection::Source(*source), &mut raw)
                .unwrap();
            assert_eq!(raw, fs::read(original).unwrap());
        }
    };
    verify(&backend.snapshot(rev).unwrap());
    let filtered = backend
        .set_read_filter(
            rev.session,
            1,
            ViewSpec::default(),
            vec![rule(ReadField::Message, "APPEND LOG", false, false)],
        )
        .unwrap();
    let snap = backend.snapshot(filtered).unwrap();
    assert_eq!(
        sequences(&snap.read_pane(ReadScope::Filtered).unwrap()),
        [2, 4]
    );
    let dirarch = dir.path().join("archive");
    let saved = backend.save_archive_and_view(filtered, &dirarch).unwrap();
    let restored = backend.open_archive(&dirarch, Some(&saved)).unwrap();
    verify(&backend.snapshot(restored).unwrap());
    let empty_first = backend
        .start_reading_files(&[c, a], &display[..2], Some(Settings::default()))
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(backend.snapshot(empty_first).unwrap().len(false), 2);
}

#[test]
fn id_search_can_match_an_unrenderable_row_and_combined_pid_remains_searchable() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("studio.log");
    let one = "2024-12-24 11:47:05.005  1351-2455  Test0  TestPackage  W  keep  spaces\n";
    fs::write(&file, format!("{one}{}MID\n", "x".repeat(1600))).unwrap();
    let b = Backend::new(Options {
        limits: Limits {
            page_bytes: 256,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let rev = b
        .start_open(
            &[file],
            Some(Settings {
                format: NamedFormat::android_studio(),
                ..Default::default()
            }),
        )
        .unwrap()
        .wait()
        .unwrap();
    let rev = b
        .set_read_filter(
            rev.session,
            1,
            ViewSpec::default(),
            vec![rule(ReadField::Pid, "1351-2455", false, false)],
        )
        .unwrap();
    let snap = b.snapshot(rev).unwrap();
    let filtered = snap.read_pane(ReadScope::Filtered).unwrap();
    assert_eq!(filtered.len(), 1);
    let full = snap.read_pane(ReadScope::Full).unwrap();
    assert_eq!(
        full.find_text_id(None, true, "MID", false, true)
            .unwrap()
            .unwrap()
            .sequence,
        1
    );
    assert!(full.find_text(None, true, "MID", false, true).is_err());
}

#[test]
fn grouped_bookmarks_commit_once_and_roll_back_across_pages() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("marks.log");
    fs::write(&path, "note\n".repeat(800)).unwrap();
    let backend = Backend::new(Options::default()).unwrap();
    let id = backend
        .start_open(&[path], None)
        .unwrap()
        .wait()
        .unwrap()
        .session;
    let start = backend.set_bookmarks_only(id, 1, true).unwrap();
    let old = backend.snapshot(start).unwrap();
    let rows = [0, 1, 1, 255, 256, 799];
    let marked = backend.set_bookmarks(id, &rows, true).unwrap();
    assert_eq!(marked.view, start.view + 1);
    assert_eq!(old.len(true), 0);
    assert_eq!(backend.set_bookmarks(id, &rows, true).unwrap(), marked);
    assert!(backend.set_bookmarks(id, &[0, 1, 256, 800], false).is_err());
    let snap = backend.snapshot(marked).unwrap();
    let listed = sequences(&snap.read_pane(ReadScope::Filtered).unwrap());
    assert_eq!(listed, [0, 1, 255, 256, 799]);
    assert_eq!(
        sequences(&snap.read_pane(ReadScope::Bookmarks).unwrap()),
        listed
    );
    let off = backend.set_bookmarks(id, &rows, false).unwrap();
    assert_eq!(off.view, marked.view + 1);
    assert_eq!(backend.snapshot(off).unwrap().len(true), 0);
}

#[test]
fn disk_scans_obey_pane_order_cursor_and_bookmarks_after_eviction() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("scan.log");
    let text = (0..900)
        .map(|i| format!("{i} {}\r\n", if i % 7 == 0 { "hit" } else { "-" }))
        .collect::<String>();
    fs::write(&path, text).unwrap();
    let backend = Backend::new(Options {
        storage: Storage::Disk(tmp.path().into()),
        limits: Limits {
            batch: 512,
            segment: 121,
            read_window: 89,
            ..Default::default()
        },
        scrollback: Some(700),
        ..Default::default()
    })
    .unwrap();
    let session = backend
        .start_open(&[path], None)
        .unwrap()
        .wait()
        .unwrap()
        .session;
    let marks = [201, 252, 255, 256, 511, 513, 899];
    backend.set_bookmarks(session, &marks, true).unwrap();
    let rev = backend
        .set_read_filter(
            session,
            1,
            ViewSpec::default(),
            vec![rule(ReadField::Raw, "HIT", false, false)],
        )
        .unwrap();
    let snap = backend.snapshot(rev).unwrap();
    for scope in [
        ReadScope::Full,
        ReadScope::Filtered,
        ReadScope::FilteredWithBookmarks,
        ReadScope::Bookmarks,
    ] {
        let pane = snap.read_pane(scope).unwrap();
        let expected = (200..900u64)
            .filter(|i| match scope {
                ReadScope::Full => true,
                ReadScope::Filtered => i % 7 == 0,
                ReadScope::FilteredWithBookmarks => i % 7 == 0 || marks.contains(i),
                ReadScope::Bookmarks => marks.contains(i),
            })
            .collect::<Vec<_>>();
        assert_eq!(pane.len() as usize, expected.len());
        // The plain-text schema should export exactly the selected lines,
        // without CR, after evicting rows and crossing index pages.
        let wanted = expected
            .iter()
            .map(|i| format!("{i} {}\n", if i % 7 == 0 { "hit" } else { "-" }))
            .collect::<String>();
        for content in [ReadContent::Raw, ReadContent::Message] {
            let mut actual = Vec::new();
            pane.export_to(content, &mut actual).unwrap();
            assert_eq!(actual, wanted.as_bytes(), "{scope:?} {content:?}");
        }
        let pivot = expected.len() / 2;
        let cursor = RowId {
            session,
            sequence: expected[pivot],
        };
        for (forward, from) in [
            (true, None),
            (false, None),
            (true, Some(cursor)),
            (false, Some(cursor)),
        ] {
            let mut seen = Vec::new();
            let hit = pane
                .find_matching(from, forward, |b| {
                    seen.push(
                        std::str::from_utf8(b)
                            .unwrap()
                            .split_once(' ')
                            .unwrap()
                            .0
                            .parse::<u64>()
                            .unwrap(),
                    );
                    false
                })
                .unwrap();
            assert!(hit.is_none());
            let mut wanted = match (forward, from) {
                (_, None) => expected.clone(),
                (true, _) => expected[pivot + 1..].to_vec(),
                (false, _) => expected[..pivot].to_vec(),
            };
            if !forward {
                wanted.reverse();
            }
            assert_eq!(seen, wanted);
        }
        let PageResult::Page { rows, next, .. } = pane
            .page(
                1,
                PageLimits {
                    rows: 701,
                    bytes: 65536,
                },
            )
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(next, pane.len());
        assert_eq!(
            rows.iter().map(|r| r.id.sequence).collect::<Vec<_>>(),
            expected[1..]
        );
    }
    backend.set_bookmarks_only(session, 1, true).unwrap();
    let cleared = backend.set_view(session, 2, ViewSpec::default()).unwrap();
    assert_eq!(
        backend.snapshot(cleared).unwrap().len(true),
        marks.len() as u64
    );
    backend.set_bookmarks_only(session, 2, false).unwrap();
    assert_eq!(backend.status().matches, 700);
    assert_eq!(snap.len(true), 100);
    assert_eq!(backend.usage().working, 0);
}

#[test]
fn folded_raw_filter_and_find_share_unicode_expansions_and_lossy_bytes() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("fold.log");
    let mut data = "A B 1 2 D t: STRASSE\nA B 1 2 I t: Straße\nA B 1 2 E t: STRASSE\nsſ\n"
        .as_bytes()
        .to_vec();
    data.extend_from_slice(b"\xffSS\n");
    fs::write(&path, data).unwrap();
    let b = Backend::new(Options::default()).unwrap();
    let session = b
        .start_open(
            &[path],
            Some(Settings {
                format: NamedFormat::threadtime(),
                ..Default::default()
            }),
        )
        .unwrap()
        .wait()
        .unwrap()
        .session;
    let rev = b
        .set_read_filter(
            session,
            1,
            ViewSpec {
                min_level: Some(b'I'),
                ..Default::default()
            },
            vec![rule(ReadField::Raw, "ß", false, false)],
        )
        .unwrap();
    let snap = b.snapshot(rev).unwrap();
    let filtered = snap.read_pane(ReadScope::Filtered).unwrap();
    assert_eq!(sequences(&filtered), [1, 2, 3, 4]);
    for (pattern, seq) in [("straße", 2), ("�ss", 4), ("ſſ", 4)] {
        assert_eq!(
            filtered
                .find_text_id(None, false, pattern, false, false)
                .unwrap()
                .unwrap()
                .sequence,
            seq
        );
    }
    let invalid = RowId {
        session,
        sequence: 0,
    };
    assert!(matches!(
        filtered.find_text_id(Some(invalid), true, "s", false, false),
        Err(Error::Stale)
    ));
}
