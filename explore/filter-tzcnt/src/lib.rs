//! 位图 [`BitmapCandidates`]。
//!
//! `next_from` 的三种查找走同一条算法：把当前 word 右移掉 `pos` 以下的位，再找最低置位；
//! 这个 word 为空就前进到下一个 word。差别只在“找最低置位”：
//!
//! - [`BitmapCandidates::next_scalar`]：手写循环
//! - [`BitmapCandidates::next_trailing_zeros`]：[`u64::trailing_zeros`]
//! - [`BitmapCandidates::next_tzcnt_asm`]：`tzcnt rcx, rcx`（只写 caller-saved 的 rcx）
//!
//! [`BitmapCandidates::next_popcnt_count`] 是交集的基数，不是查找。
//! 选择哪条查找当 [`BitmapCandidates::next_chosen`] 见 `docs/archive/README.md`。
//! 不使用 AVX-512。

use logbat_types::{CandidateSet, Error};

/// `numer/denom` 的伯努利掩码。`rng` 从 `seed` 重新开始，每个行号抽一次 `gen(denom)`。
pub fn bits_bernoulli(universe: u32, numer: u32, denom: u32, seed: u64) -> Vec<bool> {
    assert!(denom > 0 && numer <= denom);
    let mut rng = logbat_types::XorShift64::new(seed);
    let mut bits = Vec::with_capacity(universe as usize);
    for _ in 0..universe {
        bits.push(rng.gen(denom) < numer);
    }
    bits
}

/// 同一种子上连续抽两张掩码。第二张接着第一张的 rng，仍然只由 `seed` 决定。
pub fn bits_bernoulli_pair(
    universe: u32,
    numer: u32,
    denom: u32,
    seed: u64,
) -> (Vec<bool>, Vec<bool>) {
    assert!(denom > 0 && numer <= denom);
    let mut rng = logbat_types::XorShift64::new(seed);
    let mut draw = || {
        let mut bits = Vec::with_capacity(universe as usize);
        for _ in 0..universe {
            bits.push(rng.gen(denom) < numer);
        }
        bits
    };
    (draw(), draw())
}

/// 行号空间 `0..universe` 的位图。超过 universe 的尾位保持 0。
#[derive(Clone, Debug)]
pub struct BitmapCandidates {
    universe: u32,
    words: Vec<u64>,
    count: u64,
}

impl BitmapCandidates {
    /// `Vec<bool>` 不能当成 `&[bool]`，按索引读每一位。
    pub fn from_bits(bits: &Vec<bool>) -> Self {
        assert!(
            bits.len() <= u32::MAX as usize,
            "universe does not fit in u32"
        );
        let universe = bits.len() as u32;
        if universe == 0 {
            return Self::from_words(0, Vec::new());
        }
        let nwords = ((universe as usize) + 63) / 64;
        let mut words = vec![0u64; nwords];
        for i in 0..bits.len() {
            if bits[i] {
                words[i / 64] |= 1u64 << (i % 64);
            }
        }
        Self::from_words(universe, words)
    }

    fn from_words(universe: u32, mut words: Vec<u64>) -> Self {
        if universe == 0 {
            return Self {
                universe: 0,
                words: Vec::new(),
                count: 0,
            };
        }
        let rem = universe & 63;
        if rem != 0 {
            let mask = (1u64 << rem) - 1;
            if let Some(last) = words.last_mut() {
                *last &= mask;
            }
        }
        let count = words.iter().map(|w| u64::from(w.count_ones())).sum();
        Self {
            universe,
            words,
            count,
        }
    }

    pub fn words(&self) -> &[u64] {
        &self.words
    }

    pub fn index_bytes(&self) -> u64 {
        self.words.len() as u64 * 8
    }

    fn same_universe(&self, other: &Self) {
        assert_eq!(
            self.universe, other.universe,
            "bitmap universe mismatch: {} vs {}",
            self.universe, other.universe
        );
    }

    pub fn intersect(&self, other: &Self) -> Self {
        self.same_universe(other);
        let words = self
            .words
            .iter()
            .zip(other.words.iter())
            .map(|(a, b)| a & b)
            .collect();
        Self::from_words(self.universe, words)
    }

