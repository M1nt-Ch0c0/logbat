use std::path::PathBuf;
use std::process::ExitCode;

use logbat_fuse::run_fuse_race;
use logbat_fuse_incremental::Store;

fn main() -> ExitCode {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");
    match run_fuse_race::<Store>("incremental", &dir) {
        Ok(score) => {
            println!(
                "score_ns={} open_ns={} filter_ns={} regex_ns={} window_ns={} poll_ns={} index_bytes={} resident={} threads={} raw_lines={}",
                score.score_ns,
                score.open_ns,
                score.filter_ns,
                score.regex_ns,
                score.window_ns,
                score.poll_ns,
                score.index_bytes,
                score.resident,
                score.threads,
                score.raw_lines
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(1)
        }
    }
}
