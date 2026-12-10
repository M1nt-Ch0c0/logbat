use std::fs;
use std::io::{self, Write};
use std::path::Path;

use logbat_types::Machine;

use crate::RaceSample;

pub fn write_race(path: &Path, machine: &Machine, sample: &RaceSample) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = fs::File::create(path)?;
    writeln!(f, "{{")?;
    writeln!(f, "  \"name\": \"{}\",", esc(&sample.name))?;
    writeln!(f, "  \"cpu\": \"{}\",", esc(&machine.cpu_brand))?;
    writeln!(f, "  \"target\": \"{}\",", esc(&machine.target))?;
    writeln!(f, "  \"rustc\": \"{}\",", esc(&machine.rustc))?;
    writeln!(f, "  \"bytes\": {},", sample.bytes)?;
    writeln!(f, "  \"raw_lines\": {},", sample.raw_lines)?;
    writeln!(f, "  \"kept_after_first\": {},", sample.kept_after_first)?;
    writeln!(f, "  \"index_bytes\": {},", sample.index_bytes)?;
    writeln!(f, "  \"threads\": {},", sample.threads)?;
    writeln!(f, "  \"build_ns\": {},", sample.build_ns)?;
    writeln!(f, "  \"filter_ns\": {},", sample.filter_ns)?;
    writeln!(f, "  \"window_ns\": {},", sample.window_ns)?;
    writeln!(f, "  \"lookup_ns\": {},", sample.lookup_ns)?;
    writeln!(f, "  \"append_ns\": {},", sample.append_ns)?;
    writeln!(f, "  \"score_ns\": {}", sample.score_ns)?;
    writeln!(f, "}}")?;
    Ok(())
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}
