// Force both raw and index segments to disk even on small, reproducible traces.
use logbat_session::backend::*;
use std::{env, path::PathBuf, time::Instant};

fn main() -> Result<()> {
    let path = PathBuf::from(env::args().nth(1).unwrap());
    let backend = Backend::new(Options {
        storage: Storage::Disk(env::temp_dir()),
        ..Options::default()
    })?;
    let rev = backend.start_open(&[path], None)?.wait()?;
    let snap = backend.snapshot(rev)?;
    let pane = snap.read_pane(ReadScope::Full)?;
    assert!(backend.usage().disk > 0);
    println!("rows,round,direction,ns");
    for round in 0..=5 {
        for forward in [round % 2 == 0, round % 2 != 0] {
            let mut seen = 0;
            let start = Instant::now();
            let hit = pane.find_matching(None, forward, |raw| {
                seen += 1;
                raw.starts_with(b"missing:")
            })?;
            let elapsed = start.elapsed().as_nanos();
            assert!(hit.is_none());
            assert_eq!(seen, pane.len());
            if round > 0 {
                let direction = if forward { "next" } else { "prev" };
                println!("{seen},{round},{direction},{elapsed}");
            }
        }
    }
    Ok(())
}
