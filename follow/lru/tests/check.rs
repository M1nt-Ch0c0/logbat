use logbat_follow::{check_follow, Budget, FollowStore};
use logbat_follow_lru::LruStore;

#[test]
fn follow_lru_matches_oracle() {
    let dir = std::env::temp_dir().join(format!(
        "logbat-follow-lru-check-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    check_follow::<LruStore>(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn crlf_split_on_block_and_poll() {
    let dir = std::env::temp_dir().join(format!(
        "logbat-follow-lru-crlf-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("edge.log");
    let budget = Budget { payload_limit: 32 };

    let mut body = vec![b'a'; 31];
    body.push(b'\r');
    body.extend_from_slice(b"\nbbb\n");
    std::fs::write(&path, &body).unwrap();
    let mut store = LruStore::open(&path, budget).unwrap();
    assert!(store.resident_payload() <= 32);
    assert_eq!(store.raw_lines(), 2);
    let mut line = Vec::new();
    store.copy_line(0, &mut line).unwrap();
    assert_eq!(line, vec![b'a'; 31]);
    store.copy_line(1, &mut line).unwrap();
    assert_eq!(line, b"bbb");
    assert_eq!(store.line_at_offset(31).unwrap(), 0);
    assert_eq!(store.line_at_offset(32).unwrap(), 0);
    assert_eq!(store.line_at_offset(33).unwrap(), 1);

    let mut head = vec![b'a'; 31];
    head.push(b'\r');
    std::fs::write(&path, &head).unwrap();
    let mut store = LruStore::open(&path, budget).unwrap();
    assert_eq!(store.raw_lines(), 1);
    store.copy_line(0, &mut line).unwrap();
    let mut expect = vec![b'a'; 31];
    expect.push(b'\r');
    assert_eq!(line, expect);
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(b"\nbbb\n").unwrap();
    file.sync_all().unwrap();
    store.poll().unwrap();
    assert!(store.resident_payload() <= 32);
    assert_eq!(store.raw_lines(), 2);
    store.copy_line(0, &mut line).unwrap();
    assert_eq!(line, vec![b'a'; 31], "CRLF across poll must drop the CR");
    store.copy_line(1, &mut line).unwrap();
    assert_eq!(line, b"bbb");
    let _ = std::fs::remove_dir_all(&dir);
}
