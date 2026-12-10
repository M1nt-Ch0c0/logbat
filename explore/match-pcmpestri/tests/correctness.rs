//! 独立 oracle，不用 `find_baseline` 生成期望。
//! 单词（不含 0x20）和短语（含 0x20）分开测。短语是原始子串，没有短语语法。

use logbat_types::{
    match_cases, ByteSpan, Error, XorShift64, SEED_DIFF,
};
use match_pcmpestri::{
    find_baseline, find_chosen, find_fold_alloc, find_memmem, find_pcmpestri,
    PCMPESTRI_EQUAL_ORDERED_IMM8,
};

type Find = fn(u64, &[u8], &[u8], bool, &mut Vec<ByteSpan>) -> Result<(), Error>;

fn finders() -> Vec<(&'static str, Find)> {
    vec![
        ("baseline", find_baseline),
        ("memmem", find_memmem),
        ("fold_alloc", find_fold_alloc),
        ("pcmpestri", find_pcmpestri),
        ("chosen", find_chosen),
    ]
}

/// 256 表折叠。和库里的异或比较不是同一段代码。
fn oracle(base: u64, hay: &[u8], needle: &[u8], fold: bool) -> Result<Vec<ByteSpan>, Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    let mut tab = [0u8; 256];
    for b in 0..256 {
        let b = b as u8;
        tab[b as usize] = if fold && (b'A'..=b'Z').contains(&b) {
            b | 0x20
        } else {
            b
        };
    }
    let n = needle.len();
    let mut hits = Vec::new();
    if hay.len() < n {
        return Ok(hits);
    }
    let needle_f: Vec<u8> = needle.iter().map(|&b| tab[b as usize]).collect();
    for i in 0..=hay.len() - n {
        let ok = if fold {
            hay[i..i + n]
                .iter()
                .zip(needle_f.iter())
                .all(|(&h, &nd)| tab[h as usize] == nd)
        } else {
            &hay[i..i + n] == needle
        };
        if ok {
            let s = base + i as u64;
            hits.push(ByteSpan::new(s, s + n as u64));
        }
    }
    Ok(hits)
}

fn assert_agree(label: &str, base: u64, hay: &[u8], needle: &[u8], fold: bool) {
    let expect = oracle(base, hay, needle, fold);
    for (name, f) in finders() {
        let mut out = Vec::new();
        let got = f(base, hay, needle, fold, &mut out);
        match &expect {
            Err(e) => {
                assert_eq!(got, Err(*e), "{name} {label}");
                assert!(out.is_empty(), "{name} {label} appended on error");
            }
            Ok(hits) => {
                assert_eq!(got, Ok(()), "{name} {label}");
                if &out != hits {
                    let pos = out
                        .iter()
                        .zip(hits.iter())
                        .position(|(a, b)| a != b)
                        .unwrap_or(out.len().min(hits.len()));
                    panic!(
                        "{name} {label} fold={fold} n={} hay={} at {pos}: got {} hits, oracle {}",
                        needle.len(),
                        hay.len(),
                        out.len(),
                        hits.len()
                    );
                }
            }
        }
    }
}

#[test]
fn imm8_equal_ordered_is_0x0c_not_low_two_bits() {
    assert_eq!(PCMPESTRI_EQUAL_ORDERED_IMM8, 0x0C);
    assert_eq!(PCMPESTRI_EQUAL_ORDERED_IMM8 & 0b11, 0b00);
    assert_eq!((PCMPESTRI_EQUAL_ORDERED_IMM8 >> 2) & 0b11, 0b11);
    assert_eq!((PCMPESTRI_EQUAL_ORDERED_IMM8 >> 4) & 0b11, 0b00);
    assert_eq!((PCMPESTRI_EQUAL_ORDERED_IMM8 >> 6) & 1, 0);
    assert_ne!(PCMPESTRI_EQUAL_ORDERED_IMM8, 0x03);
}

#[test]
fn host_has_sse42_and_not_avx512() {
    assert!(std::is_x86_feature_detected!("sse4.2"));
    assert!(!std::is_x86_feature_detected!("avx512f"));
}

