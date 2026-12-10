//! 行起点二分：[`find_plain`] 与 [`find_prefetch`]。
//!
//! 语义与 `SoaIndex::line_at_offset` 相同。`starts` 长度是行数加一：
//! `starts[i]` 是第 i 行的起点，`starts[n]` 是流末尾。偏移落在 `[start, next)`，
//! 等于流末尾或空索引则越界。两条查找的比较和边界更新一致，预取不参与结果。
//!
//! [`find_prefetch`] 在读出当前中点之后，对下一步左右两个可能的中点发 `prefetcht0`
//! （`_mm_prefetch` / `_MM_HINT_T0`）。这是 SSE 提示，不是 AVX-512。

use logbat_types::{Error, XorShift64};

/// 普通二分。与 `slice::partition_point(|&start| start <= offset) - 1` 相同。
#[inline(never)]
pub fn find_plain(starts: &[u64], offset: u64) -> Result<u64, Error> {
    find::<false>(starts, offset)
}

/// 同一二分，循环里预取下一步的一个或两个中点。
#[inline(never)]
pub fn find_prefetch(starts: &[u64], offset: u64) -> Result<u64, Error> {
    find::<true>(starts, offset)
}

#[inline(always)]
fn find<const PREFETCH: bool>(starts: &[u64], offset: u64) -> Result<u64, Error> {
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
    let mut lo = 0usize;
    let mut hi = starts.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        // 当前中点先加载。预取的是下一步的中点，不改变这次比较。
        let value = unsafe { *starts.get_unchecked(mid) };
        if PREFETCH {
            prefetch_next(starts, lo, hi, mid);
        }
        if value <= offset {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    Ok((lo - 1) as u64)
}

/// 下一步若走左（`hi = mid`），中点是 `lo + (mid - lo) / 2`；
/// 若走右（`lo = mid + 1`），中点是 `(mid + 1) + (hi - (mid + 1)) / 2`。
/// 右半为空时只预取左中点。指针都落在 `starts` 里。
#[inline(always)]
fn prefetch_next(starts: &[u64], lo: usize, hi: usize, mid: usize) {
    let left = lo + (mid - lo) / 2;
    let right_raw = (mid + 1) + (hi - (mid + 1)) / 2;
    let right = if right_raw < starts.len() {
        right_raw
    } else {
        left
    };
    debug_assert!(left < starts.len());
    prefetch_t0(unsafe { starts.as_ptr().add(left) });
    if right != left {
        debug_assert!(right < starts.len());
        prefetch_t0(unsafe { starts.as_ptr().add(right) });
    }
}

#[inline(always)]
fn prefetch_t0(ptr: *const u64) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        std::arch::x86_64::_mm_prefetch(ptr.cast::<i8>(), std::arch::x86_64::_MM_HINT_T0);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = ptr;
    }
}

/// 合成行起点。不分配字节流；超过 4 GiB 的起点只是 `u64`。
///
/// 行长分布与 `logbat-index` 基准相同：多数短行，少量长行。每行至少 1 字节，
/// 非末行再加 LF 或 CRLF，因此 `starts` 严格递增。
pub fn synth_starts(lines: usize, origin: u64, seed: u64) -> Vec<u64> {
    let mut rng = XorShift64::new(seed);
    let mut starts = Vec::with_capacity(lines.saturating_add(1));
    let mut pos = origin;
    starts.push(pos);
    for i in 0..lines {
        let content_len = next_len(&mut rng);
        let term: u64 = if i + 1 == lines {
            0
        } else if rng.gen(5) == 0 {
            2
        } else {
            1
        };
        pos += content_len + term;
        starts.push(pos);
    }
    starts
}

fn next_len(rng: &mut XorShift64) -> u64 {
    match rng.gen(100) {
        0..=59 => 1 + u64::from(rng.gen(40)),
        60..=84 => 41 + u64::from(rng.gen(200)),
        85..=96 => 241 + u64::from(rng.gen(2_000)),
        _ => 2_241 + u64::from(rng.gen(12_000)),
    }
}
