use std::path::PathBuf;
use std::process::ExitCode;

use follow_mmap::MmapStore;

fn main() -> ExitCode {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");
    match logbat_follow::run_follow_race::<MmapStore>("mmap", &dir) {
        Ok(score) => {
            println!(
                "score_ns={} open_ns={} filter_ns={} window_ns={} random_ns={} poll_ns={} index_bytes={} resident={} raw_lines={}",
                score.score_ns,
                score.open_ns,
                score.filter_ns,
                score.window_ns,
                score.random_ns,
                score.poll_ns,
                score.index_bytes,
                score.resident,
                score.raw_lines
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("race failed: {err}");
            ExitCode::FAILURE
        }
    }
}
