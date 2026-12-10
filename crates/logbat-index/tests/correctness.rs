//! 行索引正确性。期望来自测试里的 `Vec<LineSpan>`，不调用任何索引的构建结果当答案。

use logbat_index::{AosIndex, ChunkedIndex, DefaultIndex, SoaIndex, CHUNK_LINES};
use logbat_types::{Error, LineIndex, LineSpan, XorShift64, SEED_DIFF};

const FIVE_GIB: u64 = 5 * 1024 * 1024 * 1024;

fn push(lines: &mut Vec<LineSpan>, pos: &mut u64, content_len: u64, term: u8) {
    lines.push(LineSpan::new(*pos, *pos + content_len, term));
    *pos += content_len + u64::from(term);
}

fn build_all(lines: &[LineSpan]) -> (AosIndex, SoaIndex, ChunkedIndex) {
    let aos = AosIndex::build(lines).unwrap();
    let soa = SoaIndex::build(lines).unwrap();
    let chunked = ChunkedIndex::build(lines).unwrap();
    (aos, soa, chunked)
}

/// 线性扫描。空行（跨度为 0）没有任何偏移属于它。
fn oracle_at(lines: &[LineSpan], offset: u64) -> Result<u64, Error> {
    if lines.is_empty() {
        return Err(Error::OutOfRange {
            requested: offset,
            len: 0,
        });
    }
    let origin = lines[0].content.start;
    let stream_end = lines.last().unwrap().next_start();
    if offset < origin || offset >= stream_end {
        return Err(Error::OutOfRange {
            requested: offset,
            len: stream_end,
        });
    }
    for (i, line) in lines.iter().enumerate() {
        if offset < line.next_start() {
            return Ok(i as u64);
        }
    }
    Err(Error::OutOfRange {
        requested: offset,
        len: stream_end,
    })
}

fn assert_agrees(lines: &[LineSpan], idx: &dyn LineIndex) {
    assert_eq!(idx.line_count(), lines.len() as u64);
    if lines.is_empty() {
        assert_eq!(
            idx.line_span(0),
            Err(Error::OutOfRange {
                requested: 0,
                len: 0
            })
        );
        assert_eq!(
            idx.line_at_offset(0),
            Err(Error::OutOfRange {
                requested: 0,
                len: 0
            })
        );
        let mut out = vec![LineSpan::new(9, 9, 0)];
        idx.spans(0, 0, &mut out).unwrap();
        assert_eq!(out, vec![LineSpan::new(9, 9, 0)]);
        return;
    }
    for (i, line) in lines.iter().enumerate() {
        assert_eq!(idx.line_span(i as u64).unwrap(), *line, "span {i}");
        let start = line.content.start;
        let next = line.next_start();
        if next > start {
            assert_eq!(idx.line_at_offset(start).unwrap(), i as u64, "start {i}");
            assert_eq!(idx.line_at_offset(next - 1).unwrap(), i as u64, "last {i}");
            if line.content.end > start {
                let mid = start + (line.content.end - start) / 2;
                assert_eq!(idx.line_at_offset(mid).unwrap(), i as u64, "mid {i}");
            }
            if line.terminator_len == 2 {
                assert_eq!(idx.line_at_offset(next - 2).unwrap(), i as u64, "cr {i}");
            }
        } else {
            assert_eq!(
                idx.line_at_offset(start),
                Err(Error::OutOfRange {
                    requested: start,
                    len: next
                })
            );
        }
    }
    let origin = lines[0].content.start;
    let stream_end = lines.last().unwrap().next_start();
    assert_eq!(
        idx.line_at_offset(stream_end),
        Err(Error::OutOfRange {
            requested: stream_end,
            len: stream_end
        })
    );
    if origin > 0 {
        assert_eq!(
            idx.line_at_offset(origin - 1),
            Err(Error::OutOfRange {
                requested: origin - 1,
                len: stream_end
            })
        );
    }
    assert_eq!(
        idx.line_span(lines.len() as u64),
        Err(Error::OutOfRange {
            requested: lines.len() as u64,
            len: lines.len() as u64
        })
    );
}

fn assert_all(lines: &[LineSpan]) {
    let (aos, soa, chunked) = build_all(lines);
    assert_agrees(lines, &aos);
    assert_agrees(lines, &soa);
    assert_agrees(lines, &chunked);
}

