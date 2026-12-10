fn main() {
    if let Err(err) = logbat_format::check_format::<format_regex::RegexFormat>() {
        eprintln!("{err}");
        std::process::exit(1);
    }

    let race_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/race");
    match logbat_format::run_format_race::<format_regex::RegexFormat>("regex", &race_dir) {
        Ok(score) => {
            println!("score_ns={} lines={}", score.score_ns, score.lines);
        }
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    }
}
