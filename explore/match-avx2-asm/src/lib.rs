//! AVX2 首字节过滤的字面匹配。语义同 `docs/kernel.md` 第 6 节和 `match_cases()`。
//!
//! ASCII case fold 只把 `A-Z` 的 `0x20` 位置位。`>= 0x80` 的字节原样比较。
//! 这不是 Unicode casefold。
//!
//! 没有 AVX-512，本包也不使用 AVX-512。手写汇编只用 caller-saved：
//! `rax/rcx/rdx/rsi/rdi/r8–r11` 和 `ymm0–ymm5`，避免在 Windows x64 上踩坏
//! 调用者保存的 `xmm6–xmm15`。

#[cfg(target_arch = "x86_64")]
mod asm_find;
#[cfg(target_arch = "x86_64")]
mod intrin;
mod memmem_find;

use logbat_types::{ByteOffset, ByteSpan, Error};

/// 只折叠 ASCII `A-Z`。`>= 0x80` 以及非字母字节保持原值。
#[inline(always)]
pub(crate) fn fold_ascii(b: u8) -> u8 {
    if b.is_ascii_uppercase() {
        b | 0x20
    } else {
        b
    }
}

#[inline(always)]
pub(crate) fn eq_at(hay: &[u8], i: usize, needle: &[u8], fold: bool) -> bool {
    let w = &hay[i..i + needle.len()];
    if fold {
        w.iter().zip(needle.iter()).all(|(h, n)| fold_ascii(*h) == fold_ascii(*n))
    } else {
        w == needle
    }
}

fn push_hit(out: &mut Vec<ByteSpan>, base: ByteOffset, i: usize, n: usize) {
    let start = base + i as u64;
    out.push(ByteSpan::new(start, start + n as u64));
}

/// 朴素逐起点比较。允许重叠，空 needle 报错。
#[inline(never)]
pub fn find_baseline(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    let n = needle.len();
    if hay.len() < n {
        return Ok(());
    }
    for i in 0..=hay.len() - n {
        if eq_at(hay, i, needle, ascii_case_fold) {
            push_hit(out, base, i, n);
        }
    }
    Ok(())
}

#[cfg(target_arch = "x86_64")]
pub use asm_find::find_avx2_asm;
#[cfg(target_arch = "x86_64")]
pub use intrin::find_avx2_intrin;
#[cfg(not(target_arch = "x86_64"))]
pub use find_baseline as find_avx2_asm;
#[cfg(not(target_arch = "x86_64"))]
pub use find_baseline as find_avx2_intrin;
pub use memmem_find::find_memmem;

/// 选择结果见 `docs/archive/README.md`。
/// 手写汇编没有稳定超过 intrinsic 与 memmem 中的较好者，所以这里走 intrinsic。
#[inline(never)]
pub fn find_chosen(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    ascii_case_fold: bool,
    out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    find_avx2_intrin(base, hay, needle, ascii_case_fold, out)
}

/// `find_chosen` 实际调用的实现名，供基准 notes 使用。
pub fn chosen_name() -> &'static str {
    "find_avx2_intrin"
}

#[cfg(test)]
mod tests {
    use super::*;
    use logbat_types::{match_cases, ByteSpan, Error, XorShift64, SEED_DIFF};

    fn oracle_fold(b: u8) -> u8 {
        if (b'A'..=b'Z').contains(&b) {
            b | 0x20
        } else {
            b
        }
    }

    fn oracle(
        base: u64,
        hay: &[u8],
        needle: &[u8],
        fold: bool,
    ) -> Result<Vec<ByteSpan>, Error> {
        if needle.is_empty() {
            return Err(Error::EmptyNeedle);
        }
        let n = needle.len();
        let mut out = Vec::new();
        if hay.len() < n {
            return Ok(out);
        }
        let mut i = 0;
        while i + n <= hay.len() {
            let w = &hay[i..i + n];
            let ok = if fold {
                w.iter().zip(needle.iter()).all(|(h, c)| oracle_fold(*h) == oracle_fold(*c))
            } else {
                let mut same = true;
                for k in 0..n {
                    if w[k] != needle[k] {
                        same = false;
                        break;
                    }
                }
                same
            };
            if ok {
                let s = base + i as u64;
                out.push(ByteSpan::new(s, s + n as u64));
            }
            i += 1;
        }
        Ok(out)
    }

    type Find = fn(u64, &[u8], &[u8], bool, &mut Vec<ByteSpan>) -> Result<(), Error>;

