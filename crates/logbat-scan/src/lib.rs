//! 换行扫描。语义见仓库根目录 `CONTRACT.md` 第 4 节。
//!
//! 只在 LF 处断行。LF 前一个字节是 CR（含上一块末尾，见 `prev_was_cr`）时终结符长度为 2，
//! CR 不算进 `content`。块尾没有 LF 不发出半行。块尾的 CR 先不决定，`prev_was_cr = true`。
//! `eof` 时未完成的行以 `terminator_len = 0` 发出，尚未配对的 CR 算内容。

use std::sync::OnceLock;

use logbat_types::{ByteOffset, LineSpan, ScanFn, ScanState};

// 当前 Xeon 上 64 MiB 的四轮正反序对比均由 AVX-512BW 取胜。
#[cfg(target_arch = "x86_64")]
const WIDE_SCAN_MIN_BYTES: usize = 64 << 20;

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

pub fn scan_scalar(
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

pub fn scan_memchr(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    let mut line_start = line_start_of(base, state);
    for idx in memchr::memchr_iter(b'\n', buf) {
        // SAFETY: `memchr` 返回的下标落在 `buf` 内，且该字节是 LF。
        unsafe { feed(out, &mut line_start, base, idx, buf, state.prev_was_cr) };
    }
    finish(base, buf, line_start, state.prev_was_cr, eof, out)
}

#[cfg(target_arch = "x86_64")]
fn avx2_detected() -> bool {
    std::arch::is_x86_feature_detected!("avx2")
}

pub fn scan_avx2(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    #[cfg(target_arch = "x86_64")]
    {
        if avx2_detected() {
            // SAFETY: 上面刚确认当前 CPU 有 AVX2。
            return unsafe { scan_avx2_inner(base, buf, state, eof, out) };
        }
    }
    scan_scalar(base, buf, state, eof, out)
}

/// 调用方已经确认 AVX2 可用。没有 AVX2 时不许调用。
#[cfg(target_arch = "x86_64")]
fn scan_avx2_nocheck(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    // SAFETY: `selected` 只在 `avx2_detected()` 为真时返回这个函数。
    unsafe { scan_avx2_inner(base, buf, state, eof, out) }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn scan_avx2_inner(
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
    scan_idx_range(buf, base, 0, i, prev, &mut line_start, out);

    let lf = _mm256_set1_epi8(b'\n' as i8);
    if len - i >= 128 {
        let avail = len - i;
        let bulk_end = i + (avail - avail % 128);
        while i < bulk_end {
            debug_assert_eq!((ptr.add(i) as usize) & 31, 0);
            // 四组 32 字节。每组末尾的 CR 与下一组开头的 LF 靠 feed 回看前一字节合成 CRLF。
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
                emit_mask(ma, i, out, &mut line_start, base, buf, prev);
                emit_mask(mb, i + 32, out, &mut line_start, base, buf, prev);
                emit_mask(mc, i + 64, out, &mut line_start, base, buf, prev);
                emit_mask(md, i + 96, out, &mut line_start, base, buf, prev);
            }
            i += 128;
        }
    }
    while i + 32 <= len {
        debug_assert_eq!((ptr.add(i) as usize) & 31, 0);
        let v = _mm256_load_si256(ptr.add(i) as *const __m256i);
        let mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, lf)) as u32;
        emit_mask(mask, i, out, &mut line_start, base, buf, prev);
        i += 32;
    }
    scan_idx_range(buf, base, i, len, prev, &mut line_start, out);
    finish(base, buf, line_start, prev, eof, out)
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn emit_mask(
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
        // SAFETY: 掩码来自刚加载的 32 字节，`chunk + bit` 落在这块里，且该字节是 LF。
        feed(out, line_start, base, chunk + bit, buf, prev_was_cr);
    }
}

/// 在支持 AVX-512BW 的 CPU 上同时检查 64 个字节；其他平台沿用 AVX2 或标量。
pub fn scan_avx512(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    #[cfg(target_arch = "x86_64")]
    if std::is_x86_feature_detected!("avx512bw") {
        // SAFETY: 检测包含 OS 对 ZMM 和掩码寄存器状态的支持。
        return unsafe { scan_avx512_inner(base, buf, state, eof, out) };
    }
    scan_avx2(base, buf, state, eof, out)
}

#[cfg(target_arch = "x86_64")]
unsafe fn scan_avx512_inner(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    let mut start = line_start_of(base, state);
    let mut offset = 0;
    for block in buf.chunks_exact(64) {
        let mut mask: u64;
        // MSRV 1.85 尚无稳定的 AVX-512 intrinsics。内存操作数只读当前完整块。
        core::arch::asm!(
            "vpbroadcastb zmm0, {lf:e}",
            "vpcmpeqb k1, zmm0, zmmword ptr [{ptr}]",
            "kmovq {mask}, k1",
            lf = in(reg) 10u32,
            ptr = in(reg) block.as_ptr(),
            mask = lateout(reg) mask,
            out("zmm0") _, out("k1") _,
            options(readonly, nostack, preserves_flags),
        );
        while mask != 0 {
            let i = offset + mask.trailing_zeros() as usize;
            // SAFETY: i 指向当前块内与 LF 相等的字节。
            feed(out, &mut start, base, i, buf, state.prev_was_cr);
            mask &= mask - 1;
        }
        offset += block.len();
    }
    scan_idx_range(buf, base, offset, buf.len(), state.prev_was_cr, &mut start, out);
    finish(base, buf, start, state.prev_was_cr, eof, out)
}

#[cfg(target_arch = "x86_64")]
fn scan_wide_when_large(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    if buf.len() >= WIDE_SCAN_MIN_BYTES {
        // SAFETY: selected() 已检查 AVX-512BW。
        unsafe { scan_avx512_inner(base, buf, state, eof, out) }
    } else {
        scan_avx2_nocheck(base, buf, state, eof, out)
    }
}

fn selected() -> ScanFn {
    #[cfg(target_arch = "x86_64")]
    if avx2_detected() {
        if std::is_x86_feature_detected!("avx512bw") {
            return scan_wide_when_large;
        }
        return scan_avx2_nocheck;
    }
    scan_scalar
}

pub fn scan_dispatch(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    static CHOSEN: OnceLock<ScanFn> = OnceLock::new();
    let f = CHOSEN.get_or_init(selected);
    f(base, buf, state, eof, out)
}

pub fn scan_dispatch_detect_every_call(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    std::hint::black_box(selected())(base, buf, state, eof, out)
}

#[cfg(test)]
mod tests;
