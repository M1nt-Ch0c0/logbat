//! 只回答一件事：主线 AVX2 热循环里那条 `vpbroadcastb` 提到循环外，会不会稳定更快。
//!
//! 两份实现都按 `crates/logbat-scan` 的 `scan_avx2_inner` 切行：只在 LF 断行，
//! LF 前一字节是 CR（含上一块）则终结符为 2，空行照样发出。差别只有 LF 广播的位置。
//!
//! - `scan_broadcast_inside`：同一段 4×32 循环，每 128 字节一条 rip 相对的 `vpbroadcastb`。
//! - `scan_broadcast_hoisted`：同一条 `vpbroadcastb` 只在进循环前做一次，循环里复用那个 ymm。
//!
//! 两边都先按「一行最多一个 LF」把 `Vec` 留够，热路径不再扩容。否则调用会把 ymm
//! 打掉，LLVM 要么把广播做回循环里，要么每轮从栈上重载。空行仍然逐条写出。

use logbat_types::{ByteOffset, LineSpan, ScanState};

#[inline(always)]
fn line_start_of(base: ByteOffset, state: ScanState) -> ByteOffset {
    match state.partial_start {
        Some(start) => start,
        None => base,
    }
}

/// # Safety
/// `idx < buf.len()`，且 `buf[idx] == b'\n'`。
#[inline(always)]
unsafe fn feed(
    out: &mut Vec<LineSpan>,
    line_start: &mut ByteOffset,
    base: ByteOffset,
    idx: usize,
    buf: &[u8],
    prev_was_cr: bool,
) {
    let abs = base + idx as u64;
    let cr = if idx == 0 {
        prev_was_cr
    } else {
        *buf.as_ptr().add(idx - 1) == b'\r'
    };
    let cr_u = u64::from(cr);
    debug_assert!(!cr || abs > 0, "prev_was_cr 为真时 base 必须大于 0");
    out.push(LineSpan::new(
        *line_start,
        abs - cr_u,
        1 + u8::from(cr),
    ));
    *line_start = abs + 1;
}

#[inline(always)]
fn scan_idx_range(
    buf: &[u8],
    base: ByteOffset,
    from: usize,
    to: usize,
    prev_was_cr: bool,
    line_start: &mut ByteOffset,
    out: &mut Vec<LineSpan>,
) {
    let mut i = from;
    while i < to {
        if buf[i] == b'\n' {
            // SAFETY: `i < to <= buf.len()`，且当前字节是 LF。
            unsafe { feed(out, line_start, base, i, buf, prev_was_cr) };
        }
        i += 1;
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

#[cfg(target_arch = "x86_64")]
static LF_BYTE: u8 = b'\n';

/// 调用前已经 `reserve` 过，热路径不再扩容。
/// 掩码来自刚加载的 32 字节，`chunk + bit` 落在这块里，且该字节是 LF。
/// 预先留容量是为了让 LF 广播能留在 ymm 里，而不是为了少报空行。
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn emit_mask_reserved(
    mut bits: u32,
    chunk: usize,
    out: &mut Vec<LineSpan>,
    line_start: &mut ByteOffset,
    base: ByteOffset,
    buf: &[u8],
    prev_was_cr: bool,
) {
    while bits != 0 {
        let bit = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        let idx = chunk + bit;
        let abs = base + idx as u64;
        let cr = if idx == 0 {
            prev_was_cr
        } else {
            *buf.as_ptr().add(idx - 1) == b'\r'
        };
        let cr_u = u64::from(cr);
        let n = out.len();
        debug_assert!(n < out.capacity());
        out.as_mut_ptr().add(n).write(LineSpan::new(
            *line_start,
            abs - cr_u,
            1 + u8::from(cr),
        ));
        out.set_len(n + 1);
        *line_start = abs + 1;
    }
}

#[cfg(target_arch = "x86_64")]
fn reserve_one_line_per_byte(out: &mut Vec<LineSpan>, bytes: usize) {
    // `reserve(n)` 保证还能再放 n 个元素。一行最多一个 LF，n = 字节数就够。
    out.reserve(bytes);
}

/// 没有 AVX2 时的回退。本探索只在 AVX2 上比广播位置，这条路径不参与基准。
fn scan_scalar(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    let mut line_start = line_start_of(base, state);
    scan_idx_range(
        buf,
        base,
        0,
        buf.len(),
        state.prev_was_cr,
        &mut line_start,
        out,
    );
    finish(base, buf, line_start, state.prev_was_cr, eof, out)
}

pub fn scan_broadcast_inside(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: 上面刚确认当前 CPU 有 AVX2。
            return unsafe { scan_broadcast_inside_inner(base, buf, state, eof, out) };
        }
    }
    scan_scalar(base, buf, state, eof, out)
}