    fn all_find() -> Vec<(&'static str, Find)> {
        vec![
            ("baseline", find_baseline),
            ("memmem", find_memmem),
            ("avx2_intrin", find_avx2_intrin),
            ("avx2_asm", find_avx2_asm),
            ("chosen", find_chosen),
        ]
    }

    fn assert_eq_hits(name: &str, got: &[ByteSpan], expect: &[ByteSpan]) {
        if got == expect {
            return;
        }
        let n = got.len().min(expect.len());
        for i in 0..n {
            if got[i] != expect[i] {
                panic!(
                    "{name} mismatch at {i}: got {:?} expect {:?} (got_len {} exp_len {})",
                    got[i],
                    expect[i],
                    got.len(),
                    expect.len()
                );
            }
        }
        panic!(
            "{name} length got {} expect {} (prefix matched)",
            got.len(),
            expect.len()
        );
    }

    fn check_all(base: u64, hay: &[u8], needle: &[u8], fold: bool) {
        let expect = oracle(base, hay, needle, fold).unwrap();
        for (name, f) in all_find() {
            let mut got = Vec::new();
            f(base, hay, needle, fold, &mut got).unwrap();
            assert_eq_hits(name, &got, &expect);
        }
    }

    #[test]
    fn match_cases_all_candidates() {
        for case in match_cases() {
            for (name, f) in all_find() {
                let mut out = vec![ByteSpan::new(9, 9)];
                let result = f(case.base, case.hay, case.needle, case.ascii_case_fold, &mut out);
                if case.empty_needle {
                    assert_eq!(result, Err(Error::EmptyNeedle), "{} {}", name, case.name);
                    assert_eq!(out, vec![ByteSpan::new(9, 9)], "{} appended on empty", name);
                } else {
                    assert_eq!(result, Ok(()), "{} {}", name, case.name);
                    assert_eq_hits(&format!("{} {}", name, case.name), &out[1..], case.hits);
                }
            }
        }
    }

    #[test]
    fn empty_hay_and_longer_needle() {
        check_all(0, b"", b"a", false);
        check_all(3, b"ab", b"abcd", false);
        check_all(3, b"ab", b"abcd", true);
        let mut out = Vec::new();
        assert_eq!(find_baseline(0, b"", b"", false, &mut out), Err(Error::EmptyNeedle));
        assert!(out.is_empty());
    }

    #[test]
    fn overlap_phrase_not_first_word() {
        // 先搜 "foo" 再按词长跳过会漏掉起点 4。
        check_all(0, b"foo foo bar", b"foo bar", false);
        check_all(50, b"foo foo bar", b"Foo Bar", true);
        check_all(0, b"a a a", b"a a", false);
        let expect = oracle(0, b"a a a", b"a a", false).unwrap();
        assert_eq!(expect.len(), 2);
        assert_eq!(expect[0], ByteSpan::new(0, 3));
        assert_eq!(expect[1], ByteSpan::new(2, 5));
        check_all(0, b"aaaa", b"aa", false);
        check_all(1000, b"aaaa", b"aa", true);
    }

    #[test]
    fn absolute_base_past_4gib() {
        let base = 5u64 << 32;
        check_all(base, b"xyzxyz", b"xyz", false);
        let hits = oracle(base, b"xyzxyz", b"xyz", false).unwrap();
        assert_eq!(hits[0].start, base);
        assert_eq!(hits[1], ByteSpan::new(base + 3, base + 6));
    }

    #[test]
    fn fold_does_not_touch_high_bytes_or_non_letters() {
        check_all(0, &[0xC1], &[0xE1], true);
        check_all(0, &[0xC1], &[0xC1], true);
        check_all(0, &[0xC0], &[0xE0], true);
        check_all(0, &[0x84], &[0xA4], true);
        check_all(0, b"@", b"`", true);
        check_all(0, b"[", b"{", true);
        check_all(0, &[0x01], &[0x21], true);
        check_all(0, b"Z", b"z", true);
        check_all(0, b"A", b"a", true);
        check_all(7, b"A\x80\xC1Z", b"a\x80\xc1z", true);
        check_all(7, b"A\x80\xE1Z", b"a\x80\xc1z", true);
        check_all(0, b"[@`", b"{@`", true);
        // 高位字节出现在 needle 中间和首字节。
        check_all(1, &[0xFF, b'A', 0x80, b'B'], &[0xFF, b'a', 0x80, b'b'], true);
        check_all(1, &[0xFF, b'A', 0x80, b'B'], &[0xFF, b'a', 0x81, b'b'], true);
        let mut one = Vec::new();
        find_avx2_asm(0, &[0xC1], &[0xE1], true, &mut one).unwrap();
        assert!(one.is_empty(), "0xC1 must not fold onto 0xE1");
    }

