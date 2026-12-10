fn main() {
    let scratch = std::env::temp_dir();
    if let Err(err) = logbat_view::check_view::<view_mask::Mask>(&scratch) {
        eprintln!("{err}");
        std::process::exit(1);
    }
    let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/race");
    match logbat_view::run_view_race::<view_mask::Mask>("mask", &out) {
        Ok(score) => {
            println!("score_ns={}", score.score_ns);
        }
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}
