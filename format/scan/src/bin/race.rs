fn main() {
    if let Err(err) = logbat_format::check_format::<format_scan::Scan>() {
        eprintln!("race failed: {err}");
        std::process::exit(1);
    }
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/race");
    match logbat_format::run_format_race::<format_scan::Scan>("scan", &dir) {
        Ok(score) => {
            println!("score_ns={} lines={}", score.score_ns, score.lines);
        }
        Err(err) => {
            eprintln!("race failed: {err}");
            std::process::exit(1);
        }
    }
}
