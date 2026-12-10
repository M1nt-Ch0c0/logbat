//! SSE4.2 `pcmpestri`，Equal Ordered，imm8 = 0x0C。
//!
//! 不用 `pcmpistri`：隐式长度会在 `0x00` 处截断。
//! 不用 AVX-512。这里只开 `sse4.2` 这一个 target feature。

use std::arch::x86_64::{
    __m128i, _mm_cmpestri, _mm_cvtsi32_si128, _mm_loadu_si128, _mm_set1_epi8, _mm_setr_epi8,
    _mm_xor_si128, _rdtsc,
};
use std::time::Instant;

use logbat_types::{ByteOffset, ByteSpan};

use crate::PCMPESTRI_EQUAL_ORDERED_IMM8;

/// 一次探测四个互不重叠的窗口，用来挡住未命中时的指令延迟。
/// 命中则退回单窗口，避免漏掉窗口内的重叠命中。
const MISS_LANES: usize = 4;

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

/// # Safety
///
/// 调用方必须已经确认 CPU 支持 SSE4.2。
#[export_name = "find_pcmpestri_sse"]
#[inline(never)]
#[target_feature(enable = "sse4.2")]
pub unsafe fn find_pcmpestri_sse(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    out: &mut Vec<ByteSpan>,
) -> Result<(), logbat_types::Error> {
    debug_assert!(!needle.is_empty());
    let n = needle.len();
    if hay.len() < n {
        return Ok(());
    }
    if n > 16 {
        // 前 16 字节交给 pcmpestri，剩下的标量核对。
        scan_prefix16(base, hay, needle, out);
    } else if n == 16 {
        scan_exact16(base, hay, needle, out);
    } else {
        scan_short(base, hay, needle, out);
    }
    Ok(())
}

/// # Safety
///
/// 调用方必须已经确认 CPU 支持 SSE4.2。
#[inline(never)]
#[target_feature(enable = "sse4.2")]
pub unsafe fn time_pcmpestri_op(iters: u64) -> PcmpestriTiming {
    let tsc_hz = calibrate_tsc_hz();
    let _ = dep_loop(2_000);
    let _ = indep_loop(2_000);

    let tsc0 = _rdtsc();
    let t0 = Instant::now();
    let dep = dep_loop(iters);
    let dep_elapsed = t0.elapsed().as_nanos();
    let tsc1 = _rdtsc();
    std::hint::black_box(dep);

    let tsc2 = _rdtsc();
    let t1 = Instant::now();
    let indep = indep_loop(iters);
    let indep_elapsed = t1.elapsed().as_nanos();
    let tsc3 = _rdtsc();
    std::hint::black_box(indep);

    let iters_f = iters.max(1) as f64;
    PcmpestriTiming {
        dependent_ns: dep_elapsed as f64 / iters_f,
        independent_ns: indep_elapsed as f64 / iters_f,
        dependent_tsc_cycles: tsc1.wrapping_sub(tsc0) as f64 / iters_f,
        independent_tsc_cycles: tsc3.wrapping_sub(tsc2) as f64 / iters_f,
        tsc_hz,
    }
}

#[target_feature(enable = "sse4.2")]
#[inline]
unsafe fn cmp_ordered(needle: __m128i, nlen: i32, window: __m128i, wlen: i32) -> i32 {
    // EAX = nlen，EDX = wlen。imm8 必须是立即数 0x0C。
    _mm_cmpestri(
        needle,
        nlen,
        window,
        wlen,
        PCMPESTRI_EQUAL_ORDERED_IMM8,
    )
}

#[target_feature(enable = "sse4.2")]
#[inline]
unsafe fn load16_at(ptr: *const u8) -> __m128i {
    _mm_loadu_si128(ptr as *const __m128i)
}

/// 只复制 `len` 个字节（`len <= 16`），其余保持 0。避免读出 hay 尾部。
#[target_feature(enable = "sse4.2")]
#[inline]
unsafe fn load_prefix(ptr: *const u8, len: usize) -> __m128i {
    debug_assert!(len <= 16);
    let mut tmp = [0u8; 16];
    std::ptr::copy_nonoverlapping(ptr, tmp.as_mut_ptr(), len);
    _mm_loadu_si128(tmp.as_ptr() as *const __m128i)
}

