use naive::{
    backend_keep, filter_lines, find_all, follow_reread, fuse_refilter, index_starts, parse_level,
    pipeline, regex_lines, scan,
};
use std::io::Write;

#[test]
fn search_preserves_bytes_and_absolute_offsets() {
    let log = b"\xff\r\n\xfe\n\xef\xbf\xbd\n\naba\xff";
    assert_eq!(scan(log), [(0, 1), (3, 4), (5, 8), (9, 9), (10, 14)]);
    assert_eq!(index_starts(log), [0, 3, 5, 9, 10, 14]);
    assert_eq!(backend_keep(log, b"\xff"), [0, 10]);
    assert_eq!(backend_keep(log, b"\xef\xbf\xbd"), [5]);
    assert_eq!(backend_keep(log, b""), [0, 3, 5, 9, 10]);
    assert_eq!(find_all(b"ababa", b"aba"), [0, 2]);
    let lines: &[&[u8]] = &[b"aba\xff", b"aba\xfe", b"\xff"];
    assert_eq!(filter_lines(lines, b"aba", b"\xfe"), [0]);
    assert_eq!(regex_lines(lines, r"\xFF$").unwrap(), [0, 2]);
}

#[test]
fn parse_and_filter_threadtime_levels() {
    let silent = b"01-01 00:00:00.0 1 2 S tag: silent";
    assert_eq!(parse_level(silent), Some(b'S'));
    let mut log = silent.to_vec();
    log.push(b'\n');
    let start = log.len() as u64;
    log.extend_from_slice(b"01-01 00:00:00.0 1 2 I tag: show\r\n");
    log.extend_from_slice(b"01-01 00:00:00.0 1 2 E tag: show hidden");
    assert_eq!(pipeline(&log, b"show", b"hidden"), [start]);
}

#[test]
fn rereading_preserves_non_utf8_bytes() {
    let path = std::env::temp_dir().join(format!("naive-reread-{}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .unwrap();
    file.write_all(b"\xff\n\xfe").unwrap();
    drop(file);
    let follow = follow_reread(&path, b"\xfe");
    let fuse = fuse_refilter(&path, b"\xff");
    std::fs::remove_file(path).unwrap();
    assert_eq!(follow.unwrap(), [2]);
    assert_eq!(fuse.unwrap(), [0]);
}
