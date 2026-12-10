use std::path::PathBuf;

use logbat_backend::{race_buffers, run_race, write_race};
use logbat_columnar::ColumnarStore;
use logbat_types::Machine;

fn main() {
    let machine = Machine::current();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let (initial, extra) = race_buffers(64 << 20);
    let sample = run_race::<ColumnarStore>("columnar", initial, &extra);
    let path = root.join("data/results.json");
    write_race(&path, &machine, &sample).expect("write 64MiB");
    println!(
        "64MiB score_ns={} build_ns={} filter_ns={} window_ns={} append_ns={} lookup_ns={} index_bytes={} raw_lines={} threads={}",
        sample.score_ns,
        sample.build_ns,
        sample.filter_ns,
        sample.window_ns,
        sample.append_ns,
        sample.lookup_ns,
        sample.index_bytes,
        sample.raw_lines,
        sample.threads
    );

    let (initial, extra) = race_buffers(8 << 20);
    let sample8 = run_race::<ColumnarStore>("columnar", initial, &extra);
    let path8 = root.join("data/results-8mib.json");
    write_race(&path8, &machine, &sample8).expect("write 8MiB");
    println!(
        "8MiB score_ns={} build_ns={} filter_ns={} window_ns={} append_ns={} lookup_ns={} index_bytes={} raw_lines={}",
        sample8.score_ns,
        sample8.build_ns,
        sample8.filter_ns,
        sample8.window_ns,
        sample8.append_ns,
        sample8.lookup_ns,
        sample8.index_bytes,
        sample8.raw_lines
    );
}
