use logbat::{pipeline_offsets, PIPELINE_CHUNK};
use logbat::{Error, Level, LevelFilter};

#[test]
fn rejects_empty_literals_before_emitting_any_offsets() {
    for input in [b"".as_slice(), b"hit\nmiss"] {
        for (include, exclude) in [
            (vec![b"hit".as_slice(), b""], vec![]),
            (vec![], vec![b"hit".as_slice(), b""]),
        ] {
            let mut offsets = vec![99];
            let result = pipeline_offsets(
                input,
                LevelFilter::all(),
                &include,
                &exclude,
                false,
                &mut offsets,
            );
            assert_eq!(result, Err(Error::EmptyNeedle));
            assert_eq!(offsets, [99]);
        }
    }
}

#[test]
fn combines_level_and_literals_across_chunk_edge() {
    let mut input = vec![b'A'; PIPELINE_CHUNK - 1];
    input.extend_from_slice(b"\r\n");
    let first = input.len() as u64;
    input.extend_from_slice(b"01-02 12:34:56.7 1 2 I tag: alpha\n");
    input.extend_from_slice(b"01-02 12:34:56.7 1 2 D tag: alpha\n");
    input.extend_from_slice(b"01-02 12:34:56.7 1 2 I tag: alpha HIDE\n");
    let final_line = input.len() as u64;
    input.extend_from_slice(b"raw ALPHA");
    let mut offsets = vec![42];
    pipeline_offsets(
        &input,
        LevelFilter::at_least(Level::Info),
        &[b"Alpha"],
        &[b"hide"],
        true,
        &mut offsets,
    )
    .unwrap();
    assert_eq!(offsets, [42, first, final_line]);
}

#[test]
fn dense_hits_and_cross_chunk_crlf_append_once_per_line() {
    let mut log = vec![b'a'; 8 * PIPELINE_CHUNK - 1];
    log.extend_from_slice(b"\r\nERROR\nskip Error\n\xffa");
    let mut offsets = vec![99];
    pipeline_offsets(
        &log,
        LevelFilter::all(),
        &[b"A", b"error"],
        &[b"SKIP"],
        true,
        &mut offsets,
    )
    .unwrap();
    let second = (8 * PIPELINE_CHUNK + 1) as u64;
    assert_eq!(offsets, [99, 0, second, second + 17]);
}

#[test]
fn level_threshold_keeps_raw_lines_but_exact_does_not() {
    let log = b"raw\n02-28 00:00:00.000  1  2 E tag     : error";
    let mut offsets = Vec::new();
    pipeline_offsets(
        log,
        LevelFilter::at_least(Level::Error),
        &[],
        &[],
        false,
        &mut offsets,
    )
    .unwrap();
    assert_eq!(offsets, [0, 4]);
    offsets.clear();
    pipeline_offsets(
        log,
        LevelFilter::exact(Level::Error),
        &[],
        &[],
        false,
        &mut offsets,
    )
    .unwrap();
    assert_eq!(offsets, [4]);
}