pub fn scan_broadcast_hoisted(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: 上面刚确认当前 CPU 有 AVX2。
            return unsafe { scan_broadcast_hoisted_inner(base, buf, state, eof, out) };
        }
    }
    scan_scalar(base, buf, state, eof, out)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn scan_broadcast_inside_inner(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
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

    let ptr = buf.as_ptr();
    let mis = (ptr as usize) & 31;
    // 先把指针补到 32 字节对齐，后面用对齐加载。对齐加载不会跨 64 字节缓存行。
    let mut i = if mis == 0 { 0 } else { (32 - mis).min(len) };
    // 一行最多一个 LF。预先留出容量，热循环里不再扩容。
    reserve_one_line_per_byte(out, len);
    scan_idx_range(buf, base, 0, i, prev, &mut line_start, out);

    if len - i >= 128 {
        let avail = len - i;
        let bulk_end = i + (avail - avail % 128);
        while i < bulk_end {
            debug_assert_eq!((ptr.add(i) as usize) & 31, 0);
            // 和主线一样，每 128 字节一条 rip 相对的 vpbroadcastb。asm 不透明，提不出去。
            let lf: __m256i;
            core::arch::asm!(
                "vpbroadcastb {lf}, byte ptr [rip + {p}]",
                lf = out(ymm_reg) lf,
                p = sym LF_BYTE,
                options(nostack, preserves_flags, readonly),
            );
            // 四组 32 字节。每组末尾的 CR 与下一组开头的 LF 靠回看前一字节合成 CRLF。
            // 掩码先全部落到 GPR，再做位扫描；否则 LLVM 会把还没用完的 YMM 溢到栈上。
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
                emit_mask_reserved(ma, i, out, &mut line_start, base, buf, prev);
                emit_mask_reserved(mb, i + 32, out, &mut line_start, base, buf, prev);
                emit_mask_reserved(mc, i + 64, out, &mut line_start, base, buf, prev);
                emit_mask_reserved(md, i + 96, out, &mut line_start, base, buf, prev);
            }
            i += 128;
        }
    }
    let lf = _mm256_set1_epi8(b'\n' as i8);
    while i + 32 <= len {
        debug_assert_eq!((ptr.add(i) as usize) & 31, 0);
        let v = _mm256_load_si256(ptr.add(i) as *const __m256i);
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, lf)) as u32;
        emit_mask_reserved(mask, i, out, &mut line_start, base, buf, prev);
        i += 32;
    }
    scan_idx_range(buf, base, i, len, prev, &mut line_start, out);
    finish(base, buf, line_start, prev, eof, out)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline(never)]
unsafe fn scan_broadcast_hoisted_inner(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    use std::arch::x86_64::{
        _mm256_cmpeq_epi8, _mm256_load_si256, _mm256_movemask_epi8, __m256i,
    };

    let len = buf.len();
    let mut line_start = line_start_of(base, state);
    let prev = state.prev_was_cr;
    if len == 0 {
        return finish(base, buf, line_start, prev, eof, out);
    }

    let ptr = buf.as_ptr();
    let mis = (ptr as usize) & 31;
    let mut i = if mis == 0 { 0 } else { (32 - mis).min(len) };
    reserve_one_line_per_byte(out, len);
    scan_idx_range(buf, base, 0, i, prev, &mut line_start, out);

    // 同一条 vpbroadcastb，只在进 128 字节循环前做一次。asm 不透明，不能再塞回循环。
    let lf: __m256i;
    core::arch::asm!(
        "vpbroadcastb {lf}, byte ptr [rip + {p}]",
        lf = out(ymm_reg) lf,
        p = sym LF_BYTE,
        options(nostack, preserves_flags, readonly),
    );
    if len - i >= 128 {
        let avail = len - i;
        let bulk_end = i + (avail - avail % 128);
        while i < bulk_end {
            debug_assert_eq!((ptr.add(i) as usize) & 31, 0);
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
                emit_mask_reserved(ma, i, out, &mut line_start, base, buf, prev);
                emit_mask_reserved(mb, i + 32, out, &mut line_start, base, buf, prev);
                emit_mask_reserved(mc, i + 64, out, &mut line_start, base, buf, prev);
                emit_mask_reserved(md, i + 96, out, &mut line_start, base, buf, prev);
            }
            i += 128;
        }
    }
    while i + 32 <= len {
        debug_assert_eq!((ptr.add(i) as usize) & 31, 0);
        let v = _mm256_load_si256(ptr.add(i) as *const __m256i);
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, lf)) as u32;
        emit_mask_reserved(mask, i, out, &mut line_start, base, buf, prev);
        i += 32;
    }
    scan_idx_range(buf, base, i, len, prev, &mut line_start, out);
    finish(base, buf, line_start, prev, eof, out)
}