    #[test]
    fn unaligned_starts_0_to_31() {
        let needle = b"Ab\x80Z";
        let hay_len = 96;
        let mut storage = vec![0x11u8; 64 + hay_len];
        let addr = storage.as_ptr() as usize;
        let pad = (32 - (addr % 32)) % 32;
        for align in 0..32 {
            let start = pad + align;
            storage.fill(0x11);
            let end = start + hay_len;
            // 头、中、尾各放一处，覆盖对齐和 32 字节边界。
            for at in [0usize, 15, 31, 32, hay_len - needle.len()] {
                let dst = start + at;
                storage[dst] = b'a';
                storage[dst + 1] = b'B';
                storage[dst + 2] = 0x80;
                storage[dst + 3] = b'z';
            }
            let hay = &storage[start..end];
            assert_eq!(hay.as_ptr() as usize % 32, align, "align {align}");
            check_all(align as u64, hay, needle, true);
            check_all(align as u64, hay, needle, false);
        }
    }

    #[test]
    fn tails_32n_plus_r() {
        let needles: &[&[u8]] = &[b"a", b"aa", b"Err", b"foo bar", &[b'Q'; 32], &[b'Q'; 33]];
        for chunks in [0usize, 1, 2, 4] {
            for r in 0..32 {
                let len = 32 * chunks + r;
                for needle in needles {
                    if len < needle.len() {
                        continue;
                    }
                    let mut hay = vec![0x11u8; len];
                    let last = len - needle.len();
                    for at in [0usize, last / 2, last] {
                        if at + needle.len() <= hay.len() {
                            hay[at..at + needle.len()].copy_from_slice(needle);
                        }
                    }
                    // 密集重叠区，防止只在种植点碰巧对上。
                    if needle == b"aa" && len >= 8 {
                        for b in &mut hay[0..8] {
                            *b = b'a';
                        }
                    }
                    check_all(10, &hay, needle, false);
                    let mut folded = hay.clone();
                    if needle.iter().all(|b| b.is_ascii_alphabetic() || *b == b' ') {
                        for b in &mut folded {
                            if b.is_ascii_lowercase() {
                                *b &= !0x20;
                            }
                        }
                        check_all(10, &folded, needle, true);
                    }
                }
            }
        }
    }

    #[test]
    fn dense_overlap_and_high_byte_mix() {
        let hay = vec![b'a'; 400];
        check_all(0, &hay, b"aa", false);
        check_all(8, &hay, b"aaa", true);
        let mut mixed = hay.clone();
        mixed.extend_from_slice(&[0x80, 0xFF, 0xC1, 0x7F, b'A', b'Z']);
        mixed.extend(std::iter::repeat(b'a').take(50));
        check_all(99, &mixed, b"aa", true);
        check_all(99, &mixed, &[0x80, 0xFF], false);
        check_all(99, &mixed, &[0xC1], true);
        check_all(99, &[0xC1, 0xE1], &[0xE1], true);
    }

    #[test]
    fn differential_at_least_1mib() {
        let mut rng = XorShift64::new(SEED_DIFF);
        let len = (1 << 20) + 37;
        let mut hay = vec![0u8; len];
        for b in &mut hay {
            *b = (rng.next_u64() & 0xFF) as u8;
        }
        // 种入短词、32 字节词、带空格短语、重叠段和高位字节。
        let long = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ012345";
        assert_eq!(long.len(), 32);
        let plants: &[(&[u8], usize)] = &[
            (b"aa", 100),
            (b"Error", 1000),
            (b"foo bar", 4090),
            (long, 32 * 100 + 3),
            (&[0xC1, 0x80, b'A'], 32 * 200 + 31),
            (b"foo bar", len - b"foo bar".len()),
            (b"aa", len - 2),
        ];
        for &(needle, at) in plants {
            hay[at..at + needle.len()].copy_from_slice(needle);
        }
        for i in 0..64 {
            hay[50_000 + i] = b'A';
        }
        hay[70_000] = 0xFF;
        hay[70_001] = 0x80;
        hay[70_002] = b'Z';

        let needles: Vec<&[u8]> = vec![
            b"aa",
            b"Error",
            b"foo bar",
            long,
            &[0xC1, 0x80, b'A'],
            &[0xC1, 0x80, b'a'],
            b"a",
            &[0xFF, 0x80, b'z'],
            b"qq",
        ];
        for needle in needles {
            for fold in [false, true] {
                check_all(1 << 33, &hay, needle, fold);
            }
        }
    }
}