    pub fn union(&self, other: &Self) -> Self {
        self.same_universe(other);
        let words = self
            .words
            .iter()
            .zip(other.words.iter())
            .map(|(a, b)| a | b)
            .collect();
        Self::from_words(self.universe, words)
    }

    /// self 且非 other。
    pub fn subtract(&self, other: &Self) -> Self {
        self.same_universe(other);
        let words = self
            .words
            .iter()
            .zip(other.words.iter())
            .map(|(a, b)| a & !b)
            .collect();
        Self::from_words(self.universe, words)
    }

    /// 手写循环找最低置位。`w == 0` 时返回 64，与 `trailing_zeros` 一致。
    #[inline]
    fn lowest_set_scalar(mut w: u64) -> u32 {
        let mut i = 0u32;
        while w & 1 == 0 {
            w >>= 1;
            i = i.wrapping_add(1);
            if i == 64 {
                break;
            }
        }
        i
    }

    /// 当前 word 右移掉 `pos` 以下的位，再找最低置位；该 word 为空就前进。
    #[inline(always)]
    fn next_with(&self, pos: u32, lsb: impl Fn(u64) -> u32) -> Option<u32> {
        if pos >= self.universe {
            return None;
        }
        let mut wi = (pos >> 6) as usize;
        let shift = pos & 63;
        let first = self.words[wi] >> shift;
        if first != 0 {
            let off = lsb(first);
            debug_assert!(off < 64);
            let line = ((wi as u32) << 6) + shift + off;
            return if line < self.universe { Some(line) } else { None };
        }
        wi += 1;
        while wi < self.words.len() {
            let w = self.words[wi];
            if w != 0 {
                let off = lsb(w);
                debug_assert!(off < 64);
                let line = ((wi as u32) << 6) + off;
                return if line < self.universe { Some(line) } else { None };
            }
            wi += 1;
        }
        None
    }

    #[inline]
    pub fn next_scalar(&self, pos: u32) -> Option<u32> {
        self.next_with(pos, Self::lowest_set_scalar)
    }

    #[inline]
    pub fn next_trailing_zeros(&self, pos: u32) -> Option<u32> {
        self.next_with(pos, |w| w.trailing_zeros())
    }

    /// 手写 `tzcnt`。调用进程必须有 BMI1，否则 SIGILL。只写 rcx。
    #[inline]
    pub fn next_tzcnt_asm(&self, pos: u32) -> Option<u32> {
        self.next_with(pos, |w| tzcnt_u64(w) as u32)
    }

    /// 见 `docs/archive/README.md`。默认是 `trailing_zeros`：编译器已经会发 tzcnt 时不改走手写 asm。
    #[inline]
    pub fn next_chosen(&self, pos: u32) -> Option<u32> {
        self.next_trailing_zeros(pos)
    }

    fn count_bits_scalar(mut w: u64) -> u64 {
        let mut n = 0u64;
        while w != 0 {
            n += w & 1;
            w >>= 1;
        }
        n
    }

    /// 逐位置位计数，不靠 `count_ones` / `popcnt`。
    pub fn count_scalar(&self) -> u64 {
        self.words.iter().map(|w| Self::count_bits_scalar(*w)).sum()
    }

    /// 每个 word 一条 `popcnt`。调用进程必须有 POPCNT。
    pub fn count_popcnt(&self) -> u64 {
        let mut n = 0u64;
        for &w in &self.words {
            n += popcnt_u64(w);
        }
        n
    }

    /// 先按 word 做交，再用 `popcnt` 加总。这是计数，不是 `next_from`。
    pub fn next_popcnt_count(&self, other: &Self) -> u64 {
        self.same_universe(other);
        let mut n = 0u64;
        for (a, b) in self.words.iter().zip(other.words.iter()) {
            n += popcnt_u64(a & b);
        }
        n
    }

