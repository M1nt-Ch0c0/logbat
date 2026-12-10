//! `find_plain` 与 `find_prefetch` 必须给出同一个行号。
//! 期望来自 `partition_point`，并与 `SoaIndex::line_at_offset` 对过。

use logbat_index::SoaIndex;
use logbat_index_prefetch::{find_plain, find_prefetch, synth_starts};
use logbat_types::{Error, LineIndex, LineSpan, XorShift64, SEED_BENCH, SEED_DIFF};

fn oracle(starts: &[u64], offset: u64) -> Result<u64, Error> {
    if starts.len() < 2 {
        return Err(Error::OutOfRange {
            requested: offset,
            len: 0,
        });
    }
    let origin = starts[0];
    let stream_end = *starts.last().unwrap();
    if offset < origin || offset >= stream_end {
        return Err(Error::OutOfRange {
            requested: offset,
            len: stream_end,
        });
    }
    Ok((starts.partition_point(|&start| start <= offset) - 1) as u64)
}

fn assert_same(starts: &[u64], offset: u64) {
    let expect = oracle(starts, offset);
    assert_eq!(find_plain(starts, offset), expect, "plain {offset}");
    assert_eq!(find_prefetch(starts, offset), expect, "prefetch {offset}");
}

fn to_spans(starts: &[u64]) -> Vec<LineSpan> {
    let n = starts.len() - 1;
    let mut lines = Vec::with_capacity(n);
    for i in 0..n {
        let start = starts[i];
        let next = starts[i + 1];
        let term = if i + 1 == n { 0 } else { 1 };
        assert!(next >= start + u64::from(term), "gap too small for Soa");
        lines.push(LineSpan::new(start, next - u64::from(term), term));
    }
    lines
}

fn assert_soa(starts: &[u64], offsets: &[u64]) {
    let idx = if starts.len() < 2 {
        SoaIndex::build(&[]).unwrap()
    } else {
        SoaIndex::build(&to_spans(starts)).unwrap()
    };
    for &offset in offsets {
        assert_eq!(idx.line_at_offset(offset), find_plain(starts, offset));
        assert_eq!(idx.line_at_offset(offset), find_prefetch(starts, offset));
    }
}

#[test]
fn empty_and_edges() {
    assert_same(&[], 0);
    assert_same(&[], u64::MAX);
    assert_same(&[0], 0);
    assert_same(&[7], 7);
    assert_soa(&[], &[0, 1]);

    let starts = synth_starts(1_000, 10, SEED_DIFF);
    let end = *starts.last().unwrap();
    assert!(end > starts[0]);
    assert_same(&starts, starts[0]);
    assert_same(&starts, end - 1);
    assert_same(&starts, end);
    assert_same(&starts, starts[0] - 1);
    assert_same(&starts, u64::MAX);
    assert_eq!(find_plain(&starts, starts[0]).unwrap(), 0);
    assert_eq!(find_prefetch(&starts, end - 1).unwrap(), 999);

    let mut bounds = vec![starts[0], starts[0] - 1, end - 1, end];
    for i in 0..starts.len() - 1 {
        bounds.push(starts[i]);
        if starts[i] > 0 {
            bounds.push(starts[i] - 1);
        }
    }
    assert_soa(&starts, &bounds);
}

#[test]
fn small_indexes_every_byte() {
    for n in 0..128 {
        let origin = if n % 2 == 0 { 0 } else { 50 };
        let starts = synth_starts(n, origin, SEED_DIFF.wrapping_add(n as u64));
        if n == 0 {
            assert_same(&starts, 0);
            assert_same(&starts, 49);
            continue;
        }
        let end = *starts.last().unwrap();
        let mut offset = origin.saturating_sub(1);
        let stop = end.saturating_add(1);
        while offset < stop {
            assert_same(&starts, offset);
            offset += 1;
        }
        assert_eq!(find_plain(&starts, origin).unwrap(), 0);
        assert_eq!(find_prefetch(&starts, end - 1).unwrap(), (n - 1) as u64);
    }
}

#[test]
fn hundred_k_offsets_agree() {
    let starts = synth_starts(100_000, 1_000, SEED_DIFF);
    let end = *starts.last().unwrap();
    assert!(starts.len() == 100_001);
    assert!(starts.len() * 8 < 2_000_000);

    let mut rng = XorShift64::new(SEED_DIFF ^ 0xA5A5_5A5A);
    let mut offsets = Vec::with_capacity(100_000);
    for _ in 0..100_000 {
        offsets.push(1_000 + rng.next_u64() % (end - 1_000));
    }
    for i in 0..starts.len() - 1 {
        offsets.push(starts[i]);
        if i + 1 < starts.len() {
            offsets.push(starts[i + 1] - 1);
        }
    }
    offsets.push(end);
    offsets.push(0);
    offsets.push(999);

    for &offset in &offsets {
        assert_same(&starts, offset);
    }

    let mut sample = offsets[..2_000].to_vec();
    sample.push(starts[0]);
    sample.push(end - 1);
    sample.push(end);
    assert_soa(&starts, &sample);
}

#[test]
fn over_4gib_is_synthetic_u64() {
    let origin = (4u64 << 30) + 17;
    let starts = synth_starts(100_000, origin, SEED_DIFF);
    let end = *starts.last().unwrap();
    assert!(origin > 4 << 30);
    assert!(end > origin);
    assert!(starts.len() * std::mem::size_of::<u64>() < 2_000_000);

    assert_eq!(find_plain(&starts, origin).unwrap(), 0);
    assert_eq!(find_prefetch(&starts, origin).unwrap(), 0);
    assert_eq!(find_plain(&starts, end - 1).unwrap(), 99_999);
    assert_eq!(find_prefetch(&starts, end - 1).unwrap(), 99_999);
    assert!(find_plain(&starts, end).is_err());
    assert!(find_prefetch(&starts, end).is_err());
    assert!(find_plain(&starts, origin - 1).is_err());

    let mut rng = XorShift64::new(SEED_BENCH);
    let mut offsets = vec![origin, origin - 1, end - 1, end, (4u64 << 30) + 16];
    for _ in 0..100_000 {
        offsets.push(origin + rng.next_u64() % (end - origin));
    }
    for &offset in &offsets {
        assert!(offset > 4 << 30, "synthetic offset stayed under 4GiB: {offset}");
        assert_same(&starts, offset);
    }
    assert_soa(&starts, &offsets[..1_000]);

    // 一行跨过 4 GiB，索引本身只有四个 u64。
    let boundary = (4u64 << 30) - 50;
    let across = vec![boundary, boundary + 40, (4u64 << 30) + 80, (4u64 << 30) + 200];
    assert_eq!(across.len() * 8, 32);
    let at_4gib = 4u64 << 30;
    assert_eq!(find_plain(&across, at_4gib).unwrap(), 1);
    assert_eq!(find_prefetch(&across, at_4gib).unwrap(), 1);
    assert_same(&across, boundary);
    assert_same(&across, at_4gib);
    assert_same(&across, across[3] - 1);
    assert_same(&across, across[3]);
    assert_soa(&across, &[boundary, at_4gib, across[2], across[3] - 1, across[3]]);
}