fn assert_bad(lines: &[LineSpan], line: u64) {
    let err = Error::BadLine { line };
    assert_eq!(AosIndex::build(lines).unwrap_err(), err);
    assert_eq!(SoaIndex::build(lines).unwrap_err(), err);
    assert_eq!(ChunkedIndex::build(lines).unwrap_err(), err);
}

fn corpus(n: usize, seed: u64, origin: u64) -> Vec<LineSpan> {
    let mut rng = XorShift64::new(seed);
    let mut pos = origin;
    let mut lines = Vec::with_capacity(n);
    for i in 0..n {
        let content_len = 1 + u64::from(rng.gen(200));
        let term = if i + 1 == n {
            0
        } else if i % 2 == 0 {
            1
        } else {
            2
        };
        push(&mut lines, &mut pos, content_len, term);
    }
    lines
}

#[test]
fn empty_index() {
    assert_all(&[]);
    assert_eq!(AosIndex::build(&[]).unwrap().index_bytes(), 0);
    assert_eq!(SoaIndex::build(&[]).unwrap().index_bytes(), 0);
    assert_eq!(ChunkedIndex::build(&[]).unwrap().index_bytes(), 0);
}

#[test]
fn one_and_two_lines() {
    let mut pos = 0u64;
    let mut one = Vec::new();
    push(&mut one, &mut pos, 4, 0);
    assert_all(&one);

    pos = 20;
    let mut lone_lf = Vec::new();
    push(&mut lone_lf, &mut pos, 0, 1);
    assert_all(&lone_lf);

    pos = 100;
    let mut two = Vec::new();
    push(&mut two, &mut pos, 4, 2);
    push(&mut two, &mut pos, 3, 0);
    assert_all(&two);
    let idx = SoaIndex::build(&two).unwrap();
    assert_eq!(idx.line_at_offset(104).unwrap(), 0);
    assert_eq!(idx.line_at_offset(105).unwrap(), 0);
    assert_eq!(idx.line_at_offset(106).unwrap(), 1);
}

#[test]
fn empty_last_line_has_no_offset() {
    let mut pos = 0u64;
    let mut lines = Vec::new();
    push(&mut lines, &mut pos, 5, 1);
    push(&mut lines, &mut pos, 0, 0);
    assert_all(&lines);
}

#[test]
fn bad_lines_rejected() {
    assert_bad(&[LineSpan::new(0, 3, 3)], 0);
    assert_bad(&[LineSpan::new(0, 3, 0), LineSpan::new(3, 4, 0)], 0);
    assert_bad(&[LineSpan::new(0, 3, 1), LineSpan::new(5, 6, 0)], 1);
    assert_bad(&[LineSpan::new(0, 3, 1), LineSpan::new(2, 6, 0)], 1);
    assert_bad(&[LineSpan::new(10, 4, 1)], 0);
    assert_bad(&[LineSpan::new(u64::MAX - 1, u64::MAX - 1, 2)], 0);
    let ok = [LineSpan::new(40, 42, 0)];
    assert_all(&ok);
}

#[test]
fn gap_wider_than_u32_is_not_truncated() {
    let lines = [
        LineSpan::new(0, FIVE_GIB - 1, 1),
        LineSpan::new(FIVE_GIB, FIVE_GIB + 16, 0),
    ];
    assert_eq!(
        ChunkedIndex::build(&lines).unwrap_err(),
        Error::GapTooWide { line: 0 }
    );
    let aos = AosIndex::build(&lines).unwrap();
    let soa = SoaIndex::build(&lines).unwrap();
    assert_eq!(aos.line_span(0).unwrap(), lines[0]);
    assert_eq!(soa.line_span(1).unwrap(), lines[1]);
    assert_eq!(aos.line_at_offset(FIVE_GIB - 1).unwrap(), 0);
    assert_eq!(soa.line_at_offset(FIVE_GIB).unwrap(), 1);
    assert_eq!(aos.line_at_offset(FIVE_GIB + 1).unwrap(), 1);
    assert_eq!(soa.line_at_offset(FIVE_GIB + 1).unwrap(), 1);
    let end = FIVE_GIB + 16;
    assert_eq!(
        aos.line_at_offset(end),
        Err(Error::OutOfRange {
            requested: end,
            len: end
        })
    );
}

