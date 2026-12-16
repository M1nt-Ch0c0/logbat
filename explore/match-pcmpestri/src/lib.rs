//! 字面量子串匹配的探索实现。语义见 `docs/kernel.md` 第 6 节。
//!
//! 敏感路径对照 `memchr::memmem` 与 SSE4.2 `pcmpestri`（Equal Ordered，imm8 = `0x0C`）。
//! 不用 `pcmpistri`（它把 NUL 当结尾），不用 AVX-512。
//! ASCII fold 只折 `A-Z`/`a-z`，不是 Unicode；fold 不走 `pcmpestri`。
//! 结论见 `docs/archive/README.md`。

#[cfg(target_arch = "x86_64")]
mod sse;

use logbat_types::{ByteOffset, ByteSpan, Error};

#[derive(Clone, Copy, Debug)]
pub struct PcmpestriTiming {
    /// 结果喂回下一次输入的纳秒/次。含一次 xor 与 movd，比裸指令略高。
    pub dependent_ns: f64,
    /// 相邻调用互不依赖时的纳秒/次。
    pub independent_ns: f64,
    /// 依赖链的 TSC 周期/次。TSC 不一定等于睿频后的核心周期。
    pub dependent_tsc_cycles: f64,
    pub independent_tsc_cycles: f64,
    pub tsc_hz: f64,
}

/// `pcmpestri` 的 imm8。
///
/// - bits\[1:0\] = 00：unsigned bytes。这两位是数据格式，不是比较模式。
/// - bits\[3:2\] = 11：Equal Ordered。
/// - bits\[5:4\] = 00：positive polarity（要匹配，不是“不相等”）。
/// - bit 6 = 0：最低有效位下标。
///
/// 所以立即数是 `0x0C`，不是把模式 11b 塞进低两位的 `0x03`。
pub const PCMPESTRI_EQUAL_ORDERED_IMM8: i32 = 0x0C;

/// 敏感路径是否改用 `pcmpestri`。只有它在短词、长词、短语上稳定赢过 memmem 才为真。
/// 测量见 `docs/archive/README.md`。默认否。
const CHOSEN_SENSITIVE_IS_PCMP: bool = false;

/// fold 是否改用分配折叠缓冲的实现。只有它比 memchr 加速的 fold 更快才为真。
const CHOSEN_FOLD_IS_ALLOC: bool = false;

/// 朴素标量。敏感和 fold 都走逐窗口比较，不调用 memchr，也不用 SIMD。
pub fn find_baseline(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    find_scalar(base, hay, needle, ascii_case_fold, out)
}

/// 敏感路径用 `memchr::memmem`，命中后从下一字节继续，重叠全报。
///
/// fold 没有 ASCII-fold 的 memmem API：用 `memchr`/`memchr2` 找首字节，再逐字节核对。
/// 不分配整块折叠后的 hay。分配折叠缓冲的对照是 [`find_fold_alloc`]。
pub fn find_memmem(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    if ascii_case_fold {
        return find_fold_memchr(base, hay, needle, out);
    }
    find_memmem_exact(base, hay, needle, out)
}

/// 先把 hay 和 needle 折成小写副本，再交给 memmem。每次调用分配这两块缓冲。
///
/// `ascii_case_fold == false` 时不分配，直接走 memmem。fold 只折 `A-Z`，不是 Unicode。
pub fn find_fold_alloc(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    if !ascii_case_fold {
        return find_memmem_exact(base, hay, needle, out);
    }
    if hay.len() < needle.len() {
        return Ok(());
    }
    let hay_f = alloc_folded(hay);
    let needle_f = alloc_folded(needle);
    find_memmem_exact(base, &hay_f, &needle_f, out)
}

/// needle 长度 1..=16 时用 `pcmpestri` Equal Ordered（imm8 = [`PCMPESTRI_EQUAL_ORDERED_IMM8`]）。
/// EAX 是 needle 长，EDX 是窗口长。命中后从下一字节继续。
/// needle 长于 16 时只用该指令确认前 16 字节，其余标量核对。
///
/// fold 打开时不用这条指令（它不能忽略大小写）。fold 走标量：仅对 `A-Z` 做 `OR 0x20`。
/// 裸 `OR 0x20` 会把 `0x84` 折成 `0xA4`，从而把 `Ä`/`ä` 判等，所以必须先限制在 `A-Z`。
/// 没有 SSE4.2 时回退标量。
pub fn find_pcmpestri(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    if ascii_case_fold {
        return find_scalar(base, hay, needle, true, out);
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("sse4.2") {
            // SAFETY: 运行时确认有 SSE4.2。搜索内部只读 hay/needle 的合法长度。
            return unsafe { sse::find_pcmpestri_sse(base, hay, needle, out) };
        }
    }
    find_scalar(base, hay, needle, false, out)
}

