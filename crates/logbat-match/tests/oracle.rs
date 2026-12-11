//! 独立 oracle。期望由这里的双层循环产生，不调用 `find_baseline`。

use logbat_match::{find_baseline, find_chosen, find_memmem, find_specialized, LiteralMatcher};
use logbat_types::{
    match_cases, ByteOffset, ByteSpan, Error, FindFn, XorShift64, SEED_DIFF,
};

const FNS: &[(&str, FindFn)] = &[
    ("baseline", find_baseline),
    ("memmem", find_memmem),
    ("specialized", find_specialized),
    ("chosen", find_chosen),
];

fn oracle(
    base: ByteOffset,
    hay: &[u8],
    needle: &[u8],
    fold: bool,
) -> Result<Vec<ByteSpan>, Error> {
    if needle.is_empty() {
        return Err(Error::EmptyNeedle);
    }
    let mut out = Vec::new();
    let n = needle.len();
    if hay.len() < n {
        return Ok(out);
    }
    for i in 0..=hay.len() - n {
        let mut ok = true;
        for j in 0..n {
            let a = hay[i + j];
            let b = needle[j];
            let eq = if fold {
                a.to_ascii_lowercase() == b.to_ascii_lowercase()
            } else {
                a == b
            };
            if !eq {
                ok = false;
                break;
            }
        }
        if ok {
            let s = base + i as u64;
            out.push(ByteSpan::new(s, s + n as u64));
        }
    }
    Ok(out)
}

fn assert_same(ctx: &str, base: ByteOffset, hay: &[u8], needle: &[u8], fold: bool) {
    let expect = oracle(base, hay, needle, fold).unwrap_or_else(|e| panic!("{ctx}: oracle {e}"));
    assert_eq!(LiteralMatcher::new(needle, fold).unwrap().is_match(hay), !expect.is_empty(), "{ctx}");
    for (name, f) in FNS {
        let mut got = Vec::new();
        let res = f(base, hay, needle, fold, &mut got);
        assert_eq!(res, Ok(()), "{ctx} {name}");
        if got != expect {
            let n = got.len().min(expect.len());
            for i in 0..n {
                if got[i] != expect[i] {
                    panic!(
                        "{ctx} {name}: at {i} got {:?} expect {:?} (lens {} vs {})",
                        got[i],
                        expect[i],
                        got.len(),
                        expect.len()
                    );
                }
            }
            panic!(
                "{ctx} {name}: lens {} vs {}",
                got.len(),
                expect.len()
            );
        }
    }
}

