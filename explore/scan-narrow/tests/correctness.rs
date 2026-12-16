//! `scan_narrow` 必须和 `docs/kernel.md` 第 4 节、`scan_scalar` 逐行一致。
//! 期望来自 `scan_cases` 和 `scan_scalar`，不从 `scan_narrow` 自己生成。

use logbat_scan::scan_scalar;
use logbat_scan_narrow::{scan_narrow, scan_wide};
use logbat_types::{
    append_threadtime, scan_cases, ByteOffset, LineSpan, Newline, ScanFn, ScanState, XorShift64,
    SEED_DIFF,
};

fn as_scan(f: ScanFn) -> ScanFn {
    f
}

fn run(
    f: ScanFn,
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
) -> (Vec<LineSpan>, ScanState) {
    let mut out = Vec::new();
    let st = f(base, buf, state, eof, &mut out);
    (out, st)
}

fn assert_matches_scalar(tag: &str, f: ScanFn, base: ByteOffset, buf: &[u8], state: ScanState, eof: bool) {
    let (expect, st) = run(scan_scalar, base, buf, state, eof);
    let mut out = vec![LineSpan::new(9, 9, 0)];
    let got = f(base, buf, state, eof, &mut out);
    assert_eq!(out[0], LineSpan::new(9, 9, 0), "{tag} clobbered existing out");
    assert_eq!(&out[1..], expect.as_slice(), "{tag} eof={eof}");
    assert_eq!(got, st, "{tag} state eof={eof}");
    let empties_expect = expect.iter().filter(|l| l.content.is_empty()).count();
    let empties_got = out[1..].iter().filter(|l| l.content.is_empty()).count();
    assert_eq!(empties_got, empties_expect, "{tag} dropped empty lines");
}

fn assert_both(tag: &str, base: ByteOffset, buf: &[u8], state: ScanState, eof: bool) {
    assert_matches_scalar(&format!("{tag} wide"), scan_wide, base, buf, state, eof);
    assert_matches_scalar(&format!("{tag} narrow"), scan_narrow, base, buf, state, eof);
}

fn assert_chunked(tag: &str, f: ScanFn, base: ByteOffset, buf: &[u8], chunk: usize) {
    let (expect, st) = run(scan_scalar, base, buf, ScanState::default(), true);
    let mut out = Vec::new();
    let mut state = ScanState::default();
    let mut off = 0usize;
    while off < buf.len() {
        let n = (buf.len() - off).min(chunk);
        let eof = off + n == buf.len();
        state = f(base + off as u64, &buf[off..off + n], state, eof, &mut out);
        off += n;
    }
    assert_eq!(out.len(), expect.len(), "{tag} line count");
    for (i, (got, exp)) in out.iter().zip(expect.iter()).enumerate() {
        assert_eq!(got, exp, "{tag} line {i}");
    }
    assert_eq!(state, st, "{tag} state");
    let empties_expect = expect.iter().filter(|l| l.content.is_empty()).count();
    let empties_got = out.iter().filter(|l| l.content.is_empty()).count();
    assert_eq!(empties_got, empties_expect, "{tag} dropped empty lines");
}

fn assert_chunked_both(tag: &str, base: ByteOffset, buf: &[u8], chunk: usize) {
    assert_chunked(&format!("{tag} wide"), scan_wide, base, buf, chunk);
    assert_chunked(&format!("{tag} narrow"), scan_narrow, base, buf, chunk);
}

#[test]
fn signatures_are_scan_fn() {
    let _ = as_scan(scan_wide);
    let _ = as_scan(scan_narrow);
}

#[test]
fn avx2_is_present() {
    assert!(
        std::arch::is_x86_feature_detected!("avx2"),
        "本机应有 AVX2，否则测到的是标量回退"
    );
}

#[test]
fn normative_scan_cases() {
    for case in scan_cases() {
        assert_both(case.name, case.base, case.buf, case.state_in, case.eof);
        for (name, f) in [("wide", scan_wide as ScanFn), ("narrow", scan_narrow as ScanFn)] {
            let (out, st) = run(f, case.base, case.buf, case.state_in, case.eof);
            assert_eq!(out.as_slice(), case.expect, "{} {name}", case.name);
            assert_eq!(st, case.state_out, "{} {name} state", case.name);
        }
    }
}