#[test]
fn span_of_exactly_u32_max_is_kept() {
    let span = u32::MAX as u64;
    let lines = [
        LineSpan::new(0, span - 1, 1),
        LineSpan::new(span, span + 4, 0),
    ];
    assert_all(&lines);
    assert!(span + 4 > u32::MAX as u64);
}

#[test]
fn wide_chunk_when_sum_exceeds_u32() {
    let mut pos = 100u64;
    let mut lines = Vec::new();
    for i in 0..3 {
        let term = if i == 2 { 0 } else { 1 };
        push(&mut lines, &mut pos, 2_000_000_000 - u64::from(term), term);
    }
    assert!(lines.last().unwrap().next_start() > u32::MAX as u64);
    assert_all(&lines);
    let off = lines[2].content.start + 10;
    assert_eq!(oracle_at(&lines, off).unwrap(), 2);
    assert_eq!(
        ChunkedIndex::build(&lines)
            .unwrap()
            .line_at_offset(off)
            .unwrap(),
        2
    );
}

#[test]
fn chunk_boundary_lines() {
    assert_eq!(CHUNK_LINES, 1024);
    let lines = corpus(CHUNK_LINES + 2, SEED_DIFF, 17);
    assert_all(&lines);
    let (aos, soa, chunked) = build_all(&lines);
    for &i in &[1023u64, 1024, 1025] {
        let expect = lines[i as usize];
        assert_eq!(aos.line_span(i).unwrap(), expect);
        assert_eq!(soa.line_span(i).unwrap(), expect);
        assert_eq!(chunked.line_span(i).unwrap(), expect);
        let off = expect.next_start() - 1;
        assert_eq!(oracle_at(&lines, off).unwrap(), i);
        assert_eq!(chunked.line_at_offset(off).unwrap(), i);
        assert_eq!(aos.line_at_offset(expect.content.start).unwrap(), i);
    }
}

#[test]
fn second_chunk_can_be_wide_while_first_is_not() {
    let mut pos = 0u64;
    let mut lines = Vec::new();
    for _ in 0..CHUNK_LINES {
        push(&mut lines, &mut pos, 10, 1);
    }
    push(&mut lines, &mut pos, 2_000_000_000 - 1, 1);
    push(&mut lines, &mut pos, 2_000_000_000 - 1, 1);
    push(&mut lines, &mut pos, 2_000_000_000, 0);
    assert_all(&lines);
    let chunked = ChunkedIndex::build(&lines).unwrap();
    let boundary = lines[CHUNK_LINES].content.start;
    assert_eq!(
        chunked.line_at_offset(boundary - 1).unwrap(),
        (CHUNK_LINES - 1) as u64
    );
    assert_eq!(
        chunked.line_at_offset(boundary).unwrap(),
        CHUNK_LINES as u64
    );
    let deep = lines[CHUNK_LINES + 1].content.start + 50;
    assert_eq!(
        chunked.line_at_offset(deep).unwrap(),
        oracle_at(&lines, deep).unwrap()
    );
}

#[test]
fn over_4gib_with_jumps_that_fit_u32() {
    let mut pos = 0u64;
    let mut lines = Vec::with_capacity(2000);
    for i in 0..2000 {
        let term = if i + 1 == 2000 {
            0
        } else if i % 2 == 0 {
            1
        } else {
            2
        };
        let span = 3_000_000u64;
        push(&mut lines, &mut pos, span - u64::from(term), term);
    }
    assert!(pos > 4 * 1024 * 1024 * 1024);
    assert!(pos > FIVE_GIB);
    assert_all(&lines);
    let (aos, soa, chunked) = build_all(&lines);
    for &off in &[4 * 1024 * 1024 * 1024, FIVE_GIB, pos - 1] {
        let expect = oracle_at(&lines, off).unwrap();
        assert_eq!(aos.line_at_offset(off).unwrap(), expect, "{off}");
        assert_eq!(soa.line_at_offset(off).unwrap(), expect, "{off}");
        assert_eq!(chunked.line_at_offset(off).unwrap(), expect, "{off}");
        assert_eq!(
            chunked.line_span(expect).unwrap(),
            lines[expect as usize]
        );
    }
    let default_idx = DefaultIndex::build(&lines).unwrap();
    assert_eq!(
        default_idx.line_at_offset(FIVE_GIB + 1).unwrap(),
        oracle_at(&lines, FIVE_GIB + 1).unwrap()
    );
}