/// 敏感：memmem，除非 `pcmpestri` 稳定更快（[`CHOSEN_SENSITIVE_IS_PCMP`]）。
/// fold：memchr 加速的标量核对，除非分配折叠缓冲更快（[`CHOSEN_FOLD_IS_ALLOC`]）。
pub fn find_chosen(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if ascii_case_fold {
        if CHOSEN_FOLD_IS_ALLOC {
            find_fold_alloc(base, hay, needle, true, out)
        } else {
            find_memmem(base, hay, needle, true, out)
        }
    } else if CHOSEN_SENSITIVE_IS_PCMP {
        find_pcmpestri(base, hay, needle, false, out)
    } else {
        find_memmem(base, hay, needle, false, out)
    }
}

/// 依赖链与独立吞吐。没有 SSE4.2 时返回 `None`。
pub fn time_pcmpestri_op(iters: u64) -> Option<PcmpestriTiming> {
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("sse4.2") {
            // SAFETY: 同上，探测只碰函数内部的寄存器。
            return Some(unsafe { sse::time_pcmpestri_op(iters) });
        }
    }
    let _ = iters;
    None
}

fn find_scalar(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    let n = needle.len();
    if hay.len() < n {
        return Ok(());
    }
    if fold {
        for (i, window) in hay.windows(n).enumerate() {
            if eq_fold(window, needle) {
                push_hit(out, base, i, n);
            }
        }
    } else {
        for (i, window) in hay.windows(n).enumerate() {
            if window == needle {
                push_hit(out, base, i, n);
            }
        }
    }
    Ok(())
}

fn find_memmem_exact(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    debug_assert!(!needle.is_empty());
    let n = needle.len();
    if hay.len() < n {
        return Ok(());
    }
    let finder = memchr::memmem::Finder::new(needle);
    let mut start = 0usize;
    loop {
        if start > hay.len() - n {
            break;
        }
        match finder.find(&hay[start..]) {
            Some(rel) => {
                let at = start + rel;
                push_hit(out, base, at, n);
                // 重叠：下一处可能从 at+1 开始，不能跳过 needle 全长。
                start = at + 1;
            }
            None => break,
        }
    }
    Ok(())
}

fn find_fold_memchr(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    debug_assert!(!needle.is_empty());
    let n = needle.len();
    if hay.len() < n {
        return Ok(());
    }
    let b0 = needle[0];
    let mut start = 0usize;
    if is_ascii_letter(b0) {
        let lo = b0 | 0x20;
        let up = lo ^ 0x20;
        while start <= hay.len() - n {
            match memchr::memchr2(lo, up, &hay[start..]) {
                Some(rel) => {
                    let at = start + rel;
                    if at + n > hay.len() {
                        break;
                    }
                    if eq_fold(&hay[at..at + n], needle) {
                        push_hit(out, base, at, n);
                    }
                    start = at + 1;
                }
                None => break,
            }
        }
    } else {
        while start <= hay.len() - n {
            match memchr::memchr(b0, &hay[start..]) {
                Some(rel) => {
                    let at = start + rel;
                    if at + n > hay.len() {
                        break;
                    }
                    if eq_fold(&hay[at..at + n], needle) {
                        push_hit(out, base, at, n);
                    }
                    start = at + 1;
                }
                None => break,
            }
        }
    }
    Ok(())
}

fn alloc_folded(src: &[u8]) -> Vec<u8> {
    let mut dst = Vec::with_capacity(src.len());
    // SAFETY: 容量等于 src.len()，下面按下标写满每个字节后才 set_len。
    unsafe {
        let uninit = dst.spare_capacity_mut();
        for i in 0..src.len() {
            uninit[i].write(fold_byte(src[i]));
        }
        dst.set_len(src.len());
    }
    dst
}

#[inline(always)]
fn fold_byte(b: u8) -> u8 {
    if is_ascii_letter(b) && b < b'a' {
        b | 0x20
    } else {
        b
    }
}

#[inline(always)]
fn is_ascii_letter(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

/// 仅当两字节相等，或只差 0x20 且折完落在 `a-z`，才算相等。
/// 因此 `@`/` 与 `[`/`{` 以及 `Ä` 的 `0x84`/`0xA4` 都不折。
#[inline(always)]
fn ascii_fold_eq(a: u8, b: u8) -> bool {
    let diff = a ^ b;
    diff == 0 || (diff == 0x20 && (a | 0x20).wrapping_sub(b'a') <= (b'z' - b'a'))
}

#[inline(always)]
fn eq_fold(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() == needle.len()
        && hay
            .iter()
            .zip(needle.iter())
            .all(|(&a, &b)| ascii_fold_eq(a, b))
}

#[inline(always)]
fn push_hit(out: &mut Vec<ByteSpan>, base: ByteOffset, at: usize, n: usize) {
    let start = base + at as u64;
    out.push(ByteSpan::new(start, start + n as u64));
}