    /// 与 [`Self::next_popcnt_count`] 同一交集，基数改用手写循环。
    pub fn intersect_count_scalar(&self, other: &Self) -> u64 {
        self.same_universe(other);
        let mut n = 0u64;
        for (a, b) in self.words.iter().zip(other.words.iter()) {
            n += Self::count_bits_scalar(a & b);
        }
        n
    }
}

/// `tzcnt reg, reg`。rcx 是 caller-saved，不碰 rbx/rbp/r12–r15，也不碰栈。
#[inline]
fn tzcnt_u64(x: u64) -> u64 {
    let mut out = x;
    // SAFETY: BMI1 tzcnt 的寄存器形式只读写 rcx，并写标志位（默认 clobber）。
    // 输入就是 rcx 里的值，零输入时结果为 64。
    unsafe {
        core::arch::asm!(
            "tzcnt rcx, rcx",
            inout("rcx") out,
            options(pure, nomem, nostack),
        );
    }
    out
}

/// `popcnt reg, reg`。同样只写 caller-saved 的 rcx。
#[inline]
fn popcnt_u64(x: u64) -> u64 {
    let mut out = x;
    // SAFETY: POPCNT 的寄存器形式只读写 rcx，并写标志位。
    unsafe {
        core::arch::asm!(
            "popcnt rcx, rcx",
            inout("rcx") out,
            options(pure, nomem, nostack),
        );
    }
    out
}

#[inline(never)]
pub fn outline_trailing_zeros(w: u64) -> u32 {
    w.trailing_zeros()
}

#[inline(never)]
pub fn outline_scalar(w: u64) -> u32 {
    BitmapCandidates::lowest_set_scalar(w)
}

#[inline(never)]
pub fn outline_tzcnt(w: u64) -> u32 {
    tzcnt_u64(w) as u32
}

#[inline(never)]
pub fn outline_count_ones(w: u64) -> u32 {
    w.count_ones()
}

#[inline(never)]
pub fn outline_popcnt(w: u64) -> u32 {
    popcnt_u64(w) as u32
}

#[inline(never)]
pub fn outline_count_scalar_word(w: u64) -> u64 {
    BitmapCandidates::count_bits_scalar(w)
}

fn walk_with(set: &BitmapCandidates, next: impl Fn(&BitmapCandidates, u32) -> Option<u32>) -> (u64, u64) {
    let mut pos = 0u32;
    let mut hits = 0u64;
    let mut sum = 0u64;
    loop {
        match next(set, pos) {
            Some(h) => {
                hits += 1;
                sum = sum.wrapping_add(u64::from(h));
                if h == u32::MAX {
                    break;
                }
                pos = h + 1;
            }
            None => break,
        }
    }
    (hits, sum)
}

#[inline(never)]
pub fn walk_next_scalar(set: &BitmapCandidates) -> (u64, u64) {
    walk_with(set, BitmapCandidates::next_scalar)
}

#[inline(never)]
pub fn walk_next_trailing_zeros(set: &BitmapCandidates) -> (u64, u64) {
    walk_with(set, BitmapCandidates::next_trailing_zeros)
}

#[inline(never)]
pub fn walk_next_tzcnt_asm(set: &BitmapCandidates) -> (u64, u64) {
    walk_with(set, BitmapCandidates::next_tzcnt_asm)
}

impl CandidateSet for BitmapCandidates {
    fn universe(&self) -> u32 {
        self.universe
    }

    fn count(&self) -> u64 {
        self.count
    }

    fn contains(&self, line: u32) -> bool {
        if line >= self.universe {
            return false;
        }
        let w = self.words[(line >> 6) as usize];
        ((w >> (line & 63)) & 1) == 1
    }

    fn next_from(&self, pos: u32) -> Option<u32> {
        self.next_chosen(pos)
    }

