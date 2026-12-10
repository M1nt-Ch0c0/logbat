//! 与 `intrin` 同一算法的手写 `asm!`。
//!
//! 热循环自己写 `vpbroadcastb`、`vpcmpeqb`、`vpmovmskb`、`tzcnt`。
//! 只用 caller-saved：rax rcx rdx rsi rdi r8–r11 和 ymm0–ymm5。
//! 不用 AVX-512，也不碰 ymm6–ymm15（Windows x64 上那些是调用者保存的）。

use std::arch::asm;

use logbat_types::{ByteOffset, ByteSpan, Error};

use crate::{eq_at, fold_ascii, push_hit};

const _: () = assert!(std::mem::size_of::<ByteSpan>() == 16);
const _: () = assert!(std::mem::offset_of!(ByteSpan, start) == 0);
const _: () = assert!(std::mem::offset_of!(ByteSpan, end) == 8);

#[repr(C)]
struct Params {
    base: u64,
    simd_bound: usize,
    out_end: usize,
    out_orig: usize,
}

const _: () = assert!(std::mem::offset_of!(Params, base) == 0);
const _: () = assert!(std::mem::offset_of!(Params, simd_bound) == 8);
const _: () = assert!(std::mem::offset_of!(Params, out_end) == 16);
const _: () = assert!(std::mem::offset_of!(Params, out_orig) == 24);

#[inline(never)]
pub fn find_avx2_asm(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    if hay.len() < needle.len() {
        return Ok(());
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("bmi1") {
            // SAFETY: AVX2 + BMI1 已检测。汇编只使用列出的 caller-saved 寄存器。
            unsafe { asm_search(base, hay, needle, ascii_case_fold, out) };
            return Ok(());
        }
    }
    crate::find_baseline(base, hay, needle, ascii_case_fold, out)
}

/// # Safety
///
/// 调用方必须在支持 AVX2 和 BMI1 的 CPU 上调用。`needle` 非空，且 `hay.len() >= needle.len()`。
#[target_feature(enable = "avx2,bmi1")]
#[inline(never)]
unsafe fn asm_search(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
    out: &mut Vec<ByteSpan>,
) {
    let n = needle.len();
    let limit = hay.len() + 1 - n;
    let simd_bound = hay.len() & !31;

    // 汇编核对的是已经折叠过的 needle。栈缓冲覆盖基准里的短词和 32 字节词。
    let mut stack = [0u8; 128];
    let mut heap_store = Vec::new();
    let nd: &[u8] = if !fold {
        needle
    } else if n <= stack.len() {
        for (dst, src) in stack.iter_mut().zip(needle.iter()) {
            *dst = fold_ascii(*src);
        }
        &stack[..n]
    } else {
        heap_store.extend(needle.iter().copied().map(fold_ascii));
        &heap_store
    };

    let mut pos = 0usize;
    while pos < simd_bound && pos < limit {
        if out.len() == out.capacity() {
            out.reserve(32);
        }
        let len = out.len();
        let cap = out.capacity();
        debug_assert!(cap > len);
        let ptr = out.as_mut_ptr();
        let params = Params {
            base,
            simd_bound,
            out_end: ptr.add(cap) as usize,
            out_orig: ptr.add(len) as usize,
        };
        // SAFETY: 输出槽在 Vec 容量内；hay 的 SIMD 区间每次加载 32 字节且不越过 hay.len()。
        let (wrote, next) = unsafe {
            if fold {
                asm_kernel_fold(
                    hay.as_ptr(),
                    nd.as_ptr(),
                    n,
                    limit,
                    pos,
                    ptr.add(len) as *mut u8,
                    &params,
                )
            } else {
                asm_kernel_raw(
                    hay.as_ptr(),
                    nd.as_ptr(),
                    n,
                    limit,
                    pos,
                    ptr.add(len) as *mut u8,
                    &params,
                )
            }
        };
        assert!(
            wrote <= cap - len,
            "asm wrote {wrote} spans into {room}",
            room = cap - len
        );
        // SAFETY: 汇编恰好写了 `wrote` 个已初始化的 ByteSpan，且没有越过容量。
        unsafe { out.set_len(len + wrote) };
        if next <= pos {
            // 没有进展就交给标量尾巴，避免死循环。测试会抓住漏命中。
            break;
        }
        pos = next;
    }
    for i in pos..limit {
        if eq_at(hay, i, needle, fold) {
            push_hit(out, base, i, n);
        }
    }
}

