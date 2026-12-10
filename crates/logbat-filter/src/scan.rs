//! 顺序标记：每个行号一个字节，0 或 1。
//!
//! `next_from` 从 `pos` 起逐字节线性扫描。这不是排序行号数组，也不用尾随零跳过空字。

use logbat_types::{CandidateSet, Error};

use crate::{check_range, debug_same_universe};

/// 按行号顺序存放的标记。查找是线性扫描。
#[derive(Clone, Debug)]
pub struct ScanCandidates {
    universe: u32,
    marks: Vec<u8>,
    count: u64,
}

impl ScanCandidates {
    /// `bits.len()` 就是 universe。
    pub fn from_bits(bits: &[bool]) -> Self {
        debug_assert!(bits.len() <= u32::MAX as usize);
        let mut marks = vec![0u8; bits.len()];
        let mut count = 0u64;
        for (i, &bit) in bits.iter().enumerate() {
            if bit {
                marks[i] = 1;
                count += 1;
            }
        }
        Self {
            universe: bits.len() as u32,
            marks,
            count,
        }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        let mut marks = vec![0u8; self.marks.len()];
        let mut count = 0u64;
        for i in 0..self.marks.len() {
            let b = other.marks.get(i).copied().unwrap_or(0);
            let v = self.marks[i] & b;
            if v != 0 {
                count += 1;
            }
            marks[i] = v;
        }
        Self {
            universe: self.universe,
            marks,
            count,
        }
    }

    pub fn union(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        let mut marks = vec![0u8; self.marks.len()];
        let mut count = 0u64;
        for i in 0..self.marks.len() {
            let b = other.marks.get(i).copied().unwrap_or(0);
            let v = self.marks[i] | b;
            if v != 0 {
                count += 1;
            }
            marks[i] = v;
        }
        Self {
            universe: self.universe,
            marks,
            count,
        }
    }

    /// `self` 且非 `other`。
    pub fn subtract(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        let mut marks = vec![0u8; self.marks.len()];
        let mut count = 0u64;
        for i in 0..self.marks.len() {
            let b = other.marks.get(i).copied().unwrap_or(0);
            let v = self.marks[i] & !b;
            if v != 0 {
                count += 1;
            }
            marks[i] = v;
        }
        Self {
            universe: self.universe,
            marks,
            count,
        }
    }

    /// 已占用的标记字节。不含 `Vec` 的容量余量。
    pub fn index_bytes(&self) -> u64 {
        self.marks.len() as u64
    }
}

impl CandidateSet for ScanCandidates {
    fn universe(&self) -> u32 {
        self.universe
    }

    fn count(&self) -> u64 {
        self.count
    }

    #[inline]
    fn contains(&self, line: u32) -> bool {
        self.marks.get(line as usize).copied().unwrap_or(0) != 0
    }

    #[inline]
    fn next_from(&self, pos: u32) -> Option<u32> {
        if pos >= self.universe {
            return None;
        }
        let start = pos as usize;
        self.marks[start..]
            .iter()
            .position(|&mark| mark != 0)
            .map(|off| pos + off as u32)
    }

    #[inline]
    fn collect_range(&self, start: u32, end: u32, out: &mut Vec<u32>) -> Result<(), Error> {
        check_range(self.universe, start, end)?;
        let start_us = start as usize;
        let end_us = end as usize;
        for (i, &mark) in self.marks[start_us..end_us].iter().enumerate() {
            if mark != 0 {
                out.push(start + i as u32);
            }
        }
        Ok(())
    }
}
