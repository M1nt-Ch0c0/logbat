//! 64MiB 和 8MiB 各跑一次竞速脚本，写出 `data/results.json`。

use std::path::PathBuf;

use logbat_backend::{race_buffers, run_race, write_race};
use logbat_types::Machine;

use blocks::BlockStore;

fn main() {
    let machine = Machine::current();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    run_one(&machine, &root, 64 << 20, "data/results.json");
    run_one(&machine, &root, 8 << 20, "data/results-8mib.json");
}

fn run_one(machine: &Machine, root: &std::path::Path, min_len: usize, rel: &str) {
    let (initial, extra) = race_buffers(min_len);
    let sample = run_race::<BlockStore>("blocks", initial, &extra);
    let path = root.join(rel);
    write_race(&path, machine, &sample).expect("write race");
    println!(
        "file={rel} bytes={} raw_lines={} kept_after_first={} index_bytes={} threads={} build_ns={} filter_ns={} window_ns={} lookup_ns={} append_ns={} score_ns={}",
        sample.bytes,
        sample.raw_lines,
        sample.kept_after_first,
        sample.index_bytes,
        sample.threads,
        sample.build_ns,
        sample.filter_ns,
        sample.window_ns,
        sample.lookup_ns,
        sample.append_ns,
        sample.score_ns
    );
}
