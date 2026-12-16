use logbat::{pipeline_offsets, LevelFilter};

fn main() -> Result<(), logbat::Error> {
    let log = b"ok\r\nERROR: timeout\nERROR: ignored\n";
    let mut offsets = Vec::new();
    pipeline_offsets(
        log,
        LevelFilter::all(),
        &[b"error"],
        &[b"ignored"],
        true,
        &mut offsets,
    )?;
    assert_eq!(offsets, [4]);
    for offset in offsets {
        let tail = &log[offset as usize..];
        let line = match tail.iter().position(|&b| b == b'\n') {
            Some(i) => tail[..i].strip_suffix(b"\r").unwrap_or(&tail[..i]),
            None => tail,
        };
        println!("{offset}  {}", String::from_utf8_lossy(line));
    }
    Ok(())
}