#[test]
fn match_cases_and_unaligned_copies() {
    for case in match_cases() {
        for align in 0..16 {
            let mut buf = vec![0x5Au8; case.hay.len() + align];
            buf[align..align + case.hay.len()].copy_from_slice(case.hay);
            let hay = &buf[align..align + case.hay.len()];
            let mut out = Vec::new();
            let result = find_pcmpestri(case.base, hay, case.needle, case.ascii_case_fold, &mut out);
            if case.empty_needle {
                assert_eq!(result, Err(Error::EmptyNeedle), "{}", case.name);
                assert!(out.is_empty(), "{}", case.name);
            } else {
                assert_eq!(result, Ok(()), "{}", case.name);
                assert_eq!(out, case.hits, "{} align {align}", case.name);
            }
            assert_agree(
                case.name,
                case.base,
                hay,
                case.needle,
                case.ascii_case_fold,
            );
        }
    }
}

#[test]
fn empty_needle_does_not_append() {
    for (_name, f) in finders() {
        let mut out = vec![ByteSpan::new(1, 2)];
        let err = f(0, b"abc", b"", false, &mut out).unwrap_err();
        assert_eq!(err, Error::EmptyNeedle);
        assert_eq!(out, vec![ByteSpan::new(1, 2)]);
        let err = f(9, b"", b"", true, &mut out).unwrap_err();
        assert_eq!(err, Error::EmptyNeedle);
        assert_eq!(out.len(), 1);
    }
}

#[test]
fn words_are_raw_substrings_without_space() {
    let needle = b"bar";
    assert!(!needle.contains(&b' '));
    let hay = b"foobar foo bar";
    // foobar 里的 bar，以及后面的 bar。不是单词边界。
    assert_agree("word-bar", 0, hay, needle, false);
    let expect = oracle(0, hay, needle, false).unwrap();
    assert_eq!(
        expect,
        vec![ByteSpan::new(3, 6), ByteSpan::new(11, 14)]
    );
    // 大小写只折 ASCII 字母。
    assert_agree("word-bar-fold", 50, b"foobAr BAR", b"bar", true);
    let folded = oracle(50, b"foobAr BAR", b"bar", true).unwrap();
    assert_eq!(folded.len(), 2);
    assert_eq!(folded[0], ByteSpan::new(53, 56));
}

#[test]
fn phrases_are_raw_slices_containing_space() {
    let needle = b"foo bar";
    assert!(needle.contains(&b' '));
    // 两个空格、制表符、粘在一起的 foobar 都不是这个短语。
    let hay = b"foobar foo  bar foo\tbar foo bar";
    assert_agree("phrase", 10, hay, needle, false);
    let expect = oracle(10, hay, needle, false).unwrap();
    assert_eq!(expect, vec![ByteSpan::new(34, 41)]);
    // 短语 fold 仍然是原始子串，不拆词。
    let hay_f = b"xx FOO BAR yy foo  bar";
    assert_agree("phrase-fold", 0, hay_f, needle, true);
    let hits = oracle(0, hay_f, needle, true).unwrap();
    assert_eq!(hits, vec![ByteSpan::new(3, 10)]);
    assert_agree("phrase-fold-off", 0, hay_f, needle, false);
    assert!(oracle(0, hay_f, needle, false).unwrap().is_empty());
}

#[test]
fn embedded_nul_is_not_a_terminator() {
    let hay = b"\0abc\0abc\0ab";
    assert_agree("nul-abc", 0, hay, b"abc", false);
    let hits = oracle(0, hay, b"abc", false).unwrap();
    assert_eq!(hits, vec![ByteSpan::new(1, 4), ByteSpan::new(5, 8)]);
    assert_agree("nul-inside-needle", 7, hay, b"\0abc", false);
    let hits = oracle(7, hay, b"\0abc", false).unwrap();
    // hay = \0 a b c \0 a b c \0 a b，`\0abc` 只在下标 0 和 4。
    assert_eq!(hits, vec![ByteSpan::new(7, 11), ByteSpan::new(11, 15)]);
    // needle 自身含 0x00，且后面还有命中。
    let hay2 = b"a\0bXXa\0b";
    assert_agree("nul-needle", 0, hay2, b"a\0b", false);
    assert_eq!(oracle(0, hay2, b"a\0b", false).unwrap().len(), 2);
}

