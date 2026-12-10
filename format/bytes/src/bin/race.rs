use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/race");
    if let Err(err) = logbat_format::check_format::<format_bytes::Bytes>() {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    match logbat_format::run_format_race::<format_bytes::Bytes>("bytes", &out_dir) {
        Ok(score) => {
            println!("score_ns={}", score.score_ns);
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
