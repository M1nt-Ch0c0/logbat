use std::path::PathBuf;

use follow_mmap::MmapStore;
use logbat_backend::FilterSpec;
use logbat_follow::{check_follow, check_follow_with, Budget, FollowError, FollowStore};
use logbat_types::{Error, LevelFilter};

fn scratch(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(name)
}

#[test]
fn follow_matches_recompute() {
    check_follow::<MmapStore>(&scratch("follow-check")).expect("check_follow");
}

#[test]
fn line_longer_than_window_stays_inside_budget() {
    let dir = scratch("long-line");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("long.log");
    let mut bytes = vec![b'a'; 200_000];
    bytes.push(b'\n');
    bytes.extend_from_slice(b"11-20 23:29:26.908  1  2 I tag     : tail\n");
    std::fs::write(&path, &bytes).unwrap();
    let budget = Budget {
        payload_limit: 64 * 1024,
    };
    let mut store = MmapStore::open(&path, budget).expect("open");
    assert!(store.resident_payload() <= budget.payload_limit);
    assert_eq!(store.raw_lines(), 2);
    let mut out = Vec::new();
    store.copy_line(0, &mut out).expect("long line");
    assert_eq!(out.len(), 200_000);
    assert!(out.iter().all(|b| *b == b'a'));
    assert!(store.resident_payload() <= budget.payload_limit);
    store.copy_line(1, &mut out).expect("tail");
    assert!(out.starts_with(b"11-20"));
    assert!(!out.contains(&b'\n'));
    assert!(store.resident_payload() <= budget.payload_limit);
    let at = store.line_at_offset(200_000).expect("newline byte");
    assert_eq!(at, 0);
    let tail = store.line_at_offset(200_001).expect("tail byte");
    assert_eq!(tail, 1);
}

#[test]
fn subpage_windows_follow_and_filter() {
    let budget = Budget { payload_limit: 257 };
    check_follow_with::<MmapStore>(&scratch("small-window"), budget).expect("buffered window");
}

#[test]
fn empty_needle_rejected_before_filtering() {
    let dir = scratch("empty-needle");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("empty.log");
    std::fs::write(&path, b"").unwrap();
    let mut store = MmapStore::open(
        &path,
        Budget {
            payload_limit: 4096,
        },
    )
    .unwrap();
    let spec = FilterSpec {
        level: LevelFilter::all(),
        include: &[b"ok", b""],
        exclude: &[],
        ascii_case_fold: false,
    };
    assert!(matches!(
        store.set_filter(&spec),
        Err(FollowError::Log(Error::EmptyNeedle))
    ));
}

#[test]
fn subpage_budget_crosses_windows_and_poll_boundaries() {
    use std::io::Write;

    let dir = scratch("subpage");
    std::fs::create_dir_all(&dir).unwrap();
    for limit in [0, 17] {
        let path = dir.join("input.log");
        let first = vec![b'x'; 5000];
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(&first).unwrap();
        file.write_all(b"\r").unwrap();

        let budget = Budget {
            payload_limit: limit,
        };
        let mut store = MmapStore::open(&path, budget).unwrap();
        assert_eq!(store.raw_lines(), 1);
        assert!(store.resident_payload() <= limit);
        file.write_all(b"\ntail").unwrap();
        assert_eq!(store.poll().unwrap(), 2);
        let mut line = Vec::new();
        store.copy_line(0, &mut line).unwrap();
        assert_eq!(line, first);
        store.copy_line(1, &mut line).unwrap();
        assert_eq!(line, b"tail");
        assert!(store.resident_payload() <= limit);
    }
}
