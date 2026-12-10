use logbat_types::{
    line_kept, CandidateSet, Error, LevelFilter, XorShift64, SEED_DIFF,
};

use crate::{regex_line_hits, BitmapCandidates, ScanCandidates, SortedCandidates};

/// 朴素 oracle。期望只从 `Vec<bool>` 算，不调用三种表示。
struct Oracle {
    bits: Vec<bool>,
}

impl Oracle {
    fn universe(&self) -> u32 {
        self.bits.len() as u32
    }

    fn count(&self) -> u64 {
        self.bits.iter().filter(|&&b| b).count() as u64
    }

    fn contains(&self, line: u32) -> bool {
        self.bits.get(line as usize).copied().unwrap_or(false)
    }

    fn next_from(&self, pos: u32) -> Option<u32> {
        let start = pos as usize;
        if start >= self.bits.len() {
            return None;
        }
        self.bits[start..]
            .iter()
            .position(|&b| b)
            .map(|off| pos + off as u32)
    }

    fn collect_range(&self, start: u32, end: u32) -> Result<Vec<u32>, Error> {
        crate::check_range(self.universe(), start, end)?;
        let mut out = Vec::new();
        for (i, &b) in self.bits[start as usize..end as usize].iter().enumerate() {
            if b {
                out.push(start + i as u32);
            }
        }
        Ok(out)
    }

    fn intersect(&self, other: &Self) -> Self {
        debug_assert_eq!(self.bits.len(), other.bits.len());
        Self {
            bits: self
                .bits
                .iter()
                .zip(&other.bits)
                .map(|(&a, &b)| a && b)
                .collect(),
        }
    }

    fn union(&self, other: &Self) -> Self {
        debug_assert_eq!(self.bits.len(), other.bits.len());
        Self {
            bits: self
                .bits
                .iter()
                .zip(&other.bits)
                .map(|(&a, &b)| a || b)
                .collect(),
        }
    }

    fn subtract(&self, other: &Self) -> Self {
        debug_assert_eq!(self.bits.len(), other.bits.len());
        Self {
            bits: self
                .bits
                .iter()
                .zip(&other.bits)
                .map(|(&a, &b)| a && !b)
                .collect(),
        }
    }
}

fn members(set: &impl CandidateSet) -> Vec<u32> {
    let mut out = Vec::new();
    set.collect_range(0, set.universe(), &mut out).unwrap();
    out
}

#[track_caller]
fn assert_matches(set: &impl CandidateSet, oracle: &Oracle) {
    let universe = oracle.universe();
    assert_eq!(set.universe(), universe);
    assert_eq!(set.count(), oracle.count());
    assert_eq!(members(set), oracle.collect_range(0, universe).unwrap());

    let check_pos = |pos: u32| {
        assert_eq!(set.contains(pos), oracle.contains(pos), "contains {pos}");
        assert_eq!(set.next_from(pos), oracle.next_from(pos), "next_from {pos}");
    };

    if universe <= 256 {
        for pos in 0..universe {
            check_pos(pos);
        }
    } else {
        let mut pos = 0u32;
        while pos < universe {
            check_pos(pos);
            pos += 64;
        }
        for &line in &members(set) {
            check_pos(line);
            if line > 0 {
                check_pos(line - 1);
            }
        }
    }
    check_pos(universe);
    check_pos(u32::MAX);

    if universe > 0 {
        let mut out = vec![42];
        let mid = universe / 2;
        set.collect_range(mid, universe, &mut out).unwrap();
        assert_eq!(out[0], 42, "collect_range appends");
        assert_eq!(&out[1..], oracle.collect_range(mid, universe).unwrap());
        out.clear();
        set.collect_range(universe, universe, &mut out).unwrap();
        assert!(out.is_empty(), "start == universe is an empty range");
        out.clear();
        set.collect_range(0, 0, &mut out).unwrap();
        assert!(out.is_empty());
    }
}

