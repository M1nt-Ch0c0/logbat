use logbat_session::backend::*;
use std::{collections::HashMap, fs, ops::Range};

#[test]
fn display_budget_includes_process_highlights_and_lossy_text() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("rows.log");
    let mut input = "12-12 01:02:03.004 42 43 I 标记: 需定位\n"
        .as_bytes()
        .to_vec();
    input.extend_from_slice(b"\xffX\xe4\xb8\xad\n");
    fs::write(&path, input).unwrap();
    let backend = Backend::new(Options {
        settings: Settings {
            format: NamedFormat::threadtime(),
            find: Find {
                text: "定位".into(),
                case_insensitive: false,
            },
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let rev = backend.start_open(&[path], None).unwrap().wait().unwrap();
    let source = backend.snapshot(rev).unwrap().sources()[0].0;
    backend
        .set_processes(
            rev.session,
            1,
            source,
            HashMap::from([(42, "应用".to_owned())]),
        )
        .unwrap();
    let snap = backend.current_snapshot().unwrap();
    let pane = snap.read_pane(ReadScope::Full).unwrap();
    let expected = ["12-12", "01:02:03.004", "42", "43", "I", "标记", "需定位"];
    let cost = expected.iter().map(|s| s.len()).sum::<usize>()
        + "应用".len()
        + 2 * size_of::<Range<usize>>();
    let read = |start, bytes| pane.page(start, PageLimits { rows: 2, bytes });
    assert!(matches!(read(0, cost - 1), Err(Error::PageLimit { .. })));
    let PageResult::Page { rows, next, .. } = read(0, cost).unwrap() else {
        panic!()
    };
    assert_eq!(next, 1);
    assert_eq!(rows[0].columns, expected);
    assert_eq!(rows[0].process.as_deref(), Some("应用"));
    assert_eq!(rows[0].highlights[6], [3..9]);

    let lossy = "�X中";
    assert!(matches!(
        read(1, lossy.len() - 1),
        Err(Error::PageLimit { .. })
    ));
    let PageResult::Page { rows, .. } = read(1, lossy.len()).unwrap() else {
        panic!()
    };
    assert_eq!(rows[0].columns, ["", "", "", "", "", "", lossy]);
    assert_eq!(backend.usage().working, 0);
}

#[test]
fn wide_schema_releases_scratch_on_failed_and_successful_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("wide.log");
    fs::write(&path, "a,b,c,d,e,f,g,h,尾\n").unwrap();
    let backend = Backend::new(Options {
        settings: Settings {
            format: NamedFormat::new(
                FormatSpec::regex("wide", ",", 9, None, None),
                (0..9).map(|i| i.to_string()),
            ),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let rev = backend.start_open(&[path], None).unwrap().wait().unwrap();
    let snap = backend.snapshot(rev).unwrap();
    assert!(matches!(
        snap.page(0, PageLimits { rows: 1, bytes: 10 }),
        Err(Error::PageLimit { .. })
    ));
    assert_eq!(backend.usage().working, 0);
    let PageResult::Page { rows, .. } = snap.page(0, PageLimits { rows: 1, bytes: 11 }).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        rows[0].columns,
        ["a", "b", "c", "d", "e", "f", "g", "h", "尾"]
    );
    assert_eq!(backend.usage().working, 0);
}