    fn collect_range(&self, start: u32, end: u32, out: &mut Vec<u32>) -> Result<(), Error> {
        if start > end {
            return Err(Error::InvertedRange {
                start: u64::from(start),
                end: u64::from(end),
            });
        }
        if start > self.universe || end > self.universe {
            let requested = if start > self.universe { start } else { end };
            return Err(Error::OutOfRange {
                requested: u64::from(requested),
                len: u64::from(self.universe),
            });
        }
        if start == end {
            return Ok(());
        }
        let mut wi = (start >> 6) as usize;
        let last = ((end - 1) >> 6) as usize;
        while wi <= last {
            let base = (wi as u32) << 6;
            let mut w = self.words[wi];
            if base < start {
                let low = start - base;
                w &= !0u64 << low;
            }
            let local_end = end.saturating_sub(base);
            if local_end < 64 {
                w &= (1u64 << local_end) - 1;
            }
            while w != 0 {
                let b = w.trailing_zeros();
                out.push(base + b);
                w &= w - 1;
            }
            wi += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_types::SEED_DIFF;

    fn cpu_ok() {
        assert!(
            std::arch::is_x86_feature_detected!("bmi1"),
            "this station requires BMI1"
        );
        assert!(
            std::arch::is_x86_feature_detected!("popcnt"),
            "this station requires POPCNT"
        );
    }

    fn bits_from_fn(universe: u32, mut f: impl FnMut(u32) -> bool) -> Vec<bool> {
        let mut v = Vec::with_capacity(universe as usize);
        for i in 0..universe {
            v.push(f(i));
        }
        v
    }

    fn oracle_count(bits: &Vec<bool>) -> u64 {
        let mut n = 0u64;
        for i in 0..bits.len() {
            if bits[i] {
                n += 1;
            }
        }
        n
    }

    fn oracle_next(bits: &Vec<bool>, pos: u32) -> Option<u32> {
        let n = bits.len() as u32;
        if pos >= n {
            return None;
        }
        let mut i = pos;
        while i < n {
            if bits[i as usize] {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    fn oracle_hits(bits: &Vec<bool>) -> Vec<u32> {
        let mut out = Vec::new();
        for i in 0..bits.len() {
            if bits[i] {
                out.push(i as u32);
            }
        }
        out
    }

    fn oracle_collect(bits: &Vec<bool>, start: u32, end: u32) -> Vec<u32> {
        let mut out = Vec::new();
        for i in start..end {
            if bits[i as usize] {
                out.push(i);
            }
        }
        out
    }

    fn oracle_zip(a: &Vec<bool>, b: &Vec<bool>, op: impl Fn(bool, bool) -> bool) -> Vec<bool> {
        assert_eq!(a.len(), b.len());
        let mut out = Vec::with_capacity(a.len());
        for i in 0..a.len() {
            out.push(op(a[i], b[i]));
        }
        out
    }

    fn successive(bm: &BitmapCandidates, next: fn(&BitmapCandidates, u32) -> Option<u32>) -> Vec<u32> {
        let mut out = Vec::new();
        let mut pos = 0u32;
        let universe = bm.universe();
        let mut guard = 0u64;
        loop {
            match next(bm, pos) {
                Some(h) => {
                    guard += 1;
                    assert!(guard <= u64::from(universe) + 1, "next loop ran too long");
                    assert!(h >= pos && h < universe, "hit {h} from {pos} universe {universe}");
                    out.push(h);
                    if h == u32::MAX {
                        break;
                    }
                    pos = h + 1;
                }
                None => break,
            }
        }
        out
    }

    fn assert_same_hits(tag: &str, got: &[u32], expect: &[u32]) {
        if got == expect {
            return;
        }
        let n = got.len().min(expect.len());
        for i in 0..n {
            if got[i] != expect[i] {
                panic!(
                    "{tag} mismatch at {i}: got {} expect {} (len {} vs {})",
                    got[i],
                    expect[i],
                    got.len(),
                    expect.len()
                );
            }
        }
        panic!(
            "{tag} length mismatch got {} expect {}",
            got.len(),
            expect.len()
        );
    }

    fn check_one(bits: &Vec<bool>, exhaustive: bool) {
        cpu_ok();
        let bm = BitmapCandidates::from_bits(bits);
        let universe = bits.len() as u32;
        assert_eq!(bm.universe(), universe);
        let expect_words = if universe == 0 {
            0
        } else {
            ((universe + 63) / 64) as usize
        };
        assert_eq!(bm.words().len(), expect_words);
        if universe != 0 && universe % 64 != 0 {
            let rem = universe % 64;
            assert_eq!(bm.words()[bm.words().len() - 1] >> rem, 0);
        }
        let n = oracle_count(bits);
        assert_eq!(bm.count(), n);
        assert_eq!(bm.count_scalar(), n);
        assert_eq!(bm.count_popcnt(), n);
        for i in 0..bits.len() {
            assert_eq!(bm.contains(i as u32), bits[i], "contains {i}");
        }
        assert!(!bm.contains(universe));
        assert!(!bm.contains(u32::MAX));

        let expect_hits = oracle_hits(bits);
        assert_same_hits("scalar", &successive(&bm, BitmapCandidates::next_scalar), &expect_hits);
        assert_same_hits(
            "tz",
            &successive(&bm, BitmapCandidates::next_trailing_zeros),
            &expect_hits,
        );
        assert_same_hits(
            "asm",
            &successive(&bm, BitmapCandidates::next_tzcnt_asm),
            &expect_hits,
        );
        assert_same_hits("chosen", &successive(&bm, BitmapCandidates::next_from), &expect_hits);
        for &h in &expect_hits {
            assert_eq!(bm.next_scalar(h), Some(h));
            assert_eq!(bm.next_trailing_zeros(h), Some(h));
            assert_eq!(bm.next_tzcnt_asm(h), Some(h));
            assert_eq!(bm.next_from(h), Some(h));
        }

        let mut positions = vec![
            0,
            1,
            62,
            63,
            64,
            65,
            universe.saturating_sub(1),
            universe,
            u32::MAX,
        ];
        if exhaustive {
            positions.extend(0..=universe);
        } else {
            let mut rng = logbat_types::XorShift64::new(SEED_DIFF);
            let span = universe.saturating_add(2).max(1);
            // 全量命中链已经对过。这里再抽若干起点，避免在 1e6 上做 O(n²) 扫描。
            let spots = if universe >= 1_000_000 {
                32
            } else if universe >= 100_000 {
                64
            } else {
                256
            };
            for _ in 0..spots {
                positions.push(rng.gen(span));
            }
        }
        for pos in positions {
            let expect = oracle_next(bits, pos);
            assert_eq!(bm.next_scalar(pos), expect, "scalar pos {pos}");
            assert_eq!(bm.next_trailing_zeros(pos), expect, "tz pos {pos}");
            assert_eq!(bm.next_tzcnt_asm(pos), expect, "asm pos {pos}");
            assert_eq!(bm.next_from(pos), expect, "chosen pos {pos}");
        }

        let mut windows = vec![(0, 0), (0, universe), (universe, universe)];
        if universe >= 65 {
            windows.push((60, 64));
            windows.push((63, 65));
            windows.push((64, 65));
            windows.push((64, 64));
        }
        if universe >= 128 {
            windows.push((3, 10));
            windows.push((60, 70));
            windows.push((127, 128));
        }
        if universe >= 1000 {
            windows.push((universe / 4, universe / 2));
            windows.push((universe - 1, universe));
        }
        for (start, end) in windows {
            let mut out = vec![9];
            bm.collect_range(start, end, &mut out).unwrap();
            let mut expect = vec![9];
            expect.extend(oracle_collect(bits, start, end));
            assert_eq!(out, expect, "collect {start}..{end}");
        }
        let mut scratch = Vec::new();
        if universe < u32::MAX {
            assert_eq!(
                bm.collect_range(universe, universe + 1, &mut scratch),
                Err(Error::OutOfRange {
                    requested: u64::from(universe) + 1,
                    len: u64::from(universe),
                })
            );
        }
        assert_eq!(
            bm.collect_range(1, 0, &mut scratch),
            Err(Error::InvertedRange { start: 1, end: 0 })
        );
        assert!(scratch.is_empty(), "failed collect must not append");
    }

    fn check_ops(a: &Vec<bool>, b: &Vec<bool>) {
        let ba = BitmapCandidates::from_bits(a);
        let bb = BitmapCandidates::from_bits(b);
        let inter = oracle_zip(a, b, |x, y| x && y);
        let union = oracle_zip(a, b, |x, y| x || y);
        let sub = oracle_zip(a, b, |x, y| x && !y);
        check_one(&inter, false);
        check_one(&union, false);
        check_one(&sub, false);
        assert_eq!(ba.intersect(&bb).count(), oracle_count(&inter));
        assert_eq!(ba.union(&bb).count(), oracle_count(&union));
        assert_eq!(ba.subtract(&bb).count(), oracle_count(&sub));
        assert_eq!(ba.next_popcnt_count(&bb), oracle_count(&inter));
        assert_eq!(ba.intersect_count_scalar(&bb), oracle_count(&inter));
        let mut ai = Vec::new();
        let mut bi = Vec::new();
        ba.intersect(&bb)
            .collect_range(0, ba.universe(), &mut ai)
            .unwrap();
        BitmapCandidates::from_bits(&inter)
            .collect_range(0, ba.universe(), &mut bi)
            .unwrap();
        assert_eq!(ai, bi);
    }

    #[test]
    fn cpu_has_bmi1_and_popcnt() {
        cpu_ok();
    }

    #[test]
    fn primitives_match_on_seed_diff_words() {
        cpu_ok();
        let mut words = vec![
            0u64,
            1,
            2,
            u64::MAX,
            1u64 << 63,
            0x8000_0000,
            0xFFFF_0000_0000_0001,
        ];
        let mut rng = logbat_types::XorShift64::new(SEED_DIFF);
        for _ in 0..2000 {
            words.push(rng.next_u64());
        }
        for w in words {
            assert_eq!(outline_trailing_zeros(w), w.trailing_zeros());
            assert_eq!(outline_tzcnt(w), w.trailing_zeros(), "{w:#x}");
            assert_eq!(outline_scalar(w), w.trailing_zeros(), "{w:#x}");
            assert_eq!(outline_popcnt(w), w.count_ones(), "{w:#x}");
            assert_eq!(outline_count_ones(w), w.count_ones());
            assert_eq!(outline_count_scalar_word(w) as u32, w.count_ones());
        }
    }

    #[test]
    fn hand_written_edges_not_from_oracle() {
        cpu_ok();
        let a = bits_from_fn(65, |i| matches!(i, 0 | 63 | 64));
        let b = bits_from_fn(65, |i| matches!(i, 2 | 63 | 64));
        let ba = BitmapCandidates::from_bits(&a);
        let bb = BitmapCandidates::from_bits(&b);
        assert_eq!(ba.words(), &[1u64 | (1u64 << 63), 1u64]);
        assert_eq!(ba.count(), 3);
        for next in [
            BitmapCandidates::next_scalar,
            BitmapCandidates::next_trailing_zeros,
            BitmapCandidates::next_tzcnt_asm,
            BitmapCandidates::next_from,
        ] {
            assert_eq!(next(&ba, 0), Some(0));
            assert_eq!(next(&ba, 1), Some(63));
            assert_eq!(next(&ba, 63), Some(63));
            assert_eq!(next(&ba, 64), Some(64));
            assert_eq!(next(&ba, 65), None);
        }
        let mut out = Vec::new();
        ba.collect_range(1, 65, &mut out).unwrap();
        assert_eq!(out, vec![63, 64]);
        out.clear();
        ba.intersect(&bb).collect_range(0, 65, &mut out).unwrap();
        assert_eq!(out, vec![63, 64]);
        out.clear();
        ba.union(&bb).collect_range(0, 65, &mut out).unwrap();
        assert_eq!(out, vec![0, 2, 63, 64]);
        out.clear();
        ba.subtract(&bb).collect_range(0, 65, &mut out).unwrap();
        assert_eq!(out, vec![0]);
        assert_eq!(ba.next_popcnt_count(&bb), 2);
        assert_eq!(ba.intersect_count_scalar(&bb), 2);
    }

    #[test]
    fn empty_universe() {
        check_one(&Vec::new(), true);
        let z = BitmapCandidates::from_bits(&Vec::new());
        assert_eq!(z.intersect(&z).count(), 0);
        assert_eq!(z.union(&z).count(), 0);
        assert_eq!(z.subtract(&z).count(), 0);
        assert_eq!(z.next_popcnt_count(&z), 0);
        assert_eq!(z.intersect_count_scalar(&z), 0);
    }

    #[test]
    fn single_bit_every_position_around_word_boundary() {
        for universe in [1u32, 63, 64, 65, 127, 128, 129] {
            check_one(&bits_from_fn(universe, |_| false), true);
            check_one(&bits_from_fn(universe, |_| true), true);
            for bit in 0..universe {
                check_one(&bits_from_fn(universe, |i| i == bit), true);
            }
        }
    }

    #[test]
    fn paired_bits_across_63_64() {
        for universe in [64u32, 65, 128, 129] {
            let anchors = [0u32, 1, 62, 63, 64, 65, 127, universe - 1];
            for &a in &anchors {
                for &b in &anchors {
                    if a < universe && b < universe {
                        check_one(&bits_from_fn(universe, |i| i == a || i == b), true);
                    }
                }
            }
        }
    }

    #[test]
    fn exhaustive_patterns_universe_8() {
        for mask in 0u32..256 {
            let bits = bits_from_fn(8, |i| (mask >> i) & 1 == 1);
            let comp = bits_from_fn(8, |i| (mask >> i) & 1 == 0);
            check_one(&bits, true);
            check_ops(&bits, &comp);
        }
    }

    #[test]
    fn seed_diff_boundaries_and_rates_through_100k() {
        for universe in [0u32, 63, 64, 65, 10_000] {
            for (name, bits) in boundary_patterns(universe) {
                check_one(&bits, universe <= 10_000);
                let _ = name;
            }
        }
        let rates = [(1u32, 1000u32), (1, 100), (1, 10), (1, 2), (9, 10)];
        for universe in [63u32, 64, 65, 10_000, 100_000] {
            for &(numer, denom) in &rates {
                let (a, b) = bits_bernoulli_pair(universe, numer, denom, SEED_DIFF);
                check_one(&a, universe <= 10_000);
                check_ops(&a, &b);
            }
        }
    }

    fn boundary_patterns(universe: u32) -> Vec<(&'static str, Vec<bool>)> {
        let mut out = vec![
            ("empty", bits_from_fn(universe, |_| false)),
            ("all", bits_from_fn(universe, |_| true)),
            ("mod0", bits_from_fn(universe, |i| i % 64 == 0)),
            ("mod63", bits_from_fn(universe, |i| i % 64 == 63)),
        ];
        if universe > 0 {
            out.push(("only0", bits_from_fn(universe, |i| i == 0)));
            out.push((
                "only_last",
                bits_from_fn(universe, |i| i + 1 == universe),
            ));
        }
        if universe > 63 {
            out.push(("only63", bits_from_fn(universe, |i| i == 63)));
        }
        if universe > 64 {
            out.push(("only64", bits_from_fn(universe, |i| i == 64)));
        }
        if universe > 65 {
            out.push(("only65", bits_from_fn(universe, |i| i == 65)));
        }
        out
    }

    #[test]
    fn universe_one_million_seed_diff() {
        let marked = bits_from_fn(1_000_000, |i| {
            matches!(i, 0 | 63 | 64 | 65 | 127 | 128 | 999_999)
        });
        check_one(&marked, false);
        for &(numer, denom) in &[(1u32, 1000u32), (1, 100), (1, 10), (1, 2)] {
            let (a, b) = bits_bernoulli_pair(1_000_000, numer, denom, SEED_DIFF);
            check_one(&a, false);
            check_ops(&a, &b);
        }
    }

    #[test]
    #[should_panic(expected = "bitmap universe mismatch")]
    fn mismatched_universe_panics() {
        let a = BitmapCandidates::from_bits(&bits_from_fn(64, |_| true));
        let b = BitmapCandidates::from_bits(&bits_from_fn(65, |_| true));
        let _ = a.intersect(&b);
    }
}