#[inline(always)]
fn push_hit(out: &mut Vec<ByteSpan>, base: ByteOffset, at: usize, n: usize) {
    let start = base + at as u64;
    out.push(ByteSpan::new(start, start + n as u64));
}

/// needle 短于 16。一个 16 字节窗口能覆盖的起点是 `0..=16-n`。
/// 全未命中时前进 `16-n+1`。四个这样的窗口起点不重叠，可以一起探测。
/// 任一窗口命中就退回单步，并从命中的下一字节继续，这样重叠不会丢。
#[target_feature(enable = "sse4.2")]
unsafe fn scan_short(base: ByteOffset, hay: &[u8], needle: &[u8], out: &mut Vec<ByteSpan>) {
    let n = needle.len();
    debug_assert!((1..16).contains(&n));
    let nv = load_prefix(needle.as_ptr(), n);
    let nlen = n as i32;
    let limit = (16 - n) as i32;
    let step = 16 - n + 1;
    let mut i = 0usize;
    while i + n <= hay.len() {
        let avail = hay.len() - i;
        if avail >= (MISS_LANES - 1) * step + 16 {
            let p = hay.as_ptr();
            let c0 = cmp_ordered(nv, nlen, load16_at(p.add(i)), 16);
            let c1 = cmp_ordered(nv, nlen, load16_at(p.add(i + step)), 16);
            let c2 = cmp_ordered(nv, nlen, load16_at(p.add(i + 2 * step)), 16);
            let c3 = cmp_ordered(nv, nlen, load16_at(p.add(i + 3 * step)), 16);
            if c0 > limit && c1 > limit && c2 > limit && c3 > limit {
                i += MISS_LANES * step;
                continue;
            }
        }
        if avail >= 16 {
            let idx = cmp_ordered(nv, nlen, load16_at(hay.as_ptr().add(i)), 16);
            if idx <= limit {
                let at = i + idx as usize;
                push_hit(out, base, at, n);
                i = at + 1;
            } else {
                i += step;
            }
        } else {
            let idx = cmp_ordered(nv, nlen, load_prefix(hay.as_ptr().add(i), avail), avail as i32);
            let max_start = (avail - n) as i32;
            if idx <= max_start {
                let at = i + idx as usize;
                push_hit(out, base, at, n);
                i = at + 1;
            } else {
                break;
            }
        }
    }
}

/// 16 字节 needle 在 16 字节窗口里只可能命中下标 0，所以每条指令只确认一个对齐。
/// 四条一起发，命中与否都可以直接收下，不必退回单步。
#[target_feature(enable = "sse4.2")]
unsafe fn scan_exact16(base: ByteOffset, hay: &[u8], needle: &[u8], out: &mut Vec<ByteSpan>) {
    debug_assert_eq!(needle.len(), 16);
    let nv = load16_at(needle.as_ptr());
    let mut i = 0usize;
    while i + 19 <= hay.len() {
        let p = hay.as_ptr();
        let c0 = cmp_ordered(nv, 16, load16_at(p.add(i)), 16);
        let c1 = cmp_ordered(nv, 16, load16_at(p.add(i + 1)), 16);
        let c2 = cmp_ordered(nv, 16, load16_at(p.add(i + 2)), 16);
        let c3 = cmp_ordered(nv, 16, load16_at(p.add(i + 3)), 16);
        if c0 == 0 {
            push_hit(out, base, i, 16);
        }
        if c1 == 0 {
            push_hit(out, base, i + 1, 16);
        }
        if c2 == 0 {
            push_hit(out, base, i + 2, 16);
        }
        if c3 == 0 {
            push_hit(out, base, i + 3, 16);
        }
        i += 4;
    }
    while i + 16 <= hay.len() {
        let idx = cmp_ordered(nv, 16, load16_at(hay.as_ptr().add(i)), 16);
        if idx == 0 {
            push_hit(out, base, i, 16);
        }
        i += 1;
    }
}

