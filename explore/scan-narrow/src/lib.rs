//! 只回答一件事：主线 AVX2 每发现一个 LF 就写一个 24 字节的 `LineSpan`。
//! 平均行长大约 72 字节时，写出量和输入量是同一个数量级。
//! 这里改成热循环只把换行下标收成紧凑整数，循环结束后再展开成 `LineSpan`。
//!
//! 断行规则和 `scan_avx2` 相同，见 `docs/kernel.md` 第 4 节：只在 LF 断行；
//! LF 前一字节是 CR（含上一块末尾的 `prev_was_cr`）则终结符为 2，CR 不算内容；
//! 空行照样记下来；块尾的半行和块尾 CR 仍由 `finish` 携带。
//!
//! - `scan_wide`：直接调用 `logbat_scan::scan_avx2`。
//! - `scan_narrow`：同一段对齐 AVX2。热循环不 `push` `LineSpan`。
//!   每个 LF 收成一个 `u32`：低 31 位是块内下标，最低位是 CRLF。
//!   块首不对齐和块尾不足 32 字节的标量段也写入同一张表。
//!   没有 AVX2，或单块超过 2 GiB（下标放不进 31 位）时逐字节，结果仍正确。

use std::cell::RefCell;

use logbat_types::{ByteOffset, LineSpan, ScanState};

/// 下标占低 31 位，最高位留给 CRLF 标记。超过这个长度的单块走标量。
const MAX_INDEXED: usize = 1 << 31;

thread_local! {
    /// 跨调用复用。`out` 由调用方留着，这张表是本实现自己的暂存，不能每次 malloc。
    static RECS: RefCell<Vec<u32>> = RefCell::new(Vec::new());
}

#[inline(always)]
fn line_start_of(base: ByteOffset, state: ScanState) -> ByteOffset {
    match state.partial_start {
        Some(start) => start,
        None => base,
    }
}

#[inline(always)]
fn finish(
    base: ByteOffset,
    buf: &[u8],
    line_start: ByteOffset,
    prev_was_cr: bool,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    let end = base + buf.len() as u64;
    if buf.is_empty() {
        if eof {
            if line_start != end {
                out.push(LineSpan::new(line_start, end, 0));
            }
            return ScanState::default();
        }
        if line_start == end {
            return ScanState::default();
        }
        return ScanState::new(Some(line_start), prev_was_cr);
    }
    if line_start == end {
        return ScanState::default();
    }
    if eof {
        out.push(LineSpan::new(line_start, end, 0));
        return ScanState::default();
    }
    let prev_cr = buf[buf.len() - 1] == b'\r';
    ScanState::new(Some(line_start), prev_cr)
}

/// `u32`：bit0 = 该 LF 是 CRLF，高 31 位 = 块内下标。
#[inline(always)]
fn pack(idx: usize, cr: bool) -> u32 {
    debug_assert!(idx < MAX_INDEXED);
    ((idx as u32) << 1) | u32::from(cr)
}

/// # Safety
/// `dst` 指向至少还能再写一个 `u32` 的已分配容量。`idx < MAX_INDEXED`。
#[inline(always)]
unsafe fn record_one(dst: *mut u32, n: &mut usize, idx: usize, cr: bool) {
    dst.add(*n).write(pack(idx, cr));
    *n += 1;
}

/// 标量段。只追加紧凑记录，不写 `LineSpan`。
///
/// # Safety
/// `dst` 的容量至少还能容纳 `[from, to)` 里的每个 LF。`to <= buf.len()`。
#[inline(always)]
unsafe fn record_span(
    buf: &[u8],
    from: usize,
    to: usize,
    prev_was_cr: bool,
    dst: *mut u32,
    n: &mut usize,
) {
    let p = buf.as_ptr();
    let mut i = from;
    while i < to {
        if *p.add(i) == b'\n' {
            let cr = if i == 0 {
                prev_was_cr
            } else {
                *p.add(i - 1) == b'\r'
            };
            record_one(dst, n, i, cr);
        }
        i += 1;
    }
}

