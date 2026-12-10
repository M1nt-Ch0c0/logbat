use std::env;
use std::path::PathBuf;

use logbat_backend::{race_buffers, run_race, write_race};
use logbat_shards::ShardStore;
use logbat_types::Machine;

fn main() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let machine = Machine::current();
    let write = env::var_os("LOGBAT_SHARD_NO_WRITE").is_none();
    let jobs = [(64usize << 20, "results.json"), (8usize << 20, "results-8mib.json")];
    for (len, name) in jobs {
        let (initial, extra) = race_buffers(len);
        let sample = run_race::<ShardStore>("shards", initial, &extra);
        println!(
            "{name} threads={} score_ns={} build_ns={} filter_ns={} window_ns={} lookup_ns={} append_ns={} raw_lines={} index_bytes={} bytes={}",
            sample.threads,
            sample.score_ns,
            sample.build_ns,
            sample.filter_ns,
            sample.window_ns,
            sample.lookup_ns,
            sample.append_ns,
            sample.raw_lines,
            sample.index_bytes,
            sample.bytes
        );
        if write {
            let path = manifest.join("data").join(name);
            write_race(&path, &machine, &sample).expect("write race");
        }
    }
}
