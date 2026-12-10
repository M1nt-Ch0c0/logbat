//! AVX2 切行。intrinsic 与手写汇编共用标量头尾。
//! 热循环结构：32 字节 `vmovdqu` + `vpcmpeqb`（LF）+ `vpmovmskb`，
//! 非零 mask 用 `tzcnt` 逐位处理。向量末字节是 CR 时用 r11 带到下一向量。

use crate::{consume, finish, finish_empty, split_aligned, LINE_SIZE};
use logbat_types::{ByteOffset, LineSpan, ScanState};

pub fn simd_available() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("bmi1")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

pub fn avx2_detected_uncached() -> bool {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        avx2_cpuid_uncached()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

#[cfg(target_arch = "x86_64")]
unsafe fn avx2_cpuid_uncached() -> bool {
    use std::arch::x86_64::{__cpuid, __cpuid_count, _xgetbv};
    let max_basic = __cpuid(0).eax;
    if max_basic < 7 {
        return false;
    }
    let leaf1 = __cpuid(1);
    let osxsave = leaf1.ecx & (1 << 27) != 0;
    let avx = leaf1.ecx & (1 << 28) != 0;
    if !osxsave || !avx {
        return false;
    }
    let xcr0 = _xgetbv(0);
    if xcr0 & 0x6 != 0x6 {
        return false;
    }
    let leaf7 = __cpuid_count(7, 0);
    let bmi1 = leaf7.ebx & (1 << 3) != 0;
    let avx2 = leaf7.ebx & (1 << 5) != 0;
    avx2 && bmi1
}

#[inline(never)]
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1")]
#[export_name = "scan_avx2_intrin_hot"]
pub unsafe fn scan_avx2_intrin_hot(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    use std::arch::x86_64::{
        _blsr_u32, _mm256_cmpeq_epi8, _mm256_loadu_si256, _mm256_movemask_epi8, _mm256_set1_epi8,
        _mm256_zeroupper, _tzcnt_u32,
    };
    if buf.is_empty() {
        return finish_empty(base, state, eof, out);
    }
    let (head, mid_end) = split_aligned(buf);
    let line_start = state.partial_start.unwrap_or(base);
    let (mut line_start, mut carry) = consume(base, buf, 0, head, line_start, state.prev_was_cr, out);
    if head < mid_end {
        let lf = _mm256_set1_epi8(0x0A);
        let mut i = head;
        while i < mid_end {
            let v = _mm256_loadu_si256(buf.as_ptr().add(i) as *const _);
            let mut mask = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, lf)) as u32;
            let abs0 = base + i as u64;
            if carry && (mask & 1) == 1 {
                out.push(LineSpan::new(line_start, abs0 - 1, 2));
                line_start = abs0 + 1;
                mask &= !1;
            }
            while mask != 0 {
                let bit = _tzcnt_u32(mask);
                let abs = abs0 + bit as u64;
                let crlf = bit != 0 && *buf.get_unchecked(i + bit as usize - 1) == b'\r';
                if crlf {
                    out.push(LineSpan::new(line_start, abs - 1, 2));
                } else {
                    out.push(LineSpan::new(line_start, abs, 1));
                }
                line_start = abs + 1;
                mask = _blsr_u32(mask);
            }
            carry = *buf.get_unchecked(i + 31) == b'\r';
            i += 32;
        }
    }
    if mid_end < buf.len() {
        (line_start, carry) = consume(base, buf, mid_end, buf.len(), line_start, carry, out);
    }
    _mm256_zeroupper();
    finish(base, buf.len(), line_start, carry, eof, out)
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe fn scan_avx2_intrin_hot(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    crate::scan_scalar(base, buf, state, eof, out)
}