/// 掩码来自刚加载的 32 字节，`chunk + bit` 落在这块里，且该字节是 LF。
/// `chunk > 0`，所以每个下标都能回看前一字节，热循环里不再判断下标 0。
///
/// # Safety
/// `dst` 的容量至少还能容纳 `bits.count_ones()` 个记录。
/// `chunk >= 1`，`chunk + bit < MAX_INDEXED`。
#[inline(always)]
unsafe fn record_mask(
    mut bits: u32,
    chunk: usize,
    dst: *mut u32,
    n: &mut usize,
    buf_ptr: *const u8,
) {
    debug_assert!(chunk >= 1);
    while bits != 0 {
        let bit = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        let idx = chunk + bit;
        let cr = *buf_ptr.add(idx - 1) == b'\r';
        record_one(dst, n, idx, cr);
    }
}

/// 循环外把紧凑表展开成 `LineSpan`。空行也逐条写出，不跳过。
#[inline(never)]
fn expand_records(
    base: ByteOffset,
    recs: &[u32],
    line_start: &mut ByteOffset,
    out: &mut Vec<LineSpan>,
) {
    if recs.is_empty() {
        return;
    }
    // 已知条数。留够再裸写，避免展开循环里再做容量检查。
    out.reserve(recs.len());
    let dst = out.as_mut_ptr();
    let mut n = out.len();
    let mut ls = *line_start;
    for &rec in recs {
        let idx = u64::from(rec >> 1);
        let cr = u64::from(rec & 1);
        let abs = base + idx;
        debug_assert!(cr == 0 || abs > 0, "prev_was_cr 为真时 base 必须大于 0");
        // SAFETY: `reserve` 保证 `n < capacity`。`LineSpan` 是 Copy，`write` 初始化这一格。
        unsafe {
            dst.add(n).write(LineSpan::new(ls, abs - cr, 1 + cr as u8));
        }
        n += 1;
        ls = abs + 1;
    }
    // SAFETY: `out.len()..n` 都已 `write` 过。
    unsafe { out.set_len(n) };
    *line_start = ls;
}

fn scan_compact_scalar(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
    recs: &mut Vec<u32>,
) -> ScanState {
    let mut line_start = line_start_of(base, state);
    let len = buf.len();
    debug_assert!(len <= MAX_INDEXED);
    recs.clear();
    recs.reserve(len);
    let mut n = 0usize;
    // SAFETY: `reserve(len)` 之后容量不少于 `len`，LF 个数不超过 `len`。
    unsafe { record_span(buf, 0, len, state.prev_was_cr, recs.as_mut_ptr(), &mut n) };
    // SAFETY: 前 `n` 个记录都已写入。
    unsafe { recs.set_len(n) };
    expand_records(base, recs, &mut line_start, out);
    finish(base, buf, line_start, state.prev_was_cr, eof, out)
}

/// 直接调用主线 AVX2。签名是 `ScanFn`。
pub fn scan_wide(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    logbat_scan::scan_avx2(base, buf, state, eof, out)
}

