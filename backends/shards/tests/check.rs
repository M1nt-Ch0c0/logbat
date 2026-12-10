use logbat_backend::{check_store, LogStore};
use logbat_shards::ShardStore;
use logbat_types::{append_threadtime, Newline, SEED_BENCH};

#[test]
fn crlf_split_across_append_is_one_line() {
    let bytes = b"11-20 23:29:26.908  1  2 I tag     : foo\r".to_vec();
    let extra = b"\n11-20 23:29:26.909  1  2 I tag     : bar\n";
    check_store::<ShardStore>(bytes, extra).unwrap();
}

#[test]
fn generated_log_matches_reference() {
    let mut bytes = Vec::new();
    append_threadtime(&mut bytes, 400, SEED_BENCH, 7, Newline::Mixed);
    let mut extra = Vec::new();
    append_threadtime(&mut extra, 40, SEED_BENCH ^ 3, 0, Newline::Lf);
    check_store::<ShardStore>(bytes, &extra).unwrap();
}

#[test]
fn two_shards_match_reference() {
    let mut bytes = Vec::new();
    append_threadtime(&mut bytes, 20_000, SEED_BENCH, 7, Newline::Mixed);
    assert!(bytes.len() > 1024 * 1024, "need at least two shards");
    let mut extra = Vec::new();
    append_threadtime(&mut extra, 40, SEED_BENCH ^ 9, 0, Newline::Lf);
    let store = ShardStore::open(bytes.clone()).unwrap();
    assert!(store.threads() >= 2, "threads {}", store.threads());
    drop(store);
    check_store::<ShardStore>(bytes, &extra).unwrap();
}
