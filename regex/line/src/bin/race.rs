use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");
    match logbat_regex::run_rex_race::<logbat_regex_line::LineRex>("line", &out_dir) {
        Ok(score_ns) => {
            println!("score_ns={score_ns}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