#[inline(never)]
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi1")]
#[export_name = "scan_avx2_asm_hot"]
pub unsafe fn scan_avx2_asm_hot(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    use std::arch::asm;
    if buf.is_empty() {
        return finish_empty(base, state, eof, out);
    }
    let (head, mid_end) = split_aligned(buf);
    let line_start0 = state.partial_start.unwrap_or(base);
    let (mut line_start, mut carry) =
        consume(base, buf, 0, head, line_start0, state.prev_was_cr, out);
    let mut idx = head;
    while idx < mid_end {
        let len0 = out.len();
        let room = out.capacity() - len0;
        if room < 32 {
            out.reserve(32.max(out.capacity()));
            continue;
        }
        let vecs = ((mid_end - idx) / 32).min(room / 32);
        debug_assert!(vecs > 0);
        let next = idx + vecs * 32;
        let nlines = {
            let spare = out.spare_capacity_mut();
            let spare_ptr = spare.as_mut_ptr() as *mut u8;
            let mut data = buf.as_ptr().add(idx);
            let endp = buf.as_ptr().add(next);
            let mut outp = spare_ptr;
            let abs = base + idx as u64;
            let mut carry_r = u64::from(carry);
            // 热循环只用 rax/rcx/rdx/rsi/rdi/r8/r9/r10/r11 和 ymm0/ymm1。
            // r8 是暂存。rsi/rdi 在 Windows x64 是 callee-saved，这里声明 clobber，
            // rustc 在整块 asm 外面保存，循环内不再 push/pop。
            asm!(
                "mov eax, 0x0a0a0a0a",
                "vmovd xmm1, eax",
                "vpbroadcastd ymm0, xmm1",
                "2:",
                "vmovdqu ymm1, ymmword ptr [rsi]",
                "vpcmpeqb ymm1, ymm1, ymm0",
                "vpmovmskb eax, ymm1",
                "test eax, eax",
                "jz 5f",
                "test r11, r11",
                "jz 6f",
                "test eax, 1",
                "jz 6f",
                "mov [rdi], r10",
                "lea r8, [r9 - 1]",
                "mov [rdi + 8], r8",
                "mov byte ptr [rdi + 16], 2",
                "add rdi, 24",
                "lea r10, [r9 + 1]",
                "and eax, -2",
                "6:",
                "test eax, eax",
                "jz 5f",
                "7:",
                "tzcnt ecx, eax",
                "test ecx, ecx",
                "jz 8f",
                "cmp byte ptr [rsi + rcx - 1], 13",
                "je 9f",
                "8:",
                "mov [rdi], r10",
                "lea r8, [r9 + rcx]",
                "mov [rdi + 8], r8",
                "mov byte ptr [rdi + 16], 1",
                "lea r10, [r8 + 1]",
                "jmp 4f",
                "9:",
                "mov [rdi], r10",
                "lea r8, [r9 + rcx - 1]",
                "mov [rdi + 8], r8",
                "mov byte ptr [rdi + 16], 2",
                "lea r10, [r9 + rcx + 1]",
                "4:",
                "add rdi, 24",
                "blsr eax, eax",
                "jnz 7b",
                "5:",
                "cmp byte ptr [rsi + 31], 13",
                "sete r11b",
                "movzx r11d, r11b",
                "add rsi, 32",
                "add r9, 32",
                "cmp rsi, rdx",
                "jb 2b",
                "vzeroupper",
                inout("rsi") data,
                inout("rdi") outp,
                in("rdx") endp,
                inout("r9") abs => _,
                inout("r10") line_start,
                inout("r11") carry_r,
                lateout("rax") _,
                lateout("rcx") _,
                lateout("r8") _,
                lateout("ymm0") _,
                lateout("ymm1") _,
                options(nostack),
            );
            let bytes = (outp as usize).wrapping_sub(spare_ptr as usize);
            debug_assert_eq!(bytes % LINE_SIZE, 0);
            let n = bytes / LINE_SIZE;
            debug_assert!(n <= spare.len());
            carry = carry_r != 0;
            n
        };
        out.set_len(len0 + nlines);
        idx = next;
    }
    if mid_end < buf.len() {
        (line_start, carry) = consume(base, buf, mid_end, buf.len(), line_start, carry, out);
    }
    std::arch::x86_64::_mm256_zeroupper();
    finish(base, buf.len(), line_start, carry, eof, out)
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe fn scan_avx2_asm_hot(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    crate::scan_scalar(base, buf, state, eof, out)
}
