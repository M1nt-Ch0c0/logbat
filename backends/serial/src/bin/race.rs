//! 对照方案的竞速。名称 `serial`。64MiB 写 `data/results.json`，8MiB 写 `data/results-8mib.json`。

use std::path::PathBuf;

use logbat_backend::{race_buffers, run_race, write_race};
use logbat_serial::SerialStore;
use logbat_types::Machine;

fn main() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let machine = Machine::current();
    run_one(&manifest, &machine, 64 * 1024 * 1024, "data/results.json");
    run_one(&manifest, &machine, 8 * 1024 * 1024, "data/results-8mib.json");
}

fn run_one(manifest: &std::path::Path, machine: &Machine, bytes: usize, rel: &str) {
    let (initial, extra) = race_buffers(bytes);
    let sample = run_race::<SerialStore>("serial", initial, &extra);
    let path = manifest.join(rel);
    write_race(&path, machine, &sample).expect("write race");
    println!(
        "name={name} file={file} bytes={bytes} raw_lines={raw_lines} kept_after_first={kept} index_bytes={index_bytes} threads={threads} build_ns={build_ns} filter_ns={filter_ns} window_ns={window_ns} lookup_ns={lookup_ns} append_ns={append_ns} score_ns={score_ns}",
        name = sample.name,
        file = path.display(),
        bytes = sample.bytes,
        raw_lines = sample.raw_lines,
        kept = sample.kept_after_first,
        index_bytes = sample.index_bytes,
        threads = sample.threads,
        build_ns = sample.build_ns,
        filter_ns = sample.filter_ns,
        window_ns = sample.window_ns,
        lookup_ns = sample.lookup_ns,
        append_ns = sample.append_ns,
        score_ns = sample.score_ns,
    );
}
