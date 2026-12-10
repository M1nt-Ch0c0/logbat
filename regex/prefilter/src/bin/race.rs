use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");
    match logbat_regex::run_rex_race::<regex_prefilter::PrefilterRex>("prefilter", &out) {
        Ok(score) => {
            println!("score_ns={score}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(1)
        }
    }
}
