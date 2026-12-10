fn main() {
    let scratch = std::env::temp_dir().join(format!("logbat-view-each-{}", std::process::id()));
    let check = logbat_view::check_view::<view_each::Each>(&scratch);
    let _ = std::fs::remove_dir_all(&scratch);
    if let Err(err) = check {
        eprintln!("{err}");
        std::process::exit(1);
    }

    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/race");
    match logbat_view::run_view_race::<view_each::Each>("each", &dir) {
        Ok(score) => {
            println!("score_ns={} kept={}", score.score_ns, score.kept);
        }
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}