#[test]
fn spans_batch_matches_each_line() {
    let lines = corpus(4_000, SEED_DIFF, 8);
    let (aos, soa, chunked) = build_all(&lines);
    for idx in [&aos as &dyn LineIndex, &soa, &chunked] {
        for start in [0u64, 20, 1000, 1020, 3000] {
            let mut out = Vec::new();
            idx.spans(start, start + 1000, &mut out).unwrap();
            assert_eq!(out.len(), 1000);
            for (k, span) in out.iter().enumerate() {
                let line = start + k as u64;
                assert_eq!(*span, lines[line as usize]);
                assert_eq!(idx.line_span(line).unwrap(), *span);
            }
        }
        let mut kept = vec![LineSpan::new(1, 1, 0)];
        idx.spans(3, 5, &mut kept).unwrap();
        assert_eq!(kept[0], LineSpan::new(1, 1, 0));
        assert_eq!(kept.len(), 3);
        assert_eq!(
            idx.spans(5, 4, &mut Vec::new()),
            Err(Error::InvertedRange { start: 5, end: 4 })
        );
        assert_eq!(
            idx.spans(3999, 4001, &mut Vec::new()),
            Err(Error::OutOfRange {
                requested: 4001,
                len: 4000
            })
        );
        let mut empty = Vec::new();
        idx.spans(4000, 4000, &mut empty).unwrap();
        assert!(empty.is_empty());
    }
}

#[test]
fn seeded_diff_against_linear_oracle() {
    const N: usize = 100_000;
    const QUERIES: usize = 10_000;
    let lines = corpus(N, SEED_DIFF, 12_345);
    assert_eq!(lines.last().unwrap().terminator_len, 0);
    assert_ne!(lines[0].terminator_len, lines[1].terminator_len);
    let (aos, soa, chunked) = build_all(&lines);
    let indexes: [&dyn LineIndex; 3] = [&aos, &soa, &chunked];
    for idx in indexes {
        assert_agrees(&lines, idx);
    }

    let mut rng = XorShift64::new(SEED_DIFF ^ 0x9E37_79B9_7F4A_7C15);
    let origin = lines[0].content.start;
    let stream_end = lines.last().unwrap().next_start();
    let width = stream_end - origin;
    for k in 0..QUERIES {
        let line_no = u64::from(rng.gen(N as u32));
        for idx in indexes {
            assert_eq!(idx.line_span(line_no).unwrap(), lines[line_no as usize]);
        }

        let offset = if k % 5 == 0 {
            let line = &lines[line_no as usize];
            if line.terminator_len == 0 {
                line.content.end - 1
            } else {
                line.next_start() - 1
            }
        } else {
            origin + rng.next_u64() % width
        };
        let expect = oracle_at(&lines, offset).unwrap();
        for idx in indexes {
            assert_eq!(idx.line_at_offset(offset).unwrap(), expect, "{offset}");
        }
    }

    let mut out_of_range = [origin.saturating_sub(1), stream_end, stream_end + 7];
    if origin == 0 {
        out_of_range[0] = stream_end + 1;
    }
    for offset in out_of_range {
        let expect = oracle_at(&lines, offset);
        assert!(expect.is_err());
        for idx in indexes {
            assert_eq!(idx.line_at_offset(offset), expect);
        }
    }
}

#[test]
fn index_bytes_match_layout() {
    let lines = corpus(3_000, SEED_DIFF, 0);
    let n = lines.len() as u64;
    let aos = AosIndex::build(&lines).unwrap();
    let soa = SoaIndex::build(&lines).unwrap();
    let chunked = ChunkedIndex::build(&lines).unwrap();
    assert_eq!(
        aos.index_bytes(),
        n * std::mem::size_of::<LineSpan>() as u64
    );
    assert_eq!(soa.index_bytes(), (n + 1) * 8 + n);
    let nchunks = (n + CHUNK_LINES as u64 - 1) / CHUNK_LINES as u64;
    assert_eq!(chunked.index_bytes(), n * 4 + n + (nchunks + 1) * 8 + nchunks);
    assert!(chunked.index_bytes() < soa.index_bytes());
    assert!(soa.index_bytes() < aos.index_bytes());
}
