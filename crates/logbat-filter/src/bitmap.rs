//! 位图。`next_from` 用 `trailing_zeros` 跳过空位；空字的尾随零是 64，整字跳过。

use logbat_types::{CandidateSet, Error};

use crate::{check_range, debug_same_universe};

/// `Vec<u64>` 位图。第 `line` 行落在第 `line / 64` 个字的第 `line % 64` 位。
#[derive(Clone, Debug)]
pub struct BitmapCandidates {
    universe: u32,
    words: Vec<u64>,
    count: u64,
}

impl BitmapCandidates {
    /// `bits.len()` 就是 universe。universe 之外的高位保持 0。
    pub fn from_bits(bits: &[bool]) -> Self {
        debug_assert!(bits.len() <= u32::MAX as usize);
        let nwords = bits.len().div_ceil(64);
        let mut words = vec![0u64; nwords];
        let mut count = 0u64;
        for (i, &bit) in bits.iter().enumerate() {
            if bit {
                words[i / 64] |= 1u64 << (i % 64);
                count += 1;
            }
        }
        Self {
            universe: bits.len() as u32,
            words,
            count,
        }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        Self::from_words(self.universe, self.zip_words(other, |a, b| a & b))
    }

    pub fn union(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        Self::from_words(self.universe, self.zip_words(other, |a, b| a | b))
    }

    /// `self` 且非 `other`。
    pub fn subtract(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        Self::from_words(self.universe, self.zip_words(other, |a, b| a & !b))
    }

    fn zip_words(&self, other: &Self, op: impl Fn(u64, u64) -> u64) -> Vec<u64> {
        let mut words = Vec::with_capacity(self.words.len());
        for i in 0..self.words.len() {
            let b = other.words.get(i).copied().unwrap_or(0);
            words.push(op(self.words[i], b));
        }
        words
    }

    fn from_words(universe: u32, words: Vec<u64>) -> Self {
        let count = popcount_words(&words);
        Self {
            universe,
            words,
            count,
        }
    }

    /// 已占用的字字节（`words.len() * 8`）。不含容量余量。
    pub fn index_bytes(&self) -> u64 {
        (self.words.len() * std::mem::size_of::<u64>()) as u64
    }
}

impl CandidateSet for BitmapCandidates {
    fn universe(&self) -> u32 {
        self.universe
    }

    fn count(&self) -> u64 {
        self.count
    }

    #[inline]
    fn contains(&self, line: u32) -> bool {
        if line >= self.universe {
            return false;
        }
        let word = self.words[(line / 64) as usize];
        (word >> (line % 64)) & 1 == 1
    }

    #[inline]
    fn next_from(&self, pos: u32) -> Option<u32> {
        if pos >= self.universe {
            return None;
        }
        let mut wi = (pos / 64) as usize;
        // 掩掉本字里 `< pos` 的位。空字（或掩完以后为空）的 trailing_zeros 是 64，整字跳过。
        let mask = !0u64 << (pos % 64);
        let mut word = self.words[wi] & mask;
        loop {
            let tz = word.trailing_zeros();
            if tz < 64 {
                let line = (wi as u32) * 64 + tz;
                if line < self.universe {
                    return Some(line);
                }
                return None;
            }
            wi += 1;
            if wi >= self.words.len() {
                return None;
            }
            word = self.words[wi];
        }
    }

    #[inline]
    fn collect_range(&self, start: u32, end: u32, out: &mut Vec<u32>) -> Result<(), Error> {
        check_range(self.universe, start, end)?;
        let mut pos = start;
        while pos < end {
            match self.next_from(pos) {
                Some(line) if line < end => {
                    out.push(line);
                    pos = line + 1;
                }
                _ => break,
            }
        }
        Ok(())
    }
}

/// 位图基数。有 POPCNT 时用 `_popcnt64`，否则用可移植的 `count_ones`。
///
/// 默认 release 不传 `+popcnt`，`count_ones` 会被编成 SSE2 SWAR。
/// `explore/popcnt-count` 里，15625 个 word 的求和在 10% 和 50% 上都快 50% 以上，两次运行都过了 15% 的采用线。
/// 不改 `next_from`，也不把 `+popcnt` 写进整个 crate 的编译参数。
#[allow(unsafe_code)]
fn popcount_words(words: &[u64]) -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("popcnt") {
            // SAFETY: 运行时确认有 POPCNT。`_popcnt64` 只读这个整数。
            return unsafe { popcount_words_popcnt(words) };
        }
    }
    words.iter().map(|w| u64::from(w.count_ones())).sum()
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "popcnt")]
#[allow(unsafe_code)]
unsafe fn popcount_words_popcnt(words: &[u64]) -> u64 {
    use std::arch::x86_64::_popcnt64;
    let mut n = 0u64;
    let mut chunks = words.chunks_exact(4);
    for c in chunks.by_ref() {
        n += _popcnt64(c[0] as i64) as u64;
        n += _popcnt64(c[1] as i64) as u64;
        n += _popcnt64(c[2] as i64) as u64;
        n += _popcnt64(c[3] as i64) as u64;
    }
    for &w in chunks.remainder() {
        n += _popcnt64(w as i64) as u64;
    }
    n
}

#[cfg(test)]
mod popcount_tests {
    use super::popcount_words;

    #[test]
    fn popcount_matches_count_ones() {
        let words = [
            0u64,
            1,
            u64::MAX,
            0x5555_5555_5555_5555,
            0x8000_0000_0000_0001,
            0x0F0F_0F0F_0F0F_0F0F,
        ];
        let expect: u64 = words.iter().map(|w| u64::from(w.count_ones())).sum();
        assert_eq!(popcount_words(&words), expect);
        let mut more = vec![0u64; 65];
        for (i, w) in more.iter_mut().enumerate() {
            *w = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        let expect: u64 = more.iter().map(|w| u64::from(w.count_ones())).sum();
        assert_eq!(popcount_words(&more), expect);
    }
}
