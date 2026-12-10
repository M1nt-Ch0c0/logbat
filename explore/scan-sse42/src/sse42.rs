//! SSE4.2 `pcmpestri`，Equal Any，显式长度。
//!
//! 不用 `pcmpistri`：日志里可以有 `0x00`，隐式长度会在 NUL 处停住。
//! imm8 = `_SIDD_UBYTE_OPS | _SIDD_CMP_EQUAL_ANY | _SIDD_LEAST_SIGNIFICANT` = 0。
//! 针是 `{0x0A, 0x0D}`，EAX = 2，EDX = 这一窗的字节数（不足 16 不补成 16）。
//! ECX 是窗内第一个 CR 或 LF 的下标；没有则按手册返回 16。
//! 命中之后从下一个字节继续，空行照报。窗尾的 CR 用 `carry_cr` 带给下一窗。

use logbat_types::{ByteOffset, LineSpan, ScanState};

use crate::acc::ScanAcc;
use crate::scalar::scan_scalar;

/// 无符号字节、Equal Any、取最低位下标。与 objdump 里的立即数 0 对应。
#[cfg(target_arch = "x86_64")]
const MODE: i32 = {
    const MODE: i32 = std::arch::x86_64::_SIDD_UBYTE_OPS
        | std::arch::x86_64::_SIDD_CMP_EQUAL_ANY
        | std::arch::x86_64::_SIDD_LEAST_SIGNIFICANT;
    assert!(MODE == 0);
    MODE
};

pub fn scan_sse42(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("sse4.2") {
            // SAFETY: 运行时确认有 SSE4.2。循环只读 `buf` 以内的字节。
            return unsafe { scan_sse42_raw(base, buf, state, eof, out) };
        }
    }
    scan_scalar(base, buf, state, eof, out)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.2")]
unsafe fn scan_sse42_raw(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    use std::arch::x86_64::{_mm_cmpestri, _mm_setr_epi8};

    let needle = _mm_setr_epi8(0x0A, 0x0D, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
    let mut acc = ScanAcc::new(base, buf.len(), state, out);
    let mut i = 0usize;
    while i < buf.len() {
        let n = (buf.len() - i).min(16);
        let chunk = load16(buf.as_ptr().add(i), n);
        // EAX = 2（针长），EDX = n（窗长，显式，不看 NUL）。
        let idx = _mm_cmpestri(needle, 2, chunk, n as i32, MODE) as usize;
        if idx >= n {
            acc.ordinary_span(base + i as u64, base + (i + n) as u64);
            i += n;
            continue;
        }
        if idx > 0 {
            acc.ordinary_span(base + i as u64, base + (i + idx) as u64);
        }
        let at = base + (i + idx) as u64;
        match buf[i + idx] {
            b'\n' => acc.lf(at),
            _ => acc.cr(),
        }
        i += idx + 1;
    }
    acc.finish(eof)
}

/// `n == 16` 时直接加载。更短则拷进零填充的栈缓冲，避免越界读。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.2")]
unsafe fn load16(ptr: *const u8, n: usize) -> std::arch::x86_64::__m128i {
    use std::arch::x86_64::_mm_loadu_si128;
    debug_assert!(n <= 16);
    if n == 16 {
        _mm_loadu_si128(ptr as *const std::arch::x86_64::__m128i)
    } else {
        let mut tmp = [0u8; 16];
        std::ptr::copy_nonoverlapping(ptr, tmp.as_mut_ptr(), n);
        _mm_loadu_si128(tmp.as_ptr() as *const std::arch::x86_64::__m128i)
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use std::arch::x86_64::{_mm_cmpestri, _mm_loadu_si128, _mm_setr_epi8};

    #[target_feature(enable = "sse4.2")]
    unsafe fn probe(hay: &[u8; 16], len: i32) -> i32 {
        let needle = _mm_setr_epi8(0x0A, 0x0D, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        let v = _mm_loadu_si128(hay.as_ptr() as *const _);
        _mm_cmpestri(needle, 2, v, len, MODE)
    }

    #[test]
    fn pcmpestri_equal_any_explicit_length_ignores_nul() {
        if !std::arch::is_x86_feature_detected!("sse4.2") {
            return;
        }
        unsafe {
            // 0:a 1:b 2:c 3:NUL 4:d 5:e 6:f 7:CR 8:LF。NUL 不是终点。
            let hay = *b"abc\x00def\r\nXXXXXXX";
            assert_eq!(hay.len(), 16);
            assert_eq!(probe(&hay, 16), 7);
            // 换行在下标 4，但 EDX = 4 时窗里没有 CR/LF，必须返回 16 而不是 4。
            let early = *b"abcd\n\x00XXXXXXXXXX";
            assert_eq!(early.len(), 16);
            assert_eq!(probe(&early, 4), 16);
            assert_eq!(probe(&early, 5), 4);
            let nl = *b"\n...............";
            assert_eq!(probe(&nl, 16), 0);
            let none = *b"0123456789abcdef";
            assert_eq!(probe(&none, 16), 16);
            let cr_last = *b"0123456789abcde\r";
            assert_eq!(probe(&cr_last, 16), 15);
            let nul_then_lf = *b"\x00\x00\x00\n............";
            assert_eq!(probe(&nul_then_lf, 16), 3);
        }
    }
}