fn assert_ops<T>(a: &T, b: &T, oa: &Oracle, ob: &Oracle)
where
    T: CandidateSet,
    T: SetOps,
{
    assert_matches(&a.intersect(b), &oa.intersect(ob));
    assert_matches(&a.union(b), &oa.union(ob));
    assert_matches(&a.subtract(b), &oa.subtract(ob));
    assert_matches(&b.subtract(a), &ob.subtract(oa));
}

trait SetOps: CandidateSet + Sized {
    fn intersect(&self, other: &Self) -> Self;
    fn union(&self, other: &Self) -> Self;
    fn subtract(&self, other: &Self) -> Self;
}

impl SetOps for ScanCandidates {
    fn intersect(&self, other: &Self) -> Self {
        ScanCandidates::intersect(self, other)
    }
    fn union(&self, other: &Self) -> Self {
        ScanCandidates::union(self, other)
    }
    fn subtract(&self, other: &Self) -> Self {
        ScanCandidates::subtract(self, other)
    }
}

impl SetOps for SortedCandidates {
    fn intersect(&self, other: &Self) -> Self {
        SortedCandidates::intersect(self, other)
    }
    fn union(&self, other: &Self) -> Self {
        SortedCandidates::union(self, other)
    }
    fn subtract(&self, other: &Self) -> Self {
        SortedCandidates::subtract(self, other)
    }
}

impl SetOps for BitmapCandidates {
    fn intersect(&self, other: &Self) -> Self {
        BitmapCandidates::intersect(self, other)
    }
    fn union(&self, other: &Self) -> Self {
        BitmapCandidates::union(self, other)
    }
    fn subtract(&self, other: &Self) -> Self {
        BitmapCandidates::subtract(self, other)
    }
}

fn check_all(a: &[bool], b: &[bool]) {
    let oa = Oracle { bits: a.to_vec() };
    let ob = Oracle { bits: b.to_vec() };
    assert_ops(
        &ScanCandidates::from_bits(a),
        &ScanCandidates::from_bits(b),
        &oa,
        &ob,
    );
    assert_ops(
        &SortedCandidates::from_bits(a),
        &SortedCandidates::from_bits(b),
        &oa,
        &ob,
    );
    assert_ops(
        &BitmapCandidates::from_bits(a),
        &BitmapCandidates::from_bits(b),
        &oa,
        &ob,
    );
}

fn make_bits(universe: u32, ppm: u32, seed: u64) -> Vec<bool> {
    let n = universe as usize;
    let mut bits = vec![false; n];
    if n == 0 || ppm == 0 {
        return bits;
    }
    if ppm >= 1_000_000 {
        bits.fill(true);
        return bits;
    }
    let k = (u64::from(universe) * u64::from(ppm) / 1_000_000) as usize;
    if k == 0 {
        return bits;
    }
    let mut rng = XorShift64::new(seed);
    let mut idx: Vec<u32> = (0..universe).collect();
    for i in 0..k {
        let span = (n - i) as u32;
        let j = i + rng.gen(span) as usize;
        idx.swap(i, j);
        bits[idx[i] as usize] = true;
    }
    bits
}

fn seed_for(universe: u32, ppm: u32, salt: u64) -> u64 {
    SEED_DIFF
        ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (u64::from(universe) << 17)
        ^ u64::from(ppm)
}

