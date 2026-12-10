fn main() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");
    match logbat_fuse::run_fuse_race::<fuse_scan::ScanStore>("scan", &dir) {
        Ok(score) => {
            println!(
                "score_ns={} open_ns={} filter_ns={} regex_ns={} window_ns={} poll_ns={} index_bytes={} resident={} threads={} raw_lines={}",
                score.score_ns,
                score.open_ns,
                score.filter_ns,
                score.regex_ns,
                score.window_ns,
                score.poll_ns,
                score.index_bytes,
                score.resident,
                score.threads,
                score.raw_lines
            );
        }
        Err(err) => {
            eprintln!("race failed: {err}");
            std::process::exit(1);
        }
    }
}
