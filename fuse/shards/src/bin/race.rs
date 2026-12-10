use std::path::PathBuf;

use fuse_shards::Shards;
use logbat_fuse::run_fuse_race;

fn main() {
    std::env::set_var("FUSE_POLL_LOG", "1");
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");
    match run_fuse_race::<Shards>("shards", &dir) {
        Ok(score) => {
            println!(
                "score_ns={} open_ns={} filter_ns={} regex_ns={} window_ns={} poll_ns={} threads={} index_bytes={} resident={} raw_lines={}",
                score.score_ns,
                score.open_ns,
                score.filter_ns,
                score.regex_ns,
                score.window_ns,
                score.poll_ns,
                score.threads,
                score.index_bytes,
                score.resident,
                score.raw_lines
            );
        }
        Err(err) => {
            eprintln!("race failed: {err}");
            std::process::exit(1);
        }
    }
}
