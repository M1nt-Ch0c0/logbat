use logbat_session::backend::*;
use std::time::{Duration, Instant};
use std::{error, path::PathBuf};

type BenchResult<T> = std::result::Result<T, Box<dyn error::Error>>;
const SEED: u64 = 0xcbf29ce484222325;
const PRIME: u64 = 1099511628211;

struct Cells {
    id: u64,
    columns: Vec<String>,
}

// LogNote's column view displays an unsplittable row verbatim in its Log column.
fn cells(snapshot: Option<&Snapshot>, rows: Vec<DisplayRow>) -> BenchResult<Vec<Cells>> {
    rows.into_iter()
        .map(|row| {
            let columns = if row.columns.len() == 7 {
                row.columns
            } else {
                let mut out = vec![String::new(); 6];
                out.push(snapshot.ok_or("missing snapshot for raw fallback")?.line_text(row.id)?);
                out
            };
            Ok(Cells {
                id: row.id.sequence,
                columns,
            })
        })
        .collect()
}

fn digest(mut h: u64, rows: &[Cells]) -> u64 {
    for row in rows {
        h = (h ^ row.id).wrapping_mul(PRIME);
        for cell in &row.columns {
            for &byte in cell.as_bytes() {
                h = (h ^ u64::from(byte)).wrapping_mul(PRIME);
            }
            h = (h ^ 256).wrapping_mul(PRIME);
        }
    }
    h
}

fn measure(
    path: &PathBuf,
    memory: u64,
    total: u64,
    kept: u64,
    delay_ms: u64,
    report: bool,
) -> BenchResult<()> {
    let backend = Backend::new(Options {
        settings: Settings {
            format: NamedFormat::threadtime(),
            ..Default::default()
        },
        storage: Storage::Auto(std::env::temp_dir()),
        limits: Limits {
            memory,
            working: memory / 2,
            ..Default::default()
        },
        ..Default::default()
    })?;
    let start = Instant::now();
    let job = backend.start_open(std::slice::from_ref(path), None)?;
    let (first_rows, prefix_time, first_time, (r, complete_time)) = std::thread::scope(|scope| -> BenchResult<_> {
        let completion = scope.spawn(|| job.wait().map(|r| (r, start.elapsed())));
        let rows = loop {
            let notice = backend.status().notification;
            match job.preview(0, PageLimits::default())? {
                PageResult::Page { rows, .. } if rows.len() as u64 == total.min(200) => break rows,
                _ => {
                    backend.wait_change(notice, Duration::from_secs(5));
                }
            }
        };
        let prefix = start.elapsed();
        // Preview exposes parsed fields. Raw text for short rows requires a committed snapshot.
        let snapshot = if rows.iter().any(|row| row.columns.len() != 7) {
            Some(backend.snapshot(job.wait()?)?)
        } else {
            None
        };
        let data = cells(snapshot.as_ref(), rows)?;
        Ok((data, prefix, start.elapsed(), completion.join().unwrap()?))
    })?;
    assert_eq!(backend.status().rows, total);
    let first_hash = digest(SEED, &first_rows);
    std::thread::sleep(Duration::from_millis(delay_ms));
    let change = Instant::now();
    let r = backend.set_view(
        r.session,
        1,
        ViewSpec {
            min_level: Some(b'I'),
            ..Default::default()
        },
    )?;
    let filter_time = change.elapsed();
    assert_eq!(backend.status().matches, kept);

    let snap = backend.snapshot(r)?;
    let mut state = 1u64;
    let mut times = Vec::with_capacity(100);
    let mut page_hash = SEED;
    for _ in 0..100 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let rank = state % kept;
        let before = Instant::now();
        let PageResult::Page { rows, .. } = snap.page(
            rank,
            PageLimits {
                rows: 20,
                bytes: 1 << 20,
            },
        )?
        else {
            return Err("missing random page".into());
        };
        let data = cells(Some(&snap), rows)?;
        times.push(before.elapsed().as_nanos());
        page_hash = digest(page_hash, &data);
    }
    let mut row_hash = SEED;
    let mut rank = 0;
    while rank < kept {
        let PageResult::Page { rows, next, .. } = snap.page(
            rank,
            PageLimits {
                rows: 256,
                bytes: 1 << 20,
            },
        )?
        else {
            return Err("missing filtered rows".into());
        };
        for row in rows {
            row_hash = (row_hash ^ row.id.sequence).wrapping_mul(PRIME);
        }
        rank = next;
    }
    times.sort_unstable();
    if report {
        println!("PREFIX {}", prefix_time.as_nanos());
        println!(
            "RESULT {total} {kept} {} {} {} {} {} {row_hash} {page_hash} {first_hash}",
            first_time.as_nanos(),
            complete_time.as_nanos(),
            filter_time.as_nanos(),
            times[49],
            times[94]
        );
    }
    Ok(())
}

fn main() -> BenchResult<()> {
    let args: Vec<_> = std::env::args().collect();
    let path = PathBuf::from(&args[1]);
    let total = args[2].parse()?;
    let kept = args[3].parse()?;
    let delay = args[4].parse()?;
    let memory = args[5].parse::<u64>()? << 20;
    measure(&path, memory, total, kept, 0, false)?;
    measure(&path, memory, total, kept, delay, true)
}
