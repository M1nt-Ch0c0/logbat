use std::hint::black_box;

use logbat::pipeline_offsets;
use logbat_types::{
    append_threadtime, sample_from_elapsed, time_ns, write_report, Level, LevelFilter, Machine,
    Newline, SEED_BENCH,
};

fn main() {
    let machine = Machine::current();
    let mut samples = Vec::new();
    for &(label, lines) in &[("64B-ish", 1u32), ("4k-ish", 40), ("8MiB", 80_000), ("64MiB", 640_000)]
    {
        let mut input = Vec::new();
        append_threadtime(&mut input, lines, SEED_BENCH, 11, Newline::Mixed);
        let bytes = input.len() as u64;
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
            let n = pipeline_offsets(
                black_box(&input),
                LevelFilter::at_least(Level::Info),
                &[b"Caught"],
                &[b"alpha"],
                false,
                &mut out,
            )
            .expect("pipeline");
            black_box(n);
            black_box(out.len());
        });
        let mut sample = sample_from_elapsed(
            "pipeline",
            "scan-parse-filter",
            bytes,
            u64::from(lines),
            iters,
            elapsed,
            "detect-once",
            &format!("{label}: fused serial path, chunk 1MiB, include Caught, exclude alpha, level>=I"),
        );
        sample.alloc_bytes = Some((out.capacity() * std::mem::size_of::<u64>()) as u64);
        if input.len() <= 256 {
            sample.short64_ns = Some(sample.latency_ns);
        }
        samples.push(sample);
    }
    let short = measure_short(64);
    let short4 = measure_short(4096);
    if let Some(s) = samples.iter_mut().find(|s| s.input_bytes > 1024 * 1024) {
        s.short64_ns = Some(short);
        s.short4k_ns = Some(short4);
    }
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &machine, &samples).expect("write report");
    println!("wrote {}", path.display());
}

fn measure_short(target: usize) -> f64 {
    let mut input = Vec::new();
    let mut lines = 1u32;
    while input.len() < target {
        input.clear();
        append_threadtime(&mut input, lines, SEED_BENCH, 0, Newline::Lf);
        lines = lines.saturating_mul(2).max(lines + 1);
        if lines > 10_000 {
            break;
        }
    }
    let mut out = Vec::new();
    let elapsed = time_ns(10, 100, || {
        out.clear();
        black_box(
            pipeline_offsets(
                black_box(&input),
                LevelFilter::at_least(Level::Info),
                &[b"Caught"],
                &[b"alpha"],
                false,
                &mut out,
            )
            .expect("pipeline"),
        );
    });
    elapsed as f64 / 100.0
}