/// 非 fold 热循环。
///
/// # Safety
///
/// 同 `asm_search`。`params` 在调用期间有效。输出区间 `[out, out_end)` 可写。
#[target_feature(enable = "avx2,bmi1")]
#[inline(never)]
unsafe fn asm_kernel_raw(
    hay: *const u8,
    needle: *const u8,
    needle_len: usize,
    limit: usize,
    pos: usize,
    out: *mut u8,
    params: *const Params,
) -> (usize, usize) {
    let written: usize;
    let next: usize;
    // 寄存器：rsi hay，rdi needle，r8 长度，r9 limit，r10 输出，rdx 下标，
    // rcx 临时，rax 进出（参数指针 → 命中数），r11 临时。ymm0 广播，ymm1 数据。
    unsafe {
        asm!(
            "sub rsp, 64",
            "mov [rsp], rax",
            "vpbroadcastb ymm0, byte ptr [rdi]",
            "mov rcx, rdx",
            "and rcx, 31",
            "and rdx, -32",
            "20:",
            "mov r11, [rsp]",
            "cmp rdx, [r11 + 8]",
            "jae 30f",
            "cmp rdx, r9",
            "jae 30f",
            "vmovdqu ymm1, [rsi + rdx]",
            "vpcmpeqb ymm1, ymm1, ymm0",
            "vpmovmskb eax, ymm1",
            "test eax, eax",
            "jz 9f",
            "test rcx, rcx",
            "jz 2f",
            "mov r11d, 1",
            "shl r11d, cl",
            "dec r11d",
            "not r11d",
            "and eax, r11d",
            "xor ecx, ecx",
            "2:",
            "mov r11, r9",
            "sub r11, rdx",
            "cmp r11, 32",
            "jae 3f",
            "mov ecx, r11d",
            "mov r11d, 1",
            "shl r11d, cl",
            "dec r11d",
            "and eax, r11d",
            "xor ecx, ecx",
            "3:",
            "test eax, eax",
            "jz 9f",
            "4:",
            "tzcnt ecx, eax",
            "mov [rsp + 8], eax",
            "mov [rsp + 12], ecx",
            "cmp r8, 1",
            "je 7f",
            "lea r11, [rsi + rdx]",
            "mov eax, ecx",
            "add r11, rax",
            "xor rax, rax",
            "5:",
            "mov rcx, r8",
            "sub rcx, rax",
            "cmp rcx, 8",
            "jb 6f",
            "mov rcx, [r11 + rax]",
            "cmp rcx, [rdi + rax]",
            "jne 8f",
            "add rax, 8",
            "jmp 5b",
            "6:",
            "cmp rax, r8",
            "jae 7f",
            "movzx ecx, byte ptr [r11 + rax]",
            "cmp cl, byte ptr [rdi + rax]",
            "jne 8f",
            "inc rax",
            "jmp 6b",
            "7:",
            "mov r11, [rsp]",
            "mov eax, [rsp + 12]",
            "add rax, rdx",
            "add rax, [r11]",
            "lea rcx, [r10 + 16]",
            "cmp rcx, [r11 + 16]",
            "ja 29f",
            "mov [r10], rax",
            "add rax, r8",
            "mov [r10 + 8], rax",
            "mov r10, rcx",
            "8:",
            "mov eax, [rsp + 8]",
            "lea ecx, [eax - 1]",
            "and eax, ecx",
            "jnz 4b",
            "9:",
            "xor ecx, ecx",
            "add rdx, 32",
            "jmp 20b",
            "29:",
            "mov eax, [rsp + 12]",
            "add rdx, rax",
            "30:",
            "mov r11, [rsp]",
            "mov rax, r10",
            "sub rax, [r11 + 24]",
            "shr rax, 4",
            "add rsp, 64",
            in("rsi") hay,
            in("rdi") needle,
            in("r8") needle_len,
            in("r9") limit,
            inout("r10") out => _,
            inout("rdx") pos => next,
            out("rcx") _,
            inout("rax") params as usize => written,
            out("r11") _,
            out("ymm0") _,
            out("ymm1") _,
        );
    }
    (written, next)
}

