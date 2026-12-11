use logbat_session::backend::*;
use std::{
    fs,
    io::Write,
    path::PathBuf,
    time::{Duration, Instant},
};

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = match std::env::var_os("LOGBAT_BENCH_FILE") {
        Some(path) => PathBuf::from(path),
        None => {
            let path = dir.path().join("threadtime.log");
            let mut out = std::io::BufWriter::new(fs::File::create(&path)?);
            for i in 0..100_000 {
                writeln!(out, "{}", logbat_format::race_line(i))?;
            }
            out.flush()?;
            path
        }
    };
    let memory = std::env::var("LOGBAT_BENCH_MEMORY_MIB")
        .ok()
        .map(|s| s.parse::<u64>())
        .transpose()?
        .unwrap_or(16)
        << 20;
    let b = Backend::new(Options {
        limits: Limits {
            memory,
            working: memory / 2,
            ..Default::default()
        },
        storage: Storage::Auto(dir.path().join("cache")),
        settings: Settings {
            format: NamedFormat::threadtime(),
            ..Default::default()
        },
        ..Default::default()
    })?;
    let start = Instant::now();
    let job = b.start_open(&[path.clone()], None)?;
    loop {
        match job.preview(0, PageLimits::default())? {
            PageResult::Pending { notification, .. } => {
                b.wait_change(notification, Duration::from_secs(10));
            }
            PageResult::Page { .. } | PageResult::End { .. } => break,
        }
    }
    let first = start.elapsed();
    let rev = job.wait()?;
    let complete = start.elapsed();
    let total = b.status().rows;
    let filter = Instant::now();
    let rev = b.set_view(
        rev.session,
        1,
        ViewSpec {
            min_level: Some(b'I'),
            ..Default::default()
        },
    )?;
    let filter = filter.elapsed();
    let kept = b.status().matches;
    let mut samples = Vec::new();
    let mut state = 1u64;
    for _ in 0..100 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let rank = state % kept.max(1);
        let sample = Instant::now();
        std::hint::black_box(b.page(
            rev,
            rank,
            PageLimits {
                rows: 20,
                bytes: 1 << 20,
            },
        )?);
        samples.push(sample.elapsed().as_micros());
    }
    samples.sort_unstable();
    let key = b.add_source(rev.session, "live")?;
    let first_append = Instant::now();
    b.submit(
        rev.session,
        key,
        1,
        Batch::Data {
            offset: 0,
            bytes: b"before",
        },
    )?;
    std::hint::black_box(b.page(b.status().revision, kept, PageLimits::default())?);
    let first_append = first_append.elapsed();
    let block = b"more text\n".repeat(1000);
    let ingest = Instant::now();
    let mut offset = 6;
    for seq in 2..=101 {
        b.submit(
            rev.session,
            key,
            seq,
            Batch::Data {
                offset,
                bytes: &block,
            },
        )?;
        offset += block.len() as u64;
    }
    let ingest = ingest.elapsed();
    b.set_view(rev.session, 2, ViewSpec::default())?;
    let long = b.add_source(rev.session, "long line")?;
    let part = vec![b'x'; 256];
    let long_start = Instant::now();
    for n in 0..256 {
        b.submit(
            rev.session,
            long,
            n + 1,
            Batch::Data {
                offset: n * 256,
                bytes: &part,
            },
        )?;
    }
    b.submit(rev.session, long, 257, Batch::Finish)?;
    let long_time = long_start.elapsed();
    let usage = b.usage();
    let status = b.status();
    let rss = fs::read_to_string("/proc/self/status").ok().and_then(|s| {
        s.lines()
            .find(|l| l.starts_with("VmHWM:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse::<u64>().ok())
    });
    println!(
        "{}",
        serde_json::json!({"input_bytes":fs::metadata(path)?.len(),"rows":total,"matches":kept,"memory_limit":memory,
        "first_page_us":first.as_micros(),"open_us":complete.as_micros(),"filter_us":filter.as_micros(),
        "page20_p50_us":samples[49],"page20_p95_us":samples[94],"append_to_page_us":first_append.as_micros(),
        "input_bytes_per_s":(offset-6) as f64/ingest.as_secs_f64(),"longest_writer_wait_us":status.longest_input_pause.as_micros(),
        "resident_bytes":usage.memory(),"disk_bytes":usage.disk,"reserved_memory":usage.reserved_memory,"long_tail_256_batches_us":long_time.as_micros(),"peak_rss_kib":rss})
    );
    Ok(())
}
