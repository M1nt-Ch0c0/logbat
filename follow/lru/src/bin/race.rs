fn main() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");
    match logbat_follow::run_follow_race::<logbat_follow_lru::LruStore>("lru", &dir) {
        Ok(score) => {
            println!(
                "score_ns={} open_ns={} filter_ns={} window_ns={} random_ns={} poll_ns={} resident={} index_bytes={} raw_lines={}",
                score.score_ns,
                score.open_ns,
                score.filter_ns,
                score.window_ns,
                score.random_ns,
                score.poll_ns,
                score.resident,
                score.index_bytes,
                score.raw_lines
            );
        }
        Err(err) => {
            eprintln!("race failed: {err}");
            std::process::exit(1);
        }
    }
}
