use std::hint::black_box;

use logbat::pipeline_offsets;
use logbat_types::{
    append_threadtime, sample_from_elapsed, time_ns, write_report, Level, LevelFilter, Machine,
    Newline, SEED_BENCH,
};

fn main() {
    let machine = Machine::current();
    let mut samples = Vec::new();
    let mut corpus = Vec::new();
    append_threadtime(&mut corpus, 1_100_000, SEED_BENCH, 11, Newline::Mixed);
    for (label, bytes) in [
        ("64B", 64),
        ("4KiB", 4096),
        ("8MiB", 8 << 20),
        ("64MiB", 64 << 20),
    ] {
        let input = &corpus[..bytes];
        let lines = input.iter().filter(|&&byte| byte == b'\n').count()
            + usize::from(input.last() != Some(&b'\n'));
        let iters = if input.len() >= 32 * 1024 * 1024 {
            3
        } else if input.len() >= 1024 * 1024 {
            5
        } else {
            50
        };
        let mut out = Vec::new();
        let elapsed = time_ns(1, iters, || {
            out.clear();
            pipeline_offsets(
                black_box(input),
                LevelFilter::at_least(Level::Info),
                &[b"Caught"],
                &[b"alpha"],
                false,
                &mut out,
            )
            .expect("pipeline");
            black_box(out.len());
        });
        let mut sample = sample_from_elapsed(
            "pipeline",
            "scan-parse-filter",
            bytes as u64,
            lines as u64,
            iters,
            elapsed,
            "detect-once",
            &format!(
                "{label}: fused serial path, chunk 1MiB, include Caught, exclude alpha, level>=I"
            ),
        );
        sample.alloc_bytes = Some((out.capacity() * std::mem::size_of::<u64>()) as u64);
        match bytes {
            64 => sample.short64_ns = Some(sample.latency_ns),
            4096 => sample.short4k_ns = Some(sample.latency_ns),
            _ => {}
        }
        samples.push(sample);
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &machine, &samples).expect("write report");
    println!("wrote {}", path.display());
}
