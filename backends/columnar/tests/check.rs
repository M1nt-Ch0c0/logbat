use logbat_backend::check_store;
use logbat_columnar::ColumnarStore;
use logbat_types::{append_threadtime, Newline, SEED_BENCH};

#[test]
fn crlf_split_across_append_is_one_line() {
    let bytes = b"11-20 23:29:26.908  1  2 I tag     : foo\r".to_vec();
    let extra = b"\n11-20 23:29:26.909  1  2 I tag     : bar\n";
    check_store::<ColumnarStore>(bytes, extra).unwrap();
}

#[test]
fn generated_log_matches_itself() {
    let mut bytes = Vec::new();
    append_threadtime(&mut bytes, 400, SEED_BENCH, 7, Newline::Mixed);
    let mut extra = Vec::new();
    append_threadtime(&mut extra, 40, SEED_BENCH ^ 3, 0, Newline::Lf);
    check_store::<ColumnarStore>(bytes, &extra).unwrap();
}