/// 紧凑下标路径。签名是 `ScanFn`。
pub fn scan_narrow(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    // 下标放不进 31 位就不要截断。这条路径不参与 8MiB 基准。
    if buf.len() > MAX_INDEXED {
        return logbat_scan::scan_scalar(base, buf, state, eof, out);
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            return RECS.with(|cell| {
                let mut recs = cell.borrow_mut();
                // SAFETY: 上面刚确认当前 CPU 有 AVX2，且 `buf.len()` 放得进 31 位。
                unsafe { scan_narrow_avx2(base, buf, state, eof, out, &mut recs) }
            });
        }
    }
    RECS.with(|cell| {
        let mut recs = cell.borrow_mut();
        scan_compact_scalar(base, buf, state, eof, out, &mut recs)
    })
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn scan_narrow_avx2(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
    recs: &mut Vec<u32>,
) -> ScanState {
    use std::arch::x86_64::{
        _mm256_cmpeq_epi8, _mm256_load_si256, _mm256_movemask_epi8, _mm256_set1_epi8, __m256i,
    };

    let len = buf.len();
    let mut line_start = line_start_of(base, state);
    let prev = state.prev_was_cr;
    if len == 0 {
        return finish(base, buf, line_start, prev, eof, out);
    }

    recs.clear();
    // 一行最多一个 LF。容量按字节数留，热循环里不再扩容，也不写 LineSpan。
    recs.reserve(len);
    let dst = recs.as_mut_ptr();
    let mut n = 0usize;

    let ptr = buf.as_ptr();
    let mis = (ptr as usize) & 31;
    // 先把指针补到 32 字节对齐，后面用对齐加载。标量段也只记入同一张紧凑表。
    // 对齐起点再多标量一个字节，让后面的 SIMD 下标都 >= 1，热循环不必判断下标 0。
    let mut i = if mis == 0 { 0 } else { (32 - mis).min(len) };
    if i == 0 && len > 0 {
        i = 1;
    }
    record_span(buf, 0, i, prev, dst, &mut n);

    let lf = _mm256_set1_epi8(b'\n' as i8);
    // 标量补过字节 0 之后，128 字节循环的起点可能还没对齐。先标量走到下一处对齐。
    if i < len && ((ptr.add(i) as usize) & 31) != 0 {
        let aligned = (i + 31) & !31;
        let align_to = aligned.min(len);
        record_span(buf, i, align_to, prev, dst, &mut n);
        i = align_to;
    }
    if len - i >= 128 {
        let avail = len - i;
        let bulk_end = i + (avail - avail % 128);
        while i < bulk_end {
            debug_assert_eq!((ptr.add(i) as usize) & 31, 0);
            debug_assert!(i >= 1);
            // 四组 32 字节。掩码先全部落到 GPR，再记紧凑下标。
            // 组与组之间的 CR/LF 靠回看前一字节，不在这里写 LineSpan。
            let mut ma = _mm256_movemask_epi8(_mm256_cmpeq_epi8(
                _mm256_load_si256(ptr.add(i) as *const __m256i),
                lf,
            )) as u32;
            let mut mb = _mm256_movemask_epi8(_mm256_cmpeq_epi8(
                _mm256_load_si256(ptr.add(i + 32) as *const __m256i),
                lf,
            )) as u32;
            let mut mc = _mm256_movemask_epi8(_mm256_cmpeq_epi8(
                _mm256_load_si256(ptr.add(i + 64) as *const __m256i),
                lf,
            )) as u32;
            let mut md = _mm256_movemask_epi8(_mm256_cmpeq_epi8(
                _mm256_load_si256(ptr.add(i + 96) as *const __m256i),
                lf,
            )) as u32;
            core::arch::asm!(
                "/* {ma:e} {mb:e} {mc:e} {md:e} */",
                ma = inout(reg) ma,
                mb = inout(reg) mb,
                mc = inout(reg) mc,
                md = inout(reg) md,
                options(nomem, nostack, preserves_flags),
            );
            if (ma | mb | mc | md) != 0 {
                record_mask(ma, i, dst, &mut n, ptr);
                record_mask(mb, i + 32, dst, &mut n, ptr);
                record_mask(mc, i + 64, dst, &mut n, ptr);
                record_mask(md, i + 96, dst, &mut n, ptr);
            }
            i += 128;
        }
    }
    while i + 32 <= len {
        debug_assert_eq!((ptr.add(i) as usize) & 31, 0);
        debug_assert!(i >= 1);
        let v = _mm256_load_si256(ptr.add(i) as *const __m256i);
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, lf)) as u32;
        record_mask(mask, i, dst, &mut n, ptr);
        i += 32;
    }
    record_span(buf, i, len, prev, dst, &mut n);

    debug_assert!(n <= recs.capacity());
    // SAFETY: `0..n` 都由 `record_one` 写入。容量是 `reserve` 留下的。
    recs.set_len(n);
    expand_records(base, recs, &mut line_start, out);
    finish(base, buf, line_start, prev, eof, out)
}
