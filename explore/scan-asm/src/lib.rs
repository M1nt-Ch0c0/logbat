//! 换行扫描的竞争探索：标量、memchr、AVX2 intrinsic、手写 AVX2 汇编。
//!
//! 语义与 `docs/kernel.md` 第 4 节、`logbat_types::scan_cases()` 一致。
//! 本包不是 workspace member，也不作为默认扫描路径。
//!
//! 手写汇编热循环（`scan_avx2_asm`）只使用 caller-saved 寄存器
//! rax/rcx/rdx/rsi/rdi/r8–r11 和 ymm0–ymm1，外加必须 clobber 的 rbx
//! （Windows x64 上 rsi/rdi/rbx 是 callee-saved，约束里声明后由 rustc 在块外保存）。
//! 没有 AVX2+BMI1 时回退标量。不使用 AVX-512。

mod simd;

use logbat_types::{ByteOffset, LineSpan, ScanState};

const LINE_SIZE: usize = std::mem::size_of::<LineSpan>();

const _: () = assert!(std::mem::size_of::<LineSpan>() == 24);
const _: () = assert!(std::mem::align_of::<LineSpan>() == 8);
const _: () = assert!(std::mem::offset_of!(LineSpan, content) == 0);
const _: () = assert!(std::mem::offset_of!(LineSpan, terminator_len) == 16);
const _: () = assert!(std::mem::offset_of!(logbat_types::ByteSpan, start) == 0);
const _: () = assert!(std::mem::offset_of!(logbat_types::ByteSpan, end) == 8);

/// 运行时一次检测（std 会缓存）。基准热路径不要调用它。
pub fn simd_available() -> bool {
    simd::simd_available()
}

/// 每次都执行 CPUID + XGETBV，不读缓存。专供测量检测成本。
pub fn avx2_detected_uncached() -> bool {
    simd::avx2_detected_uncached()
}

pub fn scan_scalar(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    if buf.is_empty() {
        return finish_empty(base, state, eof, out);
    }
    let line_start = state.partial_start.unwrap_or(base);
    let (line_start, ended_cr) = consume(base, buf, 0, buf.len(), line_start, state.prev_was_cr, out);
    finish(base, buf.len(), line_start, ended_cr, eof, out)
}

pub fn scan_memchr(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    if buf.is_empty() {
        return finish_empty(base, state, eof, out);
    }
    let mut line_start = state.partial_start.unwrap_or(base);
    let prev_cr = state.prev_was_cr;
    for i in memchr::memchr_iter(b'\n', buf) {
        let crlf = if i == 0 {
            prev_cr
        } else {
            buf[i - 1] == b'\r'
        };
        let abs = base + i as u64;
        let content_end = abs - u64::from(crlf);
        let term = if crlf { 2 } else { 1 };
        out.push(LineSpan::new(line_start, content_end, term));
        line_start = abs + 1;
    }
    let ended_cr = buf[buf.len() - 1] == b'\r';
    finish(base, buf.len(), line_start, ended_cr, eof, out)
}

pub fn scan_avx2_intrin(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    if simd::simd_available() {
        unsafe { simd::scan_avx2_intrin_hot(base, buf, state, eof, out) }
    } else {
        scan_scalar(base, buf, state, eof, out)
    }
}

pub fn scan_avx2_asm(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    if simd::simd_available() {
        unsafe { simd::scan_avx2_asm_hot(base, buf, state, eof, out) }
    } else {
        scan_scalar(base, buf, state, eof, out)
    }
}

/// # Safety
/// 调用方必须已经确认当前 CPU 有 AVX2 和 BMI1。基准用它避开检测成本。
pub unsafe fn scan_avx2_intrin_hot(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    unsafe { simd::scan_avx2_intrin_hot(base, buf, state, eof, out) }
}

/// # Safety
/// 调用方必须已经确认当前 CPU 有 AVX2 和 BMI1。基准用它避开检测成本。
pub unsafe fn scan_avx2_asm_hot(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    unsafe { simd::scan_avx2_asm_hot(base, buf, state, eof, out) }
}

#[inline(always)]
fn consume(
    base: u64,
    buf: &[u8],
    start: usize,
    end: usize,
    mut line_start: u64,
    mut carry_cr: bool,
    out: &mut Vec<LineSpan>,
) -> (u64, bool) {
    if start >= end {
        return (line_start, carry_cr);
    }
    let mut i = start;
    while i < end {
        if buf[i] == b'\n' {
            let crlf = if i == start {
                carry_cr
            } else {
                buf[i - 1] == b'\r'
            };
            let abs = base + i as u64;
            let content_end = abs - u64::from(crlf);
            out.push(LineSpan::new(
                line_start,
                content_end,
                if crlf { 2 } else { 1 },
            ));
            line_start = abs + 1;
            carry_cr = false;
        }
        i += 1;
    }
    let ended_cr = buf[end - 1] == b'\r';
    (line_start, ended_cr)
}