#[test]
fn filter_cases_anchor_nine_lines() {
    let cases = logbat_types::filter_cases();
    assert_eq!(cases.len(), 9, "semantic anchor is one line per filter case");
    let bits: Vec<bool> = cases
        .iter()
        .map(|case| {
            let kept = line_kept(
                case.level,
                case.include_empty,
                case.include_hit,
                case.exclude_hit,
                case.filter,
            );
            assert_eq!(kept, case.keep, "{}", case.name);
            case.keep
        })
        .collect();
    // 阈值过滤的包含/排除语义没有在这里另写一遍，只核对 contains 与 keep 对齐。
    let _ = LevelFilter::at_least;
    let scan = ScanCandidates::from_bits(&bits);
    let sorted = SortedCandidates::from_bits(&bits);
    let bitmap = BitmapCandidates::from_bits(&bits);
    for (i, case) in cases.iter().enumerate() {
        let line = i as u32;
        assert_eq!(scan.contains(line), case.keep, "scan {}", case.name);
        assert_eq!(sorted.contains(line), case.keep, "sorted {}", case.name);
        assert_eq!(bitmap.contains(line), case.keep, "bitmap {}", case.name);
    }
    assert!(!scan.contains(9));
    assert!(!sorted.contains(9));
    assert!(!bitmap.contains(9));
    assert_eq!(scan.count(), bits.iter().filter(|&&b| b).count() as u64);
}

#[test]
fn hand_oracle_set_ops() {
    // 手写期望，不从任一表示推导。
    let a = [
        true, false, true, true, false, false, true, false,
    ];
    let b = [
        true, true, false, true, false, true, true, false,
    ];
    let inter = [
        true, false, false, true, false, false, true, false,
    ];
    let union_ = [
        true, true, true, true, false, true, true, false,
    ];
    let sub = [
        false, false, true, false, false, false, false, false,
    ];
    check_all(&a, &b);
    let scan = ScanCandidates::from_bits(&a);
    assert_eq!(members(&scan), vec![0, 2, 3, 6]);
    assert_eq!(
        members(&scan.intersect(&ScanCandidates::from_bits(&b))),
        lines_of(&inter)
    );
    assert_eq!(
        members(&SortedCandidates::from_bits(&a).union(&SortedCandidates::from_bits(&b))),
        lines_of(&union_)
    );
    assert_eq!(
        members(&BitmapCandidates::from_bits(&a).subtract(&BitmapCandidates::from_bits(&b))),
        lines_of(&sub)
    );
    let next = [
        Some(0u32),
        Some(2),
        Some(2),
        Some(3),
        Some(6),
        Some(6),
        Some(6),
        None,
    ];
    for (pos, expect) in next.into_iter().enumerate() {
        let pos = pos as u32;
        assert_eq!(scan.next_from(pos), expect);
        assert_eq!(SortedCandidates::from_bits(&a).next_from(pos), expect);
        assert_eq!(BitmapCandidates::from_bits(&a).next_from(pos), expect);
    }
}

#[test]
fn seeded_oracle_across_rates_and_universes() {
    const UNIVERSES: &[u32] = &[0, 1, 63, 64, 65, 1000, 10_000];
    // 0%、0.1%、1%、10%、50%、90%、100%。百万分率，向下取整。
    const PPM: &[u32] = &[0, 1_000, 10_000, 100_000, 500_000, 900_000, 1_000_000];
    for &universe in UNIVERSES {
        for &ppm in PPM {
            let a = make_bits(universe, ppm, seed_for(universe, ppm, 1));
            let b = make_bits(universe, ppm, seed_for(universe, ppm, 2));
            if ppm == 0 {
                assert!(a.iter().all(|&bit| !bit));
            }
            if ppm >= 1_000_000 && universe > 0 {
                assert!(a.iter().all(|&bit| bit));
            }
            if universe == 10_000 && ppm == 1_000 {
                assert_eq!(a.iter().filter(|&&bit| bit).count(), 10);
            }
            check_all(&a, &b);
        }
        // 不同选择率的交并差，仍然只跟 oracle 比。
        let sparse = make_bits(universe, 10_000, seed_for(universe, 10_000, 3));
        let dense = make_bits(universe, 900_000, seed_for(universe, 900_000, 4));
        check_all(&sparse, &dense);
    }
}