#[test]
fn fold_does_not_touch_umlaut_or_punctuation() {
    // "ÄäÄ" 的 UTF-8 是 C3 84 C3 A4 C3 84。中间那个 ä 是同一字节序列，要命中；
    // 两头的 Ä 不能靠 fold 变成 ä。
    let hay = "ÄäÄ".as_bytes();
    assert_agree("umlaut", 0, hay, "ä".as_bytes(), true);
    assert_eq!(
        oracle(0, hay, "ä".as_bytes(), true).unwrap(),
        vec![ByteSpan::new(2, 4)]
    );
    assert_agree("umlaut-same", 0, hay, "Ä".as_bytes(), true);
    let same = oracle(0, hay, "Ä".as_bytes(), true).unwrap();
    assert_eq!(same, vec![ByteSpan::new(0, 2), ByteSpan::new(4, 6)]);
    assert_agree("umlaut-only", 0, "Ä".as_bytes(), "ä".as_bytes(), true);
    assert!(oracle(0, "Ä".as_bytes(), "ä".as_bytes(), true)
        .unwrap()
        .is_empty());

    // 0x84 | 0x20 == 0xA4，裸 OR 会误命中。这里必须不命中。
    assert_agree("raw-84", 0, &[0x84], &[0xA4], true);
    assert!(oracle(0, &[0x84], &[0xA4], true).unwrap().is_empty());
    assert_agree("brackets", 0, b"[{", b"[", true);
    assert_eq!(oracle(0, b"[{", b"{", true).unwrap().len(), 1);
    assert_agree("at-backtick", 0, &[b'@', 0x60], &[b'@'], true);
    assert_eq!(oracle(0, &[b'@', 0x60], &[0x60], true).unwrap().len(), 1);
    // '_' (0x5F) | 0x20 == DEL (0x7F)
    assert_agree("us-del", 0, &[0x5F, 0x7F], &[0x7F], true);
    assert_eq!(oracle(0, &[0x5F], &[0x7F], true).unwrap().len(), 0);

    assert_agree("ascii-letter", 3, b"AbC", b"abc", true);
    assert_eq!(
        oracle(3, b"AbC", b"abc", true).unwrap(),
        vec![ByteSpan::new(3, 6)]
    );
    assert!(oracle(3, b"AbC", b"abc", false).unwrap().is_empty());
}

#[test]
fn overlap_dense_aa_and_longer_than_16() {
    let hay = vec![b'a'; 4096];
    assert_agree("dense-aa", 0, &hay, b"aa", false);
    assert_eq!(oracle(0, &hay, b"aa", false).unwrap().len(), 4095);
    assert_agree("dense-aa-fold", 8, &hay, b"AA", true);
    assert_eq!(oracle(8, &hay, b"AA", true).unwrap().len(), 4095);

    for n in 1..=18 {
        for extra in 0..=36 {
            let hay_len = n + extra;
            let hay = vec![b'a'; hay_len];
            let needle = vec![b'a'; n];
            assert_agree(&format!("solid-{n}-{hay_len}"), 0, &hay, &needle, false);
            assert_eq!(
                oracle(0, &hay, &needle, false).unwrap().len(),
                extra + 1
            );
        }
    }

    for n in [1usize, 2, 3, 7, 15, 16, 17, 18, 24] {
        for hay_len in n..=n + 40 {
            let needle = vec![b'q'; n];
            let mut hay = vec![b'z'; hay_len];
            for at in 0..=hay_len - n {
                hay.fill(b'z');
                hay[at..at + n].copy_from_slice(&needle);
                assert_agree(&format!("plant-{n}-{hay_len}-{at}"), 100, &hay, &needle, false);
                let hits = oracle(100, &hay, &needle, false).unwrap();
                assert_eq!(hits, vec![ByteSpan::new(100 + at as u64, 100 + (at + n) as u64)]);
            }
        }
    }
}

#[test]
fn prefix16_tail_must_match() {
    let mut needle = vec![b'a'; 17];
    needle[16] = b'b';
    let mut hay = vec![b'a'; 48];
    // 下标 0 的前 16 字节相同，第 17 字节不是 b。
    hay[20..37].copy_from_slice(&needle);
    assert_agree("prefix-tail", 0, &hay, &needle, false);
    let hits = oracle(0, &hay, &needle, false).unwrap();
    assert_eq!(hits, vec![ByteSpan::new(20, 37)]);
}