fn finish(
    base: u64,
    len: usize,
    line_start: u64,
    ended_cr: bool,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    let end = base + len as u64;
    if eof {
        if line_start < end {
            out.push(LineSpan::new(line_start, end, 0));
        }
        ScanState::default()
    } else if line_start < end {
        ScanState::new(Some(line_start), ended_cr)
    } else {
        ScanState::default()
    }
}

fn finish_empty(base: u64, state: ScanState, eof: bool, out: &mut Vec<LineSpan>) -> ScanState {
    if !eof {
        return state;
    }
    if let Some(start) = state.partial_start {
        if start < base {
            out.push(LineSpan::new(start, base, 0));
        }
    }
    ScanState::default()
}

/// 把 `buf` 分成标量头、32 字节对齐的中段终点、以及尾。
/// 返回 `(head_end, mid_end)`，中段是 `[head_end, mid_end)`。
fn split_aligned(buf: &[u8]) -> (usize, usize) {
    let mis = (buf.as_ptr() as usize) & 31;
    let head = if mis == 0 {
        0
    } else {
        (32 - mis).min(buf.len())
    };
    let mid_end = head + ((buf.len() - head) & !31);
    (head, mid_end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_types::{scan_cases, ByteSpan, ScanFn, XorShift64, SEED_DIFF};

    fn scanners() -> Vec<(&'static str, ScanFn)> {
        vec![
            ("scalar", scan_scalar),
            ("intrin", scan_avx2_intrin),
            ("asm", scan_avx2_asm),
            ("memchr", scan_memchr),
        ]
    }

    /// 独立 oracle：先收集 LF 下标，再生成行。不调用 `consume` / `scan_scalar`。
    fn oracle(base: u64, buf: &[u8], state: ScanState, eof: bool) -> (Vec<LineSpan>, ScanState) {
        let mut lf_at = Vec::new();
        let mut k = 0usize;
        while k < buf.len() {
            if buf[k] == 0x0A {
                lf_at.push(k);
            }
            k += 1;
        }
        let mut out = Vec::new();
        let mut line_start = state.partial_start.unwrap_or(base);
        let prev_cr = state.prev_was_cr;
        for (n, i) in lf_at.into_iter().enumerate() {
            let prev_is_cr = if i == 0 {
                prev_cr
            } else {
                buf[i - 1] == 0x0D
            };
            let abs = base + i as u64;
            let term = if prev_is_cr { 2u8 } else { 1 };
            let content_end = abs - u64::from(prev_is_cr);
            out.push(LineSpan::new(line_start, content_end, term));
            line_start = abs + 1;
            let _ = (n, prev_cr);
        }
        if buf.is_empty() {
            if eof {
                if let Some(start) = state.partial_start {
                    if start < base {
                        out.push(LineSpan::new(start, base, 0));
                    }
                }
                return (out, ScanState::default());
            }
            return (out, state);
        }
        let end = base + buf.len() as u64;
        let ended_cr = buf[buf.len() - 1] == 0x0D;
        if eof {
            if line_start < end {
                out.push(LineSpan::new(line_start, end, 0));
            }
            (out, ScanState::default())
        } else if line_start < end {
            (out, ScanState::new(Some(line_start), ended_cr))
        } else {
            (out, ScanState::default())
        }
    }

    fn assert_same(tag: &str, got: &(Vec<LineSpan>, ScanState), exp: &(Vec<LineSpan>, ScanState)) {
        assert_eq!(got.1, exp.1, "{tag} state got {:?} exp {:?}", got.1, exp.1);
        assert_eq!(
            got.0.len(),
            exp.0.len(),
            "{tag} line count got {} exp {}",
            got.0.len(),
            exp.0.len()
        );
        let n = got.0.len().min(exp.0.len());
        for i in 0..n {
            assert_eq!(got.0[i], exp.0[i], "{tag} line {i}");
        }
    }

    fn run(scan: ScanFn, base: u64, buf: &[u8], state: ScanState, eof: bool) -> (Vec<LineSpan>, ScanState) {
        let mut out = Vec::new();
        let st = scan(base, buf, state, eof, &mut out);
        (out, st)
    }

    fn run_chunks(scan: ScanFn, base: u64, buf: &[u8], chunk: usize) -> (Vec<LineSpan>, ScanState) {
        assert!(chunk > 0);
        let mut out = Vec::new();
        let mut state = ScanState::default();
        if buf.is_empty() {
            state = scan(base, buf, state, true, &mut out);
            return (out, state);
        }
        let mut off = 0usize;
        while off < buf.len() {
            let n = chunk.min(buf.len() - off);
            let eof = off + n == buf.len();
            state = scan(base + off as u64, &buf[off..off + n], state, eof, &mut out);
            off += n;
        }
        (out, state)
    }

    #[test]
    fn line_layout_matches_asm_stores() {
        let line = LineSpan::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888, 2);
        let mut bytes = [0u8; 24];
        unsafe {
            std::ptr::copy_nonoverlapping(
                &line as *const LineSpan as *const u8,
                bytes.as_mut_ptr(),
                24,
            );
        }
        assert_eq!(&bytes[0..8], &0x1111_2222_3333_4444u64.to_le_bytes());
        assert_eq!(&bytes[8..16], &0x5555_6666_7777_8888u64.to_le_bytes());
        assert_eq!(bytes[16], 2);
        let _ = ByteSpan::new(0, 0);
    }

    #[test]
    fn oracle_matches_scan_cases() {
        for case in scan_cases() {
            let got = oracle(case.base, case.buf, case.state_in, case.eof);
            let exp = (case.expect.to_vec(), case.state_out);
            assert_same(&format!("oracle {}", case.name), &got, &exp);
        }
    }

    #[test]
    fn all_scanners_match_scan_cases() {
        for case in scan_cases() {
            let exp = (case.expect.to_vec(), case.state_out);
            for (name, scan) in scanners() {
                let got = run(scan, case.base, case.buf, case.state_in, case.eof);
                assert_same(&format!("{name} {}", case.name), &got, &exp);
            }
        }
    }

    #[test]
    fn preserves_existing_output() {
        for (name, scan) in scanners() {
            let mut out = vec![LineSpan::new(9, 9, 1)];
            let st = scan(0, b"a\n", ScanState::default(), false, &mut out);
            assert_eq!(st, ScanState::default(), "{name}");
            assert_eq!(out[0], LineSpan::new(9, 9, 1), "{name}");
            assert_eq!(out[1], LineSpan::new(0, 1, 1), "{name}");
        }
    }

    #[test]
    fn short_inputs_and_unaligned_lengths() {
        let patterns: &[&[u8]] = &[
            b"",
            b"a",
            b"\n",
            b"\r",
            b"\r\n",
            b"ab",
            b"a\n",
            b"\n\n",
            b"a\rb",
            b"a\r\n",
            b"abc",
            b"\r\n\r\n",
            b"a\nb\nc",
            b"abc\r",
        ];
        for (name, scan) in scanners() {
            for pat in patterns {
                for eof in [false, true] {
                    let exp = oracle(0, pat, ScanState::default(), eof);
                    let got = run(scan, 0, pat, ScanState::default(), eof);
                    assert_same(&format!("{name} short {} eof={eof}", pat.len()), &got, &exp);
                }
            }
        }
    }

    fn place(mis: usize, len: usize) -> (Vec<u8>, usize) {
        let raw = vec![0u8; len + mis + 64];
        let p = raw.as_ptr() as usize;
        let pad = (32 - (p & 31)) & 31;
        let start = pad + mis;
        assert!(start + len <= raw.len());
        (raw, start)
    }

    #[test]
    fn lengths_32n_plus_r_and_start_offsets() {
        let mut rng = XorShift64::new(SEED_DIFF);
        let gib = 5 * 1024 * 1024 * 1024;
        for mis in 0..32usize {
            for rem in 0..32usize {
                for n in [0usize, 1, 3, 8] {
                    let len = 32 * n + rem;
                    let (mut raw, start) = place(mis, len);
                    for b in &mut raw[start..start + len] {
                        *b = (rng.next_u64() & 0xFF) as u8;
                    }
                    // 每个 32 字节边界种一个跨向量 CRLF，避免随机数据碰不到。
                    if len >= 33 {
                        let mut at = 31usize;
                        while at + 1 < len {
                            raw[start + at] = b'\r';
                            raw[start + at + 1] = b'\n';
                            at += 32;
                        }
                    }
                    let buf = &raw[start..start + len];
                    assert_eq!((buf.as_ptr() as usize) & 31, mis % 32);
                    for eof in [false, true] {
                        for &base in &[0u64, 1000, gib] {
                            if base == 0 && mis == 0 && len == 0 {
                                continue;
                            }
                            let exp = oracle(base, buf, ScanState::default(), eof);
                            for (name, scan) in scanners() {
                                let got = run(scan, base, buf, ScanState::default(), eof);
                                assert_same(
                                    &format!("{name} mis={mis} len={len} eof={eof} base={base}"),
                                    &got,
                                    &exp,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn carried_cr_into_simd_buffer() {
        let (mut raw, start) = place(0, 128);
        for b in &mut raw[start..start + 128] {
            *b = b'x';
        }
        raw[start] = b'\n';
        raw[start + 31] = b'\r';
        raw[start + 32] = b'\n';
        raw[start + 127] = b'\r';
        let buf = &raw[start..start + 128];
        let state = ScanState::new(Some(10), true);
        let base = 50u64;
        let exp = oracle(base, buf, state, false);
        for (name, scan) in scanners() {
            let got = run(scan, base, buf, state, false);
            assert_same(&format!("{name} carry-in"), &got, &exp);
        }
        let exp_eof = oracle(base, buf, state, true);
        for (name, scan) in scanners() {
            let got = run(scan, base, buf, state, true);
            assert_same(&format!("{name} carry-in eof"), &got, &exp_eof);
        }
    }

    #[test]
    fn chunked_one_mib_fixed_seed() {
        const LEN: usize = 1024 * 1024;
        let mut rng = XorShift64::new(SEED_DIFF ^ 0xA5A5);
        let mut buf = vec![0u8; LEN];
        for b in &mut buf {
            *b = (rng.next_u64() & 0xFF) as u8;
        }
        // 块边界和向量边界都种上 CR/LF。
        for at in (0..LEN).step_by(64) {
            if at + 1 < LEN {
                buf[at] = b'\r';
                buf[at + 1] = b'\n';
            }
        }
        for at in [1usize, 2, 3, 31, 32, 63, 4095, 4096, LEN - 2] {
            if at + 1 < LEN {
                buf[at] = b'\r';
                buf[at + 1] = b'\n';
            }
        }
        let exp = oracle(0, &buf, ScanState::default(), true);
        for chunk in [1usize, 3, 64, 4096] {
            for (name, scan) in scanners() {
                let got = run_chunks(scan, 0, &buf, chunk);
                assert_same(&format!("{name} chunk={chunk}"), &got, &exp);
            }
        }
        let base = 5 * 1024 * 1024 * 1024;
        let exp_hi = oracle(base, &buf, ScanState::default(), true);
        for (name, scan) in scanners() {
            let got = run_chunks(scan, base, &buf, 4096);
            assert_same(&format!("{name} over-4gib chunks"), &got, &exp_hi);
            let got_one = run(scan, base, &buf, ScanState::default(), true);
            assert_same(&format!("{name} over-4gib oneshot"), &got_one, &exp_hi);
        }
    }

    #[test]
    fn dense_and_sparse_newlines() {
        let dense = vec![b'\n'; 4096];
        let mut crlf = Vec::with_capacity(4096);
        while crlf.len() < 4096 {
            crlf.push(b'\r');
            crlf.push(b'\n');
        }
        let sparse = vec![b'a'; 8192];
        let mut only_cr = vec![b'b'; 1024];
        only_cr[100] = b'\r';
        only_cr[500] = b'\r';
        only_cr[1023] = b'\r';
        for buf in [&dense[..], &crlf[..], &sparse[..], &only_cr[..]] {
            for eof in [false, true] {
                let exp = oracle(7, buf, ScanState::default(), eof);
                for (name, scan) in scanners() {
                    let got = run(scan, 7, buf, ScanState::default(), eof);
                    assert_same(&format!("{name} len={} eof={eof}", buf.len()), &got, &exp);
                }
            }
        }
    }

    #[test]
    fn hot_path_matches_wrapper_when_simd_present() {
        if !simd_available() {
            return;
        }
        let buf = b"hello\r\nworld\npartial";
        for eof in [false, true] {
            let exp = run(scan_scalar, 3, buf, ScanState::default(), eof);
            let intrin = unsafe { run_hot(scan_avx2_intrin_hot, 3, buf, eof) };
            let asm = unsafe { run_hot(scan_avx2_asm_hot, 3, buf, eof) };
            assert_same("hot intrin", &intrin, &exp);
            assert_same("hot asm", &asm, &exp);
        }
    }

    unsafe fn run_hot(
        scan: unsafe fn(u64, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState,
        base: u64,
        buf: &[u8],
        eof: bool,
    ) -> (Vec<LineSpan>, ScanState) {
        let mut out = Vec::new();
        let st = unsafe { scan(base, buf, ScanState::default(), eof, &mut out) };
        (out, st)
    }
}
