use logbat::{pipeline_offsets, PIPELINE_CHUNK};
use logbat_types::{Error, Level, LevelFilter};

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