#[test]
fn bitmap_word_boundaries_63_64_65() {
    // universe 63：最后一个合法行是 62，字内第 63 位必须保持 0。
    let mut bits = vec![false; 63];
    bits[62] = true;
    check_all(&bits, &vec![false; 63]);
    let bitmap = BitmapCandidates::from_bits(&bits);
    assert_eq!(bitmap.next_from(0), Some(62));
    assert_eq!(bitmap.next_from(62), Some(62));
    assert_eq!(bitmap.next_from(63), None);
    assert!(!bitmap.contains(63));
    assert_eq!(bitmap.index_bytes(), 8);

    // universe 64：行 63 是第 0 个字的最高位。
    let mut bits = vec![false; 64];
    bits[63] = true;
    let bitmap = BitmapCandidates::from_bits(&bits);
    assert_eq!(bitmap.next_from(0), Some(63));
    assert_eq!(bitmap.next_from(63), Some(63));
    assert_eq!(bitmap.next_from(64), None);
    assert!(bitmap.contains(63));
    assert!(!bitmap.contains(64));
    check_all(&bits, &vec![true; 64]);

    // universe 65：行 64 落在下一个字。
    let mut bits = vec![false; 65];
    bits[64] = true;
    let bitmap = BitmapCandidates::from_bits(&bits);
    assert_eq!(bitmap.next_from(0), Some(64));
    assert_eq!(bitmap.next_from(63), Some(64));
    assert_eq!(bitmap.next_from(64), Some(64));
    assert_eq!(bitmap.next_from(65), None);
    assert_eq!(bitmap.index_bytes(), 16);

    let mut only63 = vec![false; 65];
    only63[63] = true;
    let bitmap = BitmapCandidates::from_bits(&only63);
    assert_eq!(bitmap.next_from(63), Some(63));
    assert_eq!(bitmap.next_from(64), None);

    // 行 63、64、65 同时被选中。universe 要大于 65。
    let mut bits = vec![false; 66];
    bits[63] = true;
    bits[64] = true;
    bits[65] = true;
    let scan = ScanCandidates::from_bits(&bits);
    let sorted = SortedCandidates::from_bits(&bits);
    let bitmap = BitmapCandidates::from_bits(&bits);
    for set in [
        &scan as &dyn CandidateSet,
        &sorted as &dyn CandidateSet,
        &bitmap as &dyn CandidateSet,
    ] {
        assert_eq!(set.count(), 3);
        assert_eq!(set.next_from(0), Some(63));
        assert_eq!(set.next_from(63), Some(63));
        assert_eq!(set.next_from(64), Some(64));
        assert_eq!(set.next_from(65), Some(65));
        assert_eq!(set.next_from(66), None);
        let mut out = Vec::new();
        set.collect_range(63, 66, &mut out).unwrap();
        assert_eq!(out, vec![63, 64, 65]);
        out.clear();
        set.collect_range(64, 65, &mut out).unwrap();
        assert_eq!(out, vec![64]);
        out.clear();
        set.collect_range(65, 66, &mut out).unwrap();
        assert_eq!(out, vec![65]);
        out.clear();
        set.collect_range(63, 64, &mut out).unwrap();
        assert_eq!(out, vec![63]);
    }

    // 空字跨过去：行 1 与行 65，中间整字为空。
    let mut bits = vec![false; 128];
    bits[1] = true;
    bits[65] = true;
    check_all(&bits, &{
        let mut other = vec![false; 128];
        other[63] = true;
        other[64] = true;
        other[65] = true;
        other
    });
    let bitmap = BitmapCandidates::from_bits(&bits);
    assert_eq!(bitmap.next_from(2), Some(65));
    assert_eq!(bitmap.next_from(64), Some(65));
}

