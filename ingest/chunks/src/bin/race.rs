use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let check_dir = std::env::temp_dir();
    if let Err(err) = logbat_ingest::check_ingest::<ingest_chunks::Chunks>(&check_dir) {
        eprintln!("{err}");
        return ExitCode::from(1);
    }
    let race = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/race");
    if let Err(err) = logbat_ingest::run_ingest_race::<ingest_chunks::Chunks>("chunks", &race) {
        eprintln!("{err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
