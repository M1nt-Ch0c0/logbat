//! 两份广播位置都必须和主线切行一致。期望来自 `scan_cases` 和 `scan_scalar`，
//! 不从被测函数互相生成后再当作唯一标准。

use logbat_scan::{scan_avx2, scan_scalar};
use logbat_scan_hoist::{scan_broadcast_hoisted, scan_broadcast_inside};
use logbat_types::{
    append_threadtime, scan_cases, ByteOffset, LineSpan, Newline, ScanState, XorShift64, SEED_DIFF,
};

type Scan = fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState;

fn candidates() -> [(&'static str, Scan); 2] {
    [
        ("inside", scan_broadcast_inside),
        ("hoisted", scan_broadcast_hoisted),
    ]
}

fn run(
    f: Scan,
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
) -> (Vec<LineSpan>, ScanState) {
    let mut out = Vec::new();
    let st = f(base, buf, state, eof, &mut out);
    (out, st)
}

fn assert_same(tag: &str, base: ByteOffset, buf: &[u8], state: ScanState, eof: bool) {
    let (expect, st) = run(scan_scalar, base, buf, state, eof);
    let (main, st_main) = run(scan_avx2, base, buf, state, eof);
    assert_eq!(main, expect, "{tag} mainline spans");
    assert_eq!(st_main, st, "{tag} mainline state");
    for (name, f) in candidates() {
        let mut out = vec![LineSpan::new(9, 9, 0)];
        let got = f(base, buf, state, eof, &mut out);
        assert_eq!(out[0], LineSpan::new(9, 9, 0), "{tag} {name} clobbered out");
        assert_eq!(&out[1..], expect.as_slice(), "{tag} {name} eof={eof}");
        assert_eq!(got, st, "{tag} {name} state eof={eof}");
        let empties_expect = expect.iter().filter(|l| l.content.is_empty()).count();
        let empties_got = out[1..].iter().filter(|l| l.content.is_empty()).count();
        assert_eq!(empties_got, empties_expect, "{tag} {name} dropped empty lines");
    }
}

fn assert_chunked(tag: &str, base: ByteOffset, buf: &[u8], chunk: usize) {
    let (expect, st) = run(scan_scalar, base, buf, ScanState::default(), true);
    for (name, f) in candidates() {
        let mut out = Vec::new();
        let mut state = ScanState::default();
        let mut off = 0usize;
        while off < buf.len() {
            let n = (buf.len() - off).min(chunk);
            let eof = off + n == buf.len();
            state = f(base + off as u64, &buf[off..off + n], state, eof, &mut out);
            off += n;
        }
        assert_eq!(out.as_slice(), expect.as_slice(), "{tag} {name}");
        assert_eq!(state, st, "{tag} {name} state");
        let empties_expect = expect.iter().filter(|l| l.content.is_empty()).count();
        let empties_got = out.iter().filter(|l| l.content.is_empty()).count();
        assert_eq!(empties_got, empties_expect, "{tag} {name} dropped empty lines");
    }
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
        assert_same(case.name, case.base, case.buf, case.state_in, case.eof);
        for (name, f) in candidates() {
            let (out, st) = run(f, case.base, case.buf, case.state_in, case.eof);
            assert_eq!(out.as_slice(), case.expect, "{} {name}", case.name);
            assert_eq!(st, case.state_out, "{} {name} state", case.name);
        }
    }
}

#[test]
fn empty_lines_are_not_skipped() {
    assert_same("4096 lf", 0, &vec![b'\n'; 4096], ScanState::default(), true);
    assert_same("4096 lf open", 0, &vec![b'\n'; 4096], ScanState::default(), false);
    let crlf = b"\r\n".repeat(2048);
    assert_same("2048 crlf", 0, &crlf, ScanState::default(), true);
    assert_same("cr cr lf", 0, b"\r\r\n", ScanState::default(), true);
    assert_same("lf cr lf", 0, b"\n\r\n", ScanState::default(), false);
    let (lines, _) = run(scan_scalar, 0, &vec![b'\n'; 4096], ScanState::default(), true);
    assert_eq!(lines.len(), 4096);
    assert!(lines.iter().all(|l| l.content.is_empty() && l.terminator_len == 1));
}

#[test]
fn one_mib_fixed_seed_chunked_diff() {
    let mut threadtime = Vec::new();
    append_threadtime(&mut threadtime, 20_000, SEED_DIFF, 32, Newline::Mixed);
    assert!(
        threadtime.len() >= 1024 * 1024,
        "threadtime only {} bytes",
        threadtime.len()
    );
    threadtime.truncate(1024 * 1024);

    let mut raw = Vec::with_capacity(1024 * 1024);
    let mut g = XorShift64::new(SEED_DIFF);
    for _ in 0..(1024 * 1024) {
        raw.push(g.gen(256) as u8);
    }
    // 在 128 字节边界上强制放空行、CRLF 和裸 CR，避免随机碰巧绕开。
    for i in (0..raw.len()).step_by(128) {
        if i < raw.len() {
            raw[i] = b'\n';
        }
        if i + 1 < raw.len() {
            raw[i + 1] = b'\n';
        }
        if i + 126 < raw.len() {
            raw[i + 126] = b'\r';
        }
        if i + 127 < raw.len() {
            raw[i + 127] = b'\n';
        }
    }

    let gib = 5 * 1024 * 1024 * 1024;
    for (name, buf) in [("threadtime", threadtime.as_slice()), ("raw", raw.as_slice())] {
        assert_eq!(buf.len(), 1024 * 1024);
        assert_same(&format!("{name} full"), 0, buf, ScanState::default(), true);
        assert_same(&format!("{name} open"), 0, buf, ScanState::default(), false);
        assert_same(&format!("{name} 4gib"), gib, buf, ScanState::default(), true);
        for chunk in [1usize, 3, 31, 32, 33, 127, 128, 129, 4096, 65536] {
            let limit = if chunk == 1 { 64 * 1024 } else { buf.len() };
            assert_chunked(&format!("{name} chunk {chunk}"), gib + 7, &buf[..limit], chunk);
        }
    }

    // 指针不对齐。主线先标量补到 32 字节边界，两份都要走这条。
    for off in [1usize, 3, 15, 31] {
        let mut padded = vec![0u8; off + raw.len()];
        padded[off..].copy_from_slice(&raw);
        let view = &padded[off..];
        assert_ne!(view.as_ptr() as usize & 31, 0, "off {off} still aligned");
        assert_same(&format!("unaligned {off}"), 64, view, ScanState::default(), true);
        assert_chunked(&format!("unaligned {off} chunk 100"), 64, view, 100);
    }
}