fn fill(len: usize, stream: u64) -> Vec<u8> {
    let mut rng = XorShift64::new(SEED_DIFF ^ stream.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut v = vec![0u8; len];
    let mut i = 0;
    while i < v.len() {
        let bytes = rng.next_u64().to_le_bytes();
        let n = (v.len() - i).min(8);
        v[i..i + n].copy_from_slice(&bytes[..n]);
        i += n;
    }
    v
}

#[test]
fn normative_cases_match_oracle_and_each_other() {
    for case in match_cases() {
        if case.empty_needle {
            for (name, f) in FNS {
                let mut out = vec![ByteSpan::new(7, 9)];
                let err = f(case.base, case.hay, case.needle, case.ascii_case_fold, &mut out);
                assert_eq!(err, Err(Error::EmptyNeedle), "{} {name}", case.name);
                assert_eq!(out, vec![ByteSpan::new(7, 9)], "{} {name}", case.name);
            }
            continue;
        }
        let expect = oracle(case.base, case.hay, case.needle, case.ascii_case_fold).unwrap();
        assert_eq!(expect, case.hits, "{}", case.name);
        assert_same(
            case.name,
            case.base,
            case.hay,
            case.needle,
            case.ascii_case_fold,
        );
    }
}

#[test]
fn fold_does_not_touch_non_letters_or_high_bytes() {
    // '@' 与 '`'、'[' 与 '{' 相差 0x20，但不是字母。
    let pairs: &[(&[u8], &[u8], bool)] = &[
        (b"@", b"`", false),
        (b"[", b"{", false),
        (b"A@B", b"a`b", false),
        (b"A@B", b"a@b", true),
        (&[0xC4], &[0xE4], false),
        (&[0x80], &[0x80 | 0x20], false),
        (&[0xFF], &[0xDF], false),
        ("Ä".as_bytes(), "ä".as_bytes(), false),
        (b"A", b"a", true),
        (b"Z", b"z", true),
        (b"a", b"A", true),
    ];
    for (hay, needle, hit) in pairs {
        for fold in [false, true] {
            let expect_hit = fold && *hit;
            let got = oracle(0, hay, needle, fold).unwrap();
            assert_eq!(got.len() == 1, expect_hit, "{hay:?} {needle:?} fold={fold}");
            assert_same("non-letter", 0, hay, needle, fold);
        }
    }
}

#[test]
fn overlaps_phrases_and_absolute_base() {
    let base = 5 * 1024 * 1024 * 1024;
    let cases: &[(&str, u64, &[u8], &[u8], bool)] = &[
        ("aa", 0, b"aaaa", b"aa", false),
        ("aaa", 0, b"aaaaaa", b"aaa", false),
        ("abab", 0, b"abababab", b"abab", false),
        ("abcab", 0, b"abcabcab", b"abcab", false),
        ("phrase-overlap", 0, b"a a a", b"a a", false),
        ("unary-gap", 0, b"aabaa", b"aa", false),
        ("nul", 0, b"\0\0\0x\0\0", b"\0\0", false),
        ("over-4gib", base, b"xyzxyz", b"xyz", false),
        ("fold-run", 42, b"aAaAxaa", b"aa", true),
        ("fold-off-run", 42, b"aAaAxaa", b"aa", false),
        ("phrase-fold", base, b"xxFoo Bar yy", b"foo bar", true),
        ("longer", 0, b"ab", b"abcd", false),
        ("empty-hay", 0, b"", b"a", false),
        ("exact", 9, b"bar", b"bar", false),
        ("inside", 0, b"foobar", b"bar", false),
        ("space-ends", 3, b" a ", b" a", false),
        ("only-spaces", 0, b"   ", b"  ", false),
    ];
    for (name, base, hay, needle, fold) in cases {
        assert_same(name, *base, hay, needle, *fold);
    }
}

#[test]
fn appends_without_clearing() {
    let mut out = vec![ByteSpan::new(1, 1)];
    find_specialized(100, b"aaaa", b"aa", false, &mut out).unwrap();
    assert_eq!(
        out,
        vec![
            ByteSpan::new(1, 1),
            ByteSpan::new(100, 102),
            ByteSpan::new(101, 103),
            ByteSpan::new(102, 104),
        ]
    );
}

#[test]
fn tails_unaligned_and_seeded_diff() {
    // 长度 0..=64，覆盖 SIMD 尾部。
    let raw = fill(256, 1);
    for len in 0..=64 {
        let hay = &raw[..len];
        for needle in [b"a".as_slice(), b"aa", b"AbC", b"foo bar", b"0123456789abcdef"] {
            for fold in [false, true] {
                assert_same(&format!("tail-{len}"), 1000, hay, needle, fold);
            }
        }
    }

    // 未对齐切片：起点 0..63。
    let big = fill(4096 + 128, 2);
    for off in 0..64 {
        let hay = &big[off..off + 1024];
        assert!(hay.as_ptr() as usize % 64 == (big.as_ptr() as usize + off) % 64);
        for needle in [
            b"q".as_slice(),
            b"zx",
            b"Qzx",
            b"foo bar",
            b"0123456789abcdef",
            &[0xC4, 0xE4, 0x80, 0xFF],
        ] {
            for fold in [false, true] {
                assert_same(&format!("off-{off}"), 50, hay, needle, fold);
            }
        }
    }

    // 更大缓冲上的每一种 64 余数。
    let wide = fill(4096 + 64, 3);
    for rem in 0..64 {
        let hay = &wide[..4096 + rem];
        for (i, needle) in [b"a".as_slice(), b"aa", b"xyz", b"foo bar"].iter().enumerate() {
            for fold in [false, true] {
                assert_same(&format!("rem-{rem}-{i}"), 7, hay, needle, fold);
            }
        }
    }
}

#[test]
fn fixed_seed_classes_over_1mib() {
    let mut hay = fill((1 << 20) + 64, 4);
    // 混入高字节（fill 已经均匀覆盖 0x00..=0xFF，再钉几处）。
    for i in (0..hay.len()).step_by(997) {
        hay[i] = 0x80 + (i % 0x80) as u8;
    }
    hay[10..12].copy_from_slice("Ä".as_bytes());
    hay[20..22].copy_from_slice("ä".as_bytes());

    let short1 = [hay[100]];
    let short2 = [hay[200], hay[201]];
    let short3 = [hay[300], hay[301], hay[302]];
    let long16 = hay[400..416].to_vec();
    let long64 = hay[500..564].to_vec();
    let phrase = b"foo bar baz".to_vec();
    // 短语种进 hay，两边都要能找到。
    hay[8000..8000 + phrase.len()].copy_from_slice(&phrase);
    hay[16000..16000 + phrase.len()].copy_from_slice(b"Foo Bar Baz");

    let sparse_pat = b"SpArSe!!";
    let mut i = 0;
    while i + sparse_pat.len() <= hay.len() {
        hay[i..i + sparse_pat.len()].copy_from_slice(sparse_pat);
        i += 4096;
    }

    let needles: Vec<&[u8]> = vec![
        &short1,
        &short2,
        &short3,
        &long16,
        &long64,
        &phrase,
        sparse_pat,
        "Ä".as_bytes(),
        "ä".as_bytes(),
    ];
    for needle in needles {
        for fold in [false, true] {
            assert_same(
                &format!("mib-{}-{}", needle.len(), fold),
                0x1_0000_0100,
                &hay,
                needle,
                fold,
            );
        }
    }

    // Ä / ä 在折叠打开时也不匹配。
    let umlaut_hits = oracle(0, "Ä".as_bytes(), "ä".as_bytes(), true).unwrap();
    assert!(umlaut_hits.is_empty());
    assert_same("umlaut", 0, "Äxxä".as_bytes(), "ä".as_bytes(), true);
}

#[test]
fn dense_aa_over_1mib_both_folds() {
    let mut hay = vec![b'a'; (1 << 20) + 3];
    // 几乎全是 a，夹少量 0x80..=0xFF。
    for (k, pos) in [10usize, 100, 4095, 4096, 80_000, 1 << 20].into_iter().enumerate() {
        hay[pos] = 0x80 + (k as u8);
    }
    for fold in [false, true] {
        assert_same("dense-aa", 12345, &hay, b"aa", fold);
        assert_same("dense-a", 12345, &hay, b"a", fold);
        assert_same("dense-A", 12345, &hay, b"A", fold);
    }
}


#[test]
fn validates_absolute_end_before_reporting_hits() {
    for (name, find) in FNS {
        let mut hits = vec![ByteSpan::new(0, 1)];
        assert!(matches!(find(u64::MAX - 1, b"aa", b"a", false, &mut hits), Err(Error::OutOfRange { .. })), "{name}");
        assert_eq!(hits, [ByteSpan::new(0, 1)]);
        find(u64::MAX - 1, b"a", b"a", false, &mut hits).unwrap();
        assert_eq!(hits[1], ByteSpan::new(u64::MAX - 1, u64::MAX));
    }
}