#[test]
fn collect_range_empty_universe_edge_and_inverted() {
    fn check(set: &impl CandidateSet, universe: u32) {
        let mut out = vec![9];
        set.collect_range(0, 0, &mut out).unwrap();
        assert_eq!(out, vec![9]);
        if universe >= 10 {
            out.clear();
            let err = set.collect_range(8, 4, &mut out).unwrap_err();
            assert_eq!(
                err,
                Error::InvertedRange {
                    start: 8,
                    end: 4
                }
            );
            assert!(out.is_empty(), "inverted range appends nothing");
            let err = set.collect_range(3, 11, &mut out).unwrap_err();
            assert_eq!(
                err,
                Error::OutOfRange {
                    requested: 11,
                    len: u64::from(universe)
                }
            );
            let err = set.collect_range(12, 11, &mut out).unwrap_err();
            assert_eq!(
                err,
                Error::OutOfRange {
                    requested: 12,
                    len: u64::from(universe)
                }
            );
            out.clear();
            set.collect_range(universe, universe, &mut out).unwrap();
            assert!(out.is_empty());
            let err = set.collect_range(universe, universe + 1, &mut out).unwrap_err();
            assert_eq!(
                err,
                Error::OutOfRange {
                    requested: u64::from(universe) + 1,
                    len: u64::from(universe)
                }
            );
        }
    }

    check_zero(&ScanCandidates::from_bits(&[]));
    check_zero(&SortedCandidates::from_bits(&[]));
    check_zero(&BitmapCandidates::from_bits(&[]));

    let bits = vec![true; 10];
    check(&ScanCandidates::from_bits(&bits), 10);
    check(&SortedCandidates::from_bits(&bits), 10);
    check(&BitmapCandidates::from_bits(&bits), 10);

    fn check_zero(set: &impl CandidateSet) {
        assert_eq!(set.universe(), 0);
        assert_eq!(set.count(), 0);
        assert!(!set.contains(0));
        assert_eq!(set.next_from(0), None);
        let mut out = vec![4];
        set.collect_range(0, 0, &mut out).unwrap();
        assert_eq!(out, vec![4]);
        let err = set.collect_range(0, 1, &mut out).unwrap_err();
        assert_eq!(err, Error::OutOfRange { requested: 1, len: 0 });
        assert_eq!(out, vec![4]);
        let err = set.collect_range(1, 0, &mut out).unwrap_err();
        assert_eq!(err, Error::OutOfRange { requested: 1, len: 0 });
        let err = set.collect_range(1, 1, &mut out).unwrap_err();
        assert_eq!(err, Error::OutOfRange { requested: 1, len: 0 });
    }
}

#[test]
fn regex_literal_matches_windows_and_alternation_is_caseful() {
    let lines: &[&[u8]] = &[
        b"Caught",
        b"xx Caught yy",
        b"caught",
        b"nope",
        b"",
        b"CaughtCaught",
        b"preCaught",
    ];
    let got = regex_line_hits(lines, "Caught", false).unwrap();
    let expect = literal_windows(lines, b"Caught");
    assert_eq!(got, expect);
    assert_eq!(got, vec![0, 1, 5, 6]);

    let lines: &[&[u8]] = &[
        b"error",
        b"Error",
        b"FATAL",
        b"fatal",
        b"nothing",
        b"error fatal",
        b"ERROR",
        b"preerrorpost",
        b"fat",
        b"errors",
        b"",
        b"fatalistic",
    ];
    let sensitive = regex_line_hits(lines, "error|fatal", false).unwrap();
    let insensitive = regex_line_hits(lines, "error|fatal", true).unwrap();
    assert_eq!(sensitive, vec![0, 3, 5, 7, 9, 11]);
    assert_eq!(insensitive, vec![0, 1, 2, 3, 5, 6, 7, 9, 11]);

    let err = regex_line_hits(lines, "(", false).unwrap_err();
    assert!(!err.is_empty(), "invalid pattern returns Display text");
}

fn lines_of(bits: &[bool]) -> Vec<u32> {
    bits.iter()
        .enumerate()
        .filter_map(|(i, &bit)| bit.then_some(i as u32))
        .collect()
}

fn literal_windows(lines: &[&[u8]], needle: &[u8]) -> Vec<u32> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(i, line)| {
            if needle.len() <= line.len() && line.windows(needle.len()).any(|w| w == needle) {
                Some(i as u32)
            } else {
                None
            }
        })
        .collect()
}