/// needle 长于 16：`pcmpestri` 只确认前 16 字节（同样只可能是窗口下标 0），尾部标量比较。
#[target_feature(enable = "sse4.2")]
unsafe fn scan_prefix16(base: ByteOffset, hay: &[u8], needle: &[u8], out: &mut Vec<ByteSpan>) {
    let n = needle.len();
    debug_assert!(n > 16);
    let nv = load16_at(needle.as_ptr());
    let tail = &needle[16..];
    let mut i = 0usize;
    while i + n + 3 <= hay.len() {
        let p = hay.as_ptr();
        let c0 = cmp_ordered(nv, 16, load16_at(p.add(i)), 16);
        let c1 = cmp_ordered(nv, 16, load16_at(p.add(i + 1)), 16);
        let c2 = cmp_ordered(nv, 16, load16_at(p.add(i + 2)), 16);
        let c3 = cmp_ordered(nv, 16, load16_at(p.add(i + 3)), 16);
        if c0 == 0 && &hay[i + 16..i + n] == tail {
            push_hit(out, base, i, n);
        }
        if c1 == 0 && &hay[i + 17..i + 1 + n] == tail {
            push_hit(out, base, i + 1, n);
        }
        if c2 == 0 && &hay[i + 18..i + 2 + n] == tail {
            push_hit(out, base, i + 2, n);
        }
        if c3 == 0 && &hay[i + 19..i + 3 + n] == tail {
            push_hit(out, base, i + 3, n);
        }
        i += 4;
    }
    while i + n <= hay.len() {
        let idx = cmp_ordered(nv, 16, load16_at(hay.as_ptr().add(i)), 16);
        if idx == 0 && &hay[i + 16..i + n] == tail {
            push_hit(out, base, i, n);
        }
        i += 1;
    }
}

#[target_feature(enable = "sse4.2")]
#[inline(never)]
unsafe fn dep_loop(iters: u64) -> __m128i {
    // 3 字节 needle "abc"。窗口依赖上一次的 ECX，形成延迟链。
    let needle = _mm_setr_epi8(
        b'a' as i8,
        b'b' as i8,
        b'c' as i8,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    let mut window = _mm_set1_epi8(b'd' as i8);
    let mut i = 0u64;
    while i < iters {
        let idx = cmp_ordered(needle, 3, window, 16);
        window = _mm_xor_si128(window, _mm_cvtsi32_si128(idx));
        i += 1;
    }
    window
}

#[target_feature(enable = "sse4.2")]
#[inline(never)]
unsafe fn indep_loop(iters: u64) -> i32 {
    let needle = _mm_setr_epi8(
        b'a' as i8,
        b'b' as i8,
        b'c' as i8,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    // 64 个不同窗口。salt 每轮自增，但不依赖 pcmpestri 的结果，方便流水。
    let mut raw = [0u8; 16 * 64];
    for (i, b) in raw.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(17).wrapping_add(3);
    }
    raw[0] = b'a';
    raw[1] = b'b';
    raw[2] = b'c';
    let mut windows = [_mm_set1_epi8(0); 64];
    for k in 0..64 {
        windows[k] = load16_at(raw.as_ptr().add(k * 16));
    }
    let mut acc = 0i32;
    let mut salt = 0i32;
    let mut i = 0u64;
    while i < iters {
        let w = _mm_xor_si128(windows[(i as usize) & 63], _mm_cvtsi32_si128(salt));
        salt = salt.wrapping_add(1);
        acc = acc.wrapping_add(cmp_ordered(needle, 3, w, 16));
        i += 1;
    }
    acc
}

fn calibrate_tsc_hz() -> f64 {
    let start = Instant::now();
    let t0 = unsafe { _rdtsc() };
    while start.elapsed() < std::time::Duration::from_millis(40) {
        std::hint::spin_loop();
    }
    let elapsed = start.elapsed().as_nanos().max(1) as f64;
    let t1 = unsafe { _rdtsc() };
    (t1.wrapping_sub(t0) as f64) / (elapsed / 1e9)
}