/// fold 热循环。块折叠是范围判断后 `vpor` 0x20，只动 `A-Z`。
///
/// # Safety
///
/// 同 `asm_kernel_raw`。`needle` 必须已经按 ASCII `A-Z` 折叠。
#[target_feature(enable = "avx2,bmi1")]
#[inline(never)]
unsafe fn asm_kernel_fold(
    hay: *const u8,
    needle: *const u8,
    needle_len: usize,
    limit: usize,
    pos: usize,
    out: *mut u8,
    params: *const Params,
) -> (usize, usize) {
    let written: usize;
    let next: usize;
    unsafe {
        asm!(
            "sub rsp, 64",
            "mov [rsp], rax",
            "vpbroadcastb ymm0, byte ptr [rdi]",
            "mov eax, 0x40",
            "vmovd xmm3, eax",
            "vpbroadcastb ymm3, xmm3",
            "mov eax, 0x5A",
            "vmovd xmm4, eax",
            "vpbroadcastb ymm4, xmm4",
            "mov eax, 0x20",
            "vmovd xmm5, eax",
            "vpbroadcastb ymm5, xmm5",
            "mov rcx, rdx",
            "and rcx, 31",
            "and rdx, -32",
            "20:",
            "mov r11, [rsp]",
            "cmp rdx, [r11 + 8]",
            "jae 30f",
            "cmp rdx, r9",
            "jae 30f",
            "vmovdqu ymm1, [rsi + rdx]",
            "vpcmpgtb ymm2, ymm1, ymm3",
            "vmovdqu [rsp + 32], ymm0",
            "vpcmpgtb ymm0, ymm1, ymm4",
            "vpandn ymm0, ymm0, ymm2",
            "vpand ymm0, ymm0, ymm5",
            "vpor ymm1, ymm1, ymm0",
            "vmovdqu ymm0, [rsp + 32]",
            "vpcmpeqb ymm1, ymm1, ymm0",
            "vpmovmskb eax, ymm1",
            "test eax, eax",
            "jz 9f",
            "test rcx, rcx",
            "jz 2f",
            "mov r11d, 1",
            "shl r11d, cl",
            "dec r11d",
            "not r11d",
            "and eax, r11d",
            "xor ecx, ecx",
            "2:",
            "mov r11, r9",
            "sub r11, rdx",
            "cmp r11, 32",
            "jae 3f",
            "mov ecx, r11d",
            "mov r11d, 1",
            "shl r11d, cl",
            "dec r11d",
            "and eax, r11d",
            "xor ecx, ecx",
            "3:",
            "test eax, eax",
            "jz 9f",
            "4:",
            "tzcnt ecx, eax",
            "mov [rsp + 8], eax",
            "mov [rsp + 12], ecx",
            "cmp r8, 1",
            "je 7f",
            "lea r11, [rsi + rdx]",
            "mov eax, ecx",
            "add r11, rax",
            "xor rax, rax",
            "5:",
            "cmp rax, r8",
            "jae 7f",
            "movzx ecx, byte ptr [r11 + rax]",
            "cmp cl, 0x41",
            "jb 6f",
            "cmp cl, 0x5A",
            "ja 6f",
            "or cl, 0x20",
            "6:",
            "cmp cl, byte ptr [rdi + rax]",
            "jne 8f",
            "inc rax",
            "jmp 5b",
            "7:",
            "mov r11, [rsp]",
            "mov eax, [rsp + 12]",
            "add rax, rdx",
            "add rax, [r11]",
            "lea rcx, [r10 + 16]",
            "cmp rcx, [r11 + 16]",
            "ja 29f",
            "mov [r10], rax",
            "add rax, r8",
            "mov [r10 + 8], rax",
            "mov r10, rcx",
            "8:",
            "mov eax, [rsp + 8]",
            "lea ecx, [eax - 1]",
            "and eax, ecx",
            "jnz 4b",
            "9:",
            "xor ecx, ecx",
            "add rdx, 32",
            "jmp 20b",
            "29:",
            "mov eax, [rsp + 12]",
            "add rdx, rax",
            "30:",
            "mov r11, [rsp]",
            "mov rax, r10",
            "sub rax, [r11 + 24]",
            "shr rax, 4",
            "add rsp, 64",
            in("rsi") hay,
            in("rdi") needle,
            in("r8") needle_len,
            in("r9") limit,
            inout("r10") out => _,
            inout("rdx") pos => next,
            out("rcx") _,
            inout("rax") params as usize => written,
            out("r11") _,
            out("ymm0") _,
            out("ymm1") _,
            out("ymm2") _,
            out("ymm3") _,
            out("ymm4") _,
            out("ymm5") _,
        );
    }
    (written, next)
}
