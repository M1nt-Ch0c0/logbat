//! 升序去重的 `u32` 行号。`next_from` 用二分。

use std::cmp::Ordering;

use logbat_types::{CandidateSet, Error};

use crate::{check_range, debug_same_universe};

/// 升序、无重复的行号数组。
#[derive(Clone, Debug)]
pub struct SortedCandidates {
    universe: u32,
    lines: Vec<u32>,
}

impl SortedCandidates {
    /// `bits.len()` 就是 universe。输出严格升序且无重复。
    pub fn from_bits(bits: &[bool]) -> Self {
        debug_assert!(bits.len() <= u32::MAX as usize);
        let mut lines = Vec::new();
        for (i, &bit) in bits.iter().enumerate() {
            if bit {
                lines.push(i as u32);
            }
        }
        Self {
            universe: bits.len() as u32,
            lines,
        }
    }

    pub fn intersect(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        let mut lines = Vec::with_capacity(self.lines.len().min(other.lines.len()));
        let mut i = 0;
        let mut j = 0;
        while i < self.lines.len() && j < other.lines.len() {
            match self.lines[i].cmp(&other.lines[j]) {
                Ordering::Less => i += 1,
                Ordering::Greater => j += 1,
                Ordering::Equal => {
                    lines.push(self.lines[i]);
                    i += 1;
                    j += 1;
                }
            }
        }
        Self {
            universe: self.universe,
            lines,
        }
    }

    pub fn union(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        let mut lines = Vec::with_capacity(self.lines.len() + other.lines.len());
        let mut i = 0;
        let mut j = 0;
        while i < self.lines.len() && j < other.lines.len() {
            match self.lines[i].cmp(&other.lines[j]) {
                Ordering::Less => {
                    lines.push(self.lines[i]);
                    i += 1;
                }
                Ordering::Greater => {
                    lines.push(other.lines[j]);
                    j += 1;
                }
                Ordering::Equal => {
                    lines.push(self.lines[i]);
                    i += 1;
                    j += 1;
                }
            }
        }
        lines.extend_from_slice(&self.lines[i..]);
        lines.extend_from_slice(&other.lines[j..]);
        Self {
            universe: self.universe,
            lines,
        }
    }

    /// `self` 且非 `other`。
    pub fn subtract(&self, other: &Self) -> Self {
        debug_same_universe(self.universe, other.universe);
        let mut lines = Vec::with_capacity(self.lines.len());
        let mut j = 0;
        for &line in &self.lines {
            while j < other.lines.len() && other.lines[j] < line {
                j += 1;
            }
            if j < other.lines.len() && other.lines[j] == line {
                continue;
            }
            lines.push(line);
        }
        Self {
            universe: self.universe,
            lines,
        }
    }

    /// 已占用的行号字节（`len * 4`）。不含容量余量。
    pub fn index_bytes(&self) -> u64 {
        (self.lines.len() * std::mem::size_of::<u32>()) as u64
    }
}

impl CandidateSet for SortedCandidates {
    fn universe(&self) -> u32 {
        self.universe
    }

    fn count(&self) -> u64 {
        self.lines.len() as u64
    }

    #[inline]
    fn contains(&self, line: u32) -> bool {
        if line >= self.universe {
            return false;
        }
        self.lines.binary_search(&line).is_ok()
    }

    #[inline]
    fn next_from(&self, pos: u32) -> Option<u32> {
        if pos >= self.universe {
            return None;
        }
        let idx = self.lines.partition_point(|&line| line < pos);
        self.lines.get(idx).copied()
    }

    #[inline]
    fn collect_range(&self, start: u32, end: u32, out: &mut Vec<u32>) -> Result<(), Error> {
        check_range(self.universe, start, end)?;
        let idx = self.lines.partition_point(|&line| line < start);
        for &line in &self.lines[idx..] {
            if line >= end {
                break;
            }
            out.push(line);
        }
        Ok(())
    }
}
