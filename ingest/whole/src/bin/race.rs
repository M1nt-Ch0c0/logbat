fn main() {
    let tmp = std::env::temp_dir().join("ingest-whole-check");
    let _ = std::fs::remove_dir_all(&tmp);
    if let Err(err) = logbat_ingest::check_ingest::<ingest_whole::Whole>(&tmp) {
        eprintln!("check failed: {err}");
        std::process::exit(1);
    }
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data").join("race");
    match logbat_ingest::run_ingest_race::<ingest_whole::Whole>("whole", &dir) {
        Ok(score) => println!(
            "score_ns={} open_ns={} poll_ns={} resident={} lines={}",
            score.score_ns, score.open_ns, score.poll_ns, score.resident, score.lines
        ),
        Err(err) => {
            eprintln!("race failed: {err}");
            std::process::exit(1);
        }
    }
}