#[test]
fn empty_lines_are_not_skipped() {
    assert_both("4096 lf", 0, &vec![b'\n'; 4096], ScanState::default(), true);
    assert_both("4096 lf open", 0, &vec![b'\n'; 4096], ScanState::default(), false);
    let crlf = b"\r\n".repeat(2048);
    assert_both("2048 crlf", 0, &crlf, ScanState::default(), true);
    assert_both("cr cr lf", 0, b"\r\r\n", ScanState::default(), true);
    assert_both("lf cr lf", 0, b"\n\r\n", ScanState::default(), false);
    let (lines, _) = run(scan_narrow, 0, &vec![b'\n'; 4096], ScanState::default(), true);
    assert_eq!(lines.len(), 4096);
    assert!(lines.iter().all(|l| l.content.is_empty() && l.terminator_len == 1));
}

#[test]
fn one_mib_seed_diff_chunked() {
    let mut threadtime = Vec::new();
    append_threadtime(&mut threadtime, 20_000, SEED_DIFF, 0, Newline::Mixed);
    assert!(
        threadtime.len() >= 1024 * 1024,
        "threadtime only {} bytes",
        threadtime.len()
    );
    threadtime.truncate(1024 * 1024);
    assert_eq!(threadtime.len(), 1024 * 1024);

    let gib = 5 * 1024 * 1024 * 1024;
    assert_both("1mib full", 0, &threadtime, ScanState::default(), true);
    assert_both("1mib open", 0, &threadtime, ScanState::default(), false);
    assert_both("1mib 4gib", gib, &threadtime, ScanState::default(), true);
    for chunk in [1usize, 64, 4096] {
        assert_chunked_both(&format!("1mib chunk {chunk}"), 0, &threadtime, chunk);
        assert_chunked_both(&format!("1mib chunk {chunk} 4gib"), gib + 3, &threadtime, chunk);
    }
}

fn mixed_bytes(len: usize) -> Vec<u8> {
    let mut g = XorShift64::new(SEED_DIFF);
    let mut v = Vec::with_capacity(len + 64);
    while v.len() < len {
        match g.gen(6) {
            0 => v.push(b'\n'),
            1 => v.extend_from_slice(b"\r\n"),
            2 => v.push(b'\r'),
            3 => {
                v.push(b'\n');
                v.push(b'\n');
            }
            _ => {
                let n = 1 + g.gen(48) as usize;
                for _ in 0..n {
                    v.push(b'A' + g.gen(26) as u8);
                }
                if g.gen(3) == 0 {
                    v.push(b'\r');
                }
                v.push(if g.gen(4) == 0 { b'\r' } else { b'\n' });
                if g.gen(4) != 0 {
                    v.push(b'\n');
                }
            }
        }
    }
    v.truncate(len);
    v
}

#[test]
fn lengths_32n_plus_r() {
    let data = mixed_bytes(32 * 1024 + 64);
    let gib = 5 * 1024 * 1024 * 1024;
    for n in [0usize, 1, 2, 3, 4, 5, 31, 32, 33, 127, 128, 129, 1024] {
        for r in 0..32usize {
            let len = 32 * n + r;
            if len > data.len() {
                continue;
            }
            let buf = &data[..len];
            for eof in [false, true] {
                assert_both(&format!("len {len} eof {eof}"), 0, buf, ScanState::default(), eof);
                assert_both(
                    &format!("len {len} eof {eof} 4gib"),
                    gib + 11,
                    buf,
                    ScanState::default(),
                    eof,
                );
            }
        }
    }
}

#[test]
fn start_offsets_0_to_31() {
    let len = 4096usize;
    let data = mixed_bytes(len + 64);
    let mut raw = vec![0u8; len + 96];
    let align_pad = (32 - (raw.as_ptr() as usize & 31)) & 31;
    let gib = 5 * 1024 * 1024 * 1024;
    for off in 0..32usize {
        let start = align_pad + off;
        raw[start..start + len].copy_from_slice(&data[..len]);
        let view = &raw[start..start + len];
        assert_eq!(
            view.as_ptr() as usize & 31,
            off & 31,
            "off {off} alignment"
        );
        let base = off as u64;
        assert_both(&format!("align {off}"), base, view, ScanState::default(), true);
        assert_both(
            &format!("align {off} open"),
            base,
            view,
            ScanState::default(),
            false,
        );
        assert_both(
            &format!("align {off} 4gib"),
            gib + off as u64,
            view,
            ScanState::default(),
            true,
        );
        // 块尾 CR 跨到下一块的 LF。起点本身也不对齐。
        assert_chunked_both(&format!("align {off} chunk 64"), gib + off as u64, view, 64);
        assert_chunked_both(&format!("align {off} chunk 1"), base, &view[..128], 1);
    }
}