#[test]
fn absolute_offset_past_4gib() {
    let base = 5 * 1024 * 1024 * 1024;
    assert!(base > u32::MAX as u64);
    assert_agree("over-4g", base, b"xyzxyz", b"xyz", false);
    let hits = oracle(base, b"xyzxyz", b"xyz", false).unwrap();
    assert_eq!(
        hits,
        vec![
            ByteSpan::new(base, base + 3),
            ByteSpan::new(base + 3, base + 6)
        ]
    );
    let base2 = u64::MAX - 8;
    assert_agree("near-u64", base2, b"abcd", b"bc", false);
    let hits = oracle(base2, b"abcd", b"bc", false).unwrap();
    assert_eq!(hits, vec![ByteSpan::new(base2 + 1, base2 + 3)]);
    assert!(hits[0].start > u32::MAX as u64);
}

#[test]
fn random_bytes_including_nul_and_fold() {
    let mut rng = XorShift64::new(SEED_DIFF);
    for i in 0..400 {
        let hay_len = rng.gen(240) as usize;
        let n = rng.gen(36) as usize;
        let mut hay = vec![0u8; hay_len];
        for b in &mut hay {
            *b = rng.gen(256) as u8;
        }
        let mut needle = vec![0u8; n];
        for b in &mut needle {
            *b = rng.gen(256) as u8;
        }
        let fold = rng.gen(2) == 1;
        let base = if rng.gen(3) == 0 {
            5 * 1024 * 1024 * 1024 + u64::from(rng.gen(1000))
        } else {
            u64::from(rng.gen(50))
        };
        assert_agree(&format!("rand-{i}"), base, &hay, &needle, fold);
    }
}

#[test]
fn sparse_8mib_with_nul_and_unaligned_start() {
    const LEN: usize = 8 * 1024 * 1024;
    let mut buf = vec![b'b'; LEN + 32];
    let shift = (1 + 16 - (buf.as_ptr() as usize % 16)) % 16;
    let hay = &mut buf[shift..shift + LEN];
    assert_ne!(hay.as_ptr() as usize % 16, 0);
    hay[0] = 0;
    let mut i = 3usize;
    while i < hay.len() {
        hay[i] = 0;
        i += 4096;
    }
    let needle = b"xyz";
    let phrase = b"xyz xyz";
    for &at in &[10usize, 80, 4_000_000, LEN - 4] {
        hay[at..at + needle.len()].copy_from_slice(needle);
    }
    // 短语含 0x20，落在 NUL 之后。
    hay[4097..4097 + phrase.len()].copy_from_slice(phrase);
    let base = 5 * 1024 * 1024 * 1024;
    assert_agree("8mib-word", base, hay, needle, false);
    let hits = oracle(base, hay, needle, false).unwrap();
    assert!(hits.len() >= 4, "planted word hits {}", hits.len());
    assert!(hits.iter().all(|h| h.start > u32::MAX as u64));
    assert_agree("8mib-phrase", base, hay, phrase, false);
    let phrase_hits = oracle(base, hay, phrase, false).unwrap();
    assert_eq!(phrase_hits.len(), 1);
    assert!(phrase.contains(&b' '));
    // fold 多认一处大写，且不认 Ä。
    hay[200..203].copy_from_slice(b"XYZ");
    assert_agree("8mib-fold", base, hay, needle, true);
    let fold_hits = oracle(base, hay, needle, true).unwrap();
    assert!(fold_hits.len() > hits.len());
    let umlaut = "Ä".as_bytes();
    let at = 500_000usize;
    hay[at..at + umlaut.len()].copy_from_slice(umlaut);
    assert!(oracle(0, hay, "ä".as_bytes(), true).unwrap().is_empty());
    assert_agree("8mib-umlaut", 0, hay, "ä".as_bytes(), true);
}

#[test]
fn appends_rather_than_replacing() {
    let mut out = vec![ByteSpan::new(1, 2)];
    find_memmem(0, b"aaaa", b"aa", false, &mut out).unwrap();
    assert_eq!(out[0], ByteSpan::new(1, 2));
    assert_eq!(out.len(), 4);
}
