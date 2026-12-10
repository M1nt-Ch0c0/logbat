fn main() {
    let check_dir = std::env::temp_dir().join(format!(
        "logbat-ingest-tail-check-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&check_dir);
    if let Err(err) = logbat_ingest::check_ingest::<ingest_tail::TailIngest>(&check_dir) {
        eprintln!("check failed: {err}");
        let _ = std::fs::remove_dir_all(&check_dir);
        std::process::exit(1);
    }
    let _ = std::fs::remove_dir_all(&check_dir);

    let race_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/race");
    match logbat_ingest::run_ingest_race::<ingest_tail::TailIngest>("tail", &race_dir) {
        Ok(score) => {
            println!(
                "score_ns={} open_ns={} poll_ns={} resident={} lines={}",
                score.score_ns, score.open_ns, score.poll_ns, score.resident, score.lines
            );
        }
        Err(err) => {
            eprintln!("race failed: {err}");
            std::process::exit(1);
        }
    }
}
