//! 对照路径：32 字节 `vpcmpeqb` + `vpmovmskb`。只用 intrinsic，不写汇编，不用 AVX-512。

use logbat_types::{ByteOffset, LineSpan, ScanState};

use crate::acc::ScanAcc;
use crate::scalar::scan_scalar;

pub fn scan_avx2_intrin(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: 运行时确认有 AVX2。加载不超过 `buf`。
            return unsafe { scan_avx2_raw(base, buf, state, eof, out) };
        }
    }
    scan_scalar(base, buf, state, eof, out)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn scan_avx2_raw(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    use std::arch::x86_64::{
        _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_set1_epi8,
    };

    let lf_v = _mm256_set1_epi8(b'\n' as i8);
    let cr_v = _mm256_set1_epi8(b'\r' as i8);
    let mut acc = ScanAcc::new(base, buf.len(), state, out);
    let mut i = 0usize;
    while i + 32 <= buf.len() {
        let v = _mm256_loadu_si256(buf.as_ptr().add(i) as *const _);
        let lf_m = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, lf_v)) as u32;
        let cr_m = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, cr_v)) as u32;
        let mut bits = lf_m | cr_m;
        let mut cursor = 0usize;
        while bits != 0 {
            let bit = bits.trailing_zeros() as usize;
            if bit > cursor {
                acc.ordinary_span(base + (i + cursor) as u64, base + (i + bit) as u64);
            }
            let at = base + (i + bit) as u64;
            if lf_m & (1u32 << bit) != 0 {
                acc.lf(at);
            } else {
                acc.cr();
            }
            cursor = bit + 1;
            bits &= bits - 1;
        }
        if cursor < 32 {
            acc.ordinary_span(base + (i + cursor) as u64, base + (i + 32) as u64);
        }
        i += 32;
    }
    while i < buf.len() {
        let at = base + i as u64;
        match buf[i] {
            b'\n' => acc.lf(at),
            b'\r' => acc.cr(),
            _ => acc.ordinary_span(at, at + 1),
        }
        i += 1;
    }
    acc.finish(eof)
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use std::arch::x86_64::{
        _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_set1_epi8,
    };

    #[target_feature(enable = "avx2")]
    unsafe fn lf_mask(hay: &[u8; 32]) -> u32 {
        let v = _mm256_loadu_si256(hay.as_ptr() as *const _);
        let lf = _mm256_set1_epi8(b'\n' as i8);
        _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, lf)) as u32
    }

    #[test]
    fn movemask_bit0_is_first_byte() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        unsafe {
            let mut first = [b'a'; 32];
            first[0] = b'\n';
            assert_eq!(lf_mask(&first), 1);
            let mut last = [b'a'; 32];
            last[31] = b'\n';
            assert_eq!(lf_mask(&last), 1u32 << 31);
            let mut mid = [b'a'; 32];
            mid[16] = b'\n';
            assert_eq!(lf_mask(&mid), 1u32 << 16);
        }
    }
}
