use std::path::PathBuf;
use std::process::ExitCode;

use logbat_follow::run_follow_race;
use logbat_follow_sparse::FollowStore;

fn main() -> ExitCode {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");
    match run_follow_race::<FollowStore>("sparse", &dir) {
        Ok(score) => {
            let per_line = score.raw_lines.saturating_mul(8);
            println!(
                "score_ns={} open_ns={} filter_ns={} window_ns={} random_ns={} poll_ns={} index_bytes={} per_line_u64={} resident={} raw_lines={}",
                score.score_ns,
                score.open_ns,
                score.filter_ns,
                score.window_ns,
                score.random_ns,
                score.poll_ns,
                score.index_bytes,
                per_line,
                score.resident,
                score.raw_lines
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("race failed: {err}");
            ExitCode::from(1)
        }
    }
}
