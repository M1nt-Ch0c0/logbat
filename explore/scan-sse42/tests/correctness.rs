//! 独立 oracle。不要调用 `scan_scalar` 来生成期望。

use logbat_types::{scan_cases, ByteOffset, LineSpan, ScanState, XorShift64, SEED_DIFF};
use logbat_scan_sse42::{scan_avx2_intrin, scan_scalar, scan_sse42};

type Scan = fn(ByteOffset, &[u8], ScanState, bool, &mut Vec<LineSpan>) -> ScanState;

fn candidates() -> [(&'static str, Scan); 3] {
    [
        ("scalar", scan_scalar),
        ("sse42", scan_sse42),
        ("avx2", scan_avx2_intrin),
    ]
}

/// 手写规则：只在 LF 断行；LF 前一个字节是 CR（含上一块）则终结符为 2；裸 CR 是内容。
fn oracle(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
) -> (Vec<LineSpan>, ScanState) {
    let mut out = Vec::new();
    let mut line_start = state.partial_start.unwrap_or(base);
    let mut carry = state.prev_was_cr;
    for (i, &b) in buf.iter().enumerate() {
        let at = base + i as u64;
        if b == b'\n' {
            let end = if carry { at - 1 } else { at };
            let term = if carry { 2 } else { 1 };
            out.push(LineSpan::new(line_start, end, term));
            line_start = at + 1;
            carry = false;
        } else if b == b'\r' {
            carry = true;
        } else {
            carry = false;
        }
    }
    let end = base + buf.len() as u64;
    let open = line_start < end || (buf.is_empty() && state.partial_start.is_some());
    if eof {
        if open {
            out.push(LineSpan::new(line_start, end, 0));
        }
        (out, ScanState::default())
    } else if open {
        (out, ScanState::new(Some(line_start), carry))
    } else {
        (out, ScanState::default())
    }
}

fn check(tag: &str, base: ByteOffset, buf: &[u8], state: ScanState, eof: bool) {
    let (expect, st) = oracle(base, buf, state, eof);
    for (name, f) in candidates() {
        let mut out = vec![LineSpan::new(9, 9, 0)];
        let got = f(base, buf, state, eof, &mut out);
        assert_eq!(out[0], LineSpan::new(9, 9, 0), "{tag} {name} clobbered out");
        assert_eq!(out[1..], expect, "{tag} {name} eof={eof}");
        assert_eq!(got, st, "{tag} {name} state eof={eof}");
    }
}

#[test]
fn normative_scan_cases() {
    for case in scan_cases() {
        let (expect, st_oracle) = oracle(case.base, case.buf, case.state_in, case.eof);
        assert_eq!(expect.as_slice(), case.expect, "oracle {}", case.name);
        assert_eq!(st_oracle, case.state_out, "oracle {} state", case.name);
        for (name, f) in candidates() {
            let mut out = Vec::new();
            let st = f(case.base, case.buf, case.state_in, case.eof, &mut out);
            assert_eq!(out.as_slice(), case.expect, "{} {}", case.name, name);
            assert_eq!(st, case.state_out, "{} {} state", case.name, name);
        }
    }
}

#[test]
fn packed_empty_lines_are_not_skipped() {
    check("64 lf", 0, &vec![b'\n'; 64], ScanState::default(), true);
    check("32 lf", 0, &vec![b'\n'; 32], ScanState::default(), false);
    let crlf = b"\r\n".repeat(40);
    check("40 crlf", 0, &crlf, ScanState::default(), true);
    check("cr cr lf", 0, b"\r\r\n", ScanState::default(), true);
    check("lf cr lf", 0, b"\n\r\n", ScanState::default(), false);
}

#[test]
fn interior_nul_does_not_end_the_buffer() {
    let mut buf = vec![0u8; 100];
    buf.extend_from_slice(b"\r\n");
    buf.extend_from_slice(&[0u8; 17]);
    buf.push(b'\n');
    check("nul then crlf", 0, &buf, ScanState::default(), true);
    check("nul then crlf open", 10, &buf, ScanState::default(), false);
    let mut mixed = b"ab\x00\x00cd\r".to_vec();
    mixed.extend_from_slice(&[0u8; 20]);
    mixed.extend_from_slice(b"\nxyz\x00\n");
    check("nul around crlf split window", 0, &mixed, ScanState::default(), true);
}

#[test]
fn widths_16n_plus_r_and_edges() {
    let mut lens = vec![0usize, 1, 2, 3, 15, 16, 17, 31, 32, 33, 47, 48, 49, 63, 64, 65, 127, 128, 129];
    for n in 0..12 {
        for r in [0usize, 1, 2, 7, 15] {
            lens.push(16 * n + r);
        }
    }
    lens.sort_unstable();
    lens.dedup();
    for len in lens {
        let buf = pattern(len);
        for eof in [false, true] {
            check(&format!("pat {len}"), 0, &buf, ScanState::default(), eof);
            let base = (5u64 << 30) + (len as u64 % 32);
            check(&format!("pat4g {len}"), base, &buf, ScanState::default(), eof);
        }
        if !buf.is_empty() {
            check(
                &format!("carry {len}"),
                8,
                &buf,
                ScanState::new(Some(1), true),
                true,
            );
        }
        let splits: Vec<usize> = if len <= 96 {
            (0..=len).collect()
        } else {
            [0, 1, 15, 16, 17, 31, 32, 33, len / 2, len.saturating_sub(1), len]
                .into_iter()
                .filter(|s| *s <= len)
                .collect()
        };
        for at in splits {
            check_split(&format!("split {len} @{at}"), 100, &buf, at);
        }
    }
}

#[test]
fn unaligned_prefix() {
    for off in [1usize, 3, 7, 15, 17, 31] {
        let mut raw = vec![0u8; off + 200];
        let body = pattern(180);
        raw[off..off + body.len()].copy_from_slice(&body);
        let ptr = raw[off..].as_ptr() as usize;
        assert_ne!(ptr % 16, 0, "off {off} still aligned");
        check(&format!("unaligned {off}"), 64, &raw[off..off + body.len()], ScanState::default(), true);
        check(&format!("unaligned {off} open"), 64, &raw[off..off + body.len()], ScanState::default(), false);
    }
}

#[test]
fn random_1mib_against_oracle_and_chunks() {
    let mut g = XorShift64::new(SEED_DIFF);
    let mut buf = vec![0u8; 1024 * 1024];
    for b in &mut buf {
        *b = g.gen(256) as u8;
    }
    // 窗边界上强制放 CR/LF/NUL，防止随机碰巧避开。
    for i in (0..buf.len()).step_by(16) {
        if i + 15 < buf.len() {
            buf[i + 15] = b'\r';
        }
        if i + 16 < buf.len() {
            buf[i + 16] = b'\n';
        }
        if i + 3 < buf.len() {
            buf[i + 3] = 0;
        }
    }
    check("1mib", 0, &buf, ScanState::default(), true);
    check("1mib open", 0, &buf, ScanState::default(), false);
    let gib = 5 * 1024 * 1024 * 1024;
    check("1mib over 4gib", gib, &buf, ScanState::default(), true);
    for chunk in [1usize, 3, 7, 15, 16, 17, 31, 32, 33, 63, 64, 100, 4096, 65536] {
        let limit = if chunk == 1 { 64 * 1024 } else { buf.len() };
        check_chunks(&format!("1mib chunk {chunk}"), gib + 7, &buf[..limit], chunk);
    }
}

fn check_split(tag: &str, base: ByteOffset, buf: &[u8], at: usize) {
    let (e1, s1) = oracle(base, &buf[..at], ScanState::default(), false);
    let (e2, s2) = oracle(base + at as u64, &buf[at..], s1, true);
    let (all, st) = oracle(base, buf, ScanState::default(), true);
    let mut merged = e1.clone();
    merged.extend_from_slice(&e2);
    assert_eq!(merged, all, "{tag} oracle chunks");
    assert_eq!(s2, st, "{tag} oracle final state");
    for (name, f) in candidates() {
        let mut out = Vec::new();
        let g1 = f(base, &buf[..at], ScanState::default(), false, &mut out);
        assert_eq!(out.as_slice(), e1.as_slice(), "{tag} {name} first");
        assert_eq!(g1, s1, "{tag} {name} first state");
        let g2 = f(base + at as u64, &buf[at..], g1, true, &mut out);
        assert_eq!(out.as_slice(), all.as_slice(), "{tag} {name} both");
        assert_eq!(g2, st, "{tag} {name} final");
    }
}

fn check_chunks(tag: &str, base: ByteOffset, buf: &[u8], chunk: usize) {
    let (expect, st) = oracle(base, buf, ScanState::default(), true);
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
    }
}

fn pattern(len: usize) -> Vec<u8> {
    let mut b = vec![b'a'; len];
    for i in 0..len {
        match i % 17 {
            0 => b[i] = 0,
            1 => b[i] = b'\r',
            2 => b[i] = b'\n',
            3 => b[i] = b'\r',
            4 => b[i] = b'\r',
            _ => {}
        }
    }
    for edge in [15usize, 16, 17, 31, 32, 33, 47, 48, 63, 64] {
        if edge < len {
            b[edge] = if edge % 2 == 0 { b'\n' } else { b'\r' };
        }
    }
    b
}
