use logbat_types::{
    append_threadtime, ByteOffset, LineSpan, Newline, ScanFn, ScanState, XorShift64, SEED_DIFF,
};

use super::{
    scan_avx2, scan_avx512, scan_dispatch, scan_dispatch_detect_every_call, scan_memchr, scan_scalar,
};

fn all_fns() -> [(&'static str, ScanFn); 6] {
    [
        ("scalar", scan_scalar),
        ("memchr", scan_memchr),
        ("avx2", scan_avx2),
        ("avx512bw", scan_avx512),
        ("dispatch", scan_dispatch),
        ("detect-every-call", scan_dispatch_detect_every_call),
    ]
}

/// 独立 oracle：按 LF 切开，再回头看前一字节是不是 CR。不调用任何 `scan_*`。
fn oracle(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
) -> (Vec<LineSpan>, ScanState) {
    let mut out = Vec::new();
    let mut start = match state.partial_start {
        Some(s) => s,
        None => base,
    };
    let mut consumed = 0usize;
    while consumed < buf.len() {
        let Some(rel) = buf[consumed..].iter().position(|b| *b == b'\n') else {
            break;
        };
        let idx = consumed + rel;
        let abs = base + idx as u64;
        let prev_cr = if idx == 0 {
            state.prev_was_cr
        } else {
            buf[idx - 1] == b'\r'
        };
        if prev_cr {
            out.push(LineSpan::new(start, abs - 1, 2));
        } else {
            out.push(LineSpan::new(start, abs, 1));
        }
        start = abs + 1;
        consumed = idx + 1;
    }
    let end = base + buf.len() as u64;
    let st = if eof {
        if start != end {
            out.push(LineSpan::new(start, end, 0));
        }
        ScanState::default()
    } else if start == end {
        ScanState::default()
    } else {
        let prev_cr = if buf.is_empty() {
            state.prev_was_cr
        } else {
            buf[buf.len() - 1] == b'\r'
        };
        ScanState::new(Some(start), prev_cr)
    };
    (out, st)
}

fn assert_lines(name: &str, got: &[LineSpan], expect: &[LineSpan]) {
    if got == expect {
        return;
    }
    let n = got.len().min(expect.len());
    for i in 0..n {
        if got[i] != expect[i] {
            panic!(
                "{name} mismatch at #{i}: got {:?} expect {:?} (lens {} vs {})",
                got[i],
                expect[i],
                got.len(),
                expect.len()
            );
        }
    }
    panic!(
        "{name} length got {} expect {} (common prefix {n})",
        got.len(),
        expect.len()
    );
}

fn assert_scan(base: ByteOffset, buf: &[u8], state: ScanState, eof: bool) {
    let (expect, expect_st) = oracle(base, buf, state, eof);
    for (name, f) in all_fns() {
        let mut out = Vec::new();
        let got_st = f(base, buf, state, eof, &mut out);
        assert_lines(
            &format!("{name} base={base} len={} eof={eof} state={state:?}", buf.len()),
            &out,
            &expect,
        );
        assert_eq!(got_st, expect_st, "{name} state");
    }
}

fn scan_chunks(
    f: ScanFn,
    base: ByteOffset,
    buf: &[u8],
    chunks: &[usize],
    eof: bool,
) -> (Vec<LineSpan>, ScanState) {
    let mut out = Vec::new();
    let mut state = ScanState::default();
    let mut off = 0usize;
    for &sz in chunks {
        if off >= buf.len() {
            break;
        }
        let next = (off + sz).min(buf.len());
        let last = next == buf.len();
        state = f(
            base + off as u64,
            &buf[off..next],
            state,
            eof && last,
            &mut out,
        );
        off = next;
        if last {
            break;
        }
    }
    if off < buf.len() {
        state = f(base + off as u64, &buf[off..], state, eof, &mut out);
    }
    (out, state)
}

fn chunks_of(len: usize, size: usize) -> Vec<usize> {
    let mut v = Vec::new();
    let mut left = len;
    while left > 0 {
        let n = size.min(left);
        v.push(n);
        left -= n;
    }
    v
}

struct DiffInput {
    data: Vec<u8>,
    long_off: usize,
    long_len: usize,
}

fn diff_input() -> DiffInput {
    let mut data = Vec::new();
    append_threadtime(&mut data, 20_000, SEED_DIFF, 4, Newline::Mixed);
    data.extend_from_slice(b"\n\n\r\n\n");
    data.extend_from_slice(b"LONG\n");
    let long_off = data.len();
    let long_len = 1024 * 1024 + 64;
    data.extend(std::iter::repeat(b'Q').take(long_len));
    data.push(b'\n');
    data.extend_from_slice(b"tail-without-nl");
    assert!(data.len() >= 1024 * 1024);
    assert_ne!(*data.last().unwrap(), b'\n');
    assert!(data.windows(2).any(|w| w == b"\n\n"));
    assert!(!data[long_off..long_off + long_len].contains(&b'\n'));
    assert!(data[..long_off].ends_with(b"\n") || long_off == 0);
    assert_eq!(data[long_off + long_len], b'\n');
    DiffInput {
        data,
        long_off,
        long_len,
    }
}

#[test]
fn scan_cases_match_all_candidates_and_oracle() {
    for case in logbat_types::scan_cases() {
        let (oracle_lines, oracle_state) = oracle(case.base, case.buf, case.state_in, case.eof);
        assert_lines(
            &format!("oracle {}", case.name),
            &oracle_lines,
            case.expect,
        );
        assert_eq!(oracle_state, case.state_out, "oracle state {}", case.name);
        for (name, f) in all_fns() {
            let mut out = Vec::new();
            let st = f(case.base, case.buf, case.state_in, case.eof, &mut out);
            assert_lines(&format!("{name} {}", case.name), &out, case.expect);
            assert_eq!(st, case.state_out, "{name} state {}", case.name);
        }
    }
}

#[test]
fn short_inputs_and_carried_state() {
    let pats: &[&[u8]] = &[
        b"",
        b"a",
        b"\n",
        b"\r",
        b"\r\n",
        b"ab",
        b"a\n",
        b"\n\n",
        b"a\r",
        b"\r\r",
        b"abc",
        b"a\rb",
        b"\r\nb",
        b"\n\r\n",
        b"\r\n\r\n",
    ];
    for buf in pats {
        for eof in [false, true] {
            assert_scan(0, buf, ScanState::default(), eof);
            assert_scan(10, buf, ScanState::default(), eof);
            assert_scan(10, buf, ScanState::new(Some(7), true), eof);
            assert_scan(10, buf, ScanState::new(Some(4), false), eof);
        }
    }
}

#[test]
fn appends_instead_of_replacing() {
    for (name, f) in all_fns() {
        let mut out = vec![LineSpan::new(42, 43, 1)];
        let st = f(0, b"a\nb", ScanState::default(), false, &mut out);
        assert_eq!(out[0], LineSpan::new(42, 43, 1), "{name}");
        assert_eq!(&out[1..], &[LineSpan::new(0, 1, 1)], "{name}");
        assert_eq!(st, ScanState::new(Some(2), false), "{name}");
    }
}

#[test]
fn empty_chunk_preserves_carried_cr() {
    for (name, f) in all_fns() {
        let mut out = Vec::new();
        let s = f(0, b"ab\r", ScanState::default(), false, &mut out);
        assert!(out.is_empty(), "{name}");
        assert_eq!(s, ScanState::new(Some(0), true), "{name}");
        let s = f(3, b"", s, false, &mut out);
        assert!(out.is_empty(), "{name}");
        assert_eq!(s, ScanState::new(Some(0), true), "{name}");
        let s = f(3, b"\nc", s, true, &mut out);
        assert_eq!(
            out,
            vec![LineSpan::new(0, 2, 2), LineSpan::new(4, 5, 0)],
            "{name}"
        );
        assert_eq!(s, ScanState::default(), "{name}");
    }
}

#[test]
fn empty_lines_are_kept() {
    for buf in [b"\n\n\n\n".as_slice(), b"\r\n\r\n".as_slice(), b"\n\r\n\n".as_slice()] {
        let (expect, _) = oracle(0, buf, ScanState::default(), true);
        assert!(expect.len() >= 2, "oracle dropped empty lines in {buf:?}");
        assert!(
            expect.iter().any(|l| l.content.is_empty()),
            "no empty content in {buf:?}"
        );
        assert_scan(0, buf, ScanState::default(), true);
        assert_scan(0, buf, ScanState::default(), false);
    }
}

#[test]
fn vector_group_cr_pairs_with_next_lf() {
    #[repr(C, align(64))]
    struct Aligned([u8; 160]);
    let mut raw = Aligned([b'x'; 160]);
    // 32 字节组边界：31/32、63/64、95/96，以及组内 CRLF、组尾单独 LF。
    for &(cr, lf) in &[(31usize, 32usize), (63, 64), (95, 96)] {
        raw.0[cr] = b'\r';
        raw.0[lf] = b'\n';
    }
    raw.0[10] = b'\r';
    raw.0[11] = b'\n';
    raw.0[127] = b'\n';
    assert_eq!((raw.0.as_ptr() as usize) & 31, 0);
    for len in [32usize, 33, 64, 65, 96, 97, 128, 160] {
        for eof in [false, true] {
            assert_scan(0, &raw.0[..len], ScanState::default(), eof);
            assert_scan(100, &raw.0[..len], ScanState::default(), eof);
        }
    }
    // 块调用也切在 CR/LF 之间，不只是 SIMD 组内。
    let buf = &raw.0[..128];
    let chunks = [32usize, 32, 32, 32];
    let (expect, expect_st) = oracle(0, buf, ScanState::default(), true);
    for (name, f) in all_fns() {
        let (got, st) = scan_chunks(f, 0, buf, &chunks, true);
        assert_lines(name, &got, &expect);
        assert_eq!(st, expect_st, "{name}");
    }
}

#[test]
fn dispatch_preserves_crlf_at_large_buffer_threshold() {
    let cutoff = 64 << 20;
    let mut data = vec![b'x'; cutoff + 1];
    data[0] = b'\n';
    data[cutoff - 2] = b'\r';
    data[cutoff - 1] = b'\n';
    for len in [cutoff - 1, cutoff, cutoff + 1] {
        let mut out = Vec::new();
        let state = scan_dispatch(2, &data[..len], ScanState::new(Some(0), true), true, &mut out);
        let mut expect = vec![LineSpan::new(0, 1, 2)];
        if len < cutoff {
            expect.push(LineSpan::new(3, 2 + len as u64, 0));
        } else {
            expect.push(LineSpan::new(3, cutoff as u64, 2));
            if len > cutoff {
                expect.push(LineSpan::new(2 + cutoff as u64, 2 + len as u64, 0));
            }
        }
        assert_eq!(out, expect);
        assert_eq!(state, ScanState::default());
    }
}

#[test]
fn all_64_mask_bits_and_tail_lengths() {
    // 每个位都作为唯一换行、唯一非换行各出现一次；块首 LF 还要读取上一块携带的 CR。
    for lane in 0..64 {
        for dense in [false, true] {
            let mut storage = [if dense { b'\n' } else { b'x' }; 128];
            storage[1 + lane] = if dense { b'x' } else { b'\n' };
            for tail in 0..64 {
                let buf = &storage[1..1 + 64 + tail];
                let base = 1u64 << 33;
                let state = ScanState::new(Some(base - 3), true);
                let (expect, end) = oracle(base, buf, state, false);
                let mut got = Vec::new();
                let got_end = scan_avx512(base, buf, state, false, &mut got);
                assert_eq!((got, got_end), (expect, end), "lane {lane}, tail {tail}, dense {dense}");
            }
        }
    }
}

#[test]
fn unaligned_starts() {
    let diff = diff_input();
    let big = 5 * 1024 * 1024 * 1024;
    for off in 0..64 {
        let slice = &diff.data[off..];
        assert_scan(off as u64, slice, ScanState::default(), true);
        assert_scan(big + off as u64, slice, ScanState::default(), off % 16 == 0);
    }
}

#[test]
fn simd_tail_lengths() {
    let diff = diff_input();
    let ns = [0usize, 1, 2, 3, 5, 8, 15, 31, 32, 64, 127, 128, 1024];
    for n in ns {
        for r in 0..32 {
            let len = 32 * n + r;
            if len > diff.data.len() {
                continue;
            }
            assert_scan(0, &diff.data[..len], ScanState::default(), true);
            if n <= 8 {
                assert_scan(0, &diff.data[..len], ScanState::default(), false);
            }
        }
    }
    // 尾部落在超长行内部。
    let inside = diff.long_off + 32 * 100 + 13;
    assert!(inside < diff.long_off + diff.long_len);
    assert_scan(0, &diff.data[..inside], ScanState::default(), false);
    assert_scan(0, &diff.data[..inside], ScanState::default(), true);
}

#[test]
fn chunked_diff_matches_whole_oracle() {
    let diff = diff_input();
    let data = &diff.data;
    assert!(diff.long_len > 1024 * 1024);
    assert!(!data[diff.long_off..diff.long_off + diff.long_len].contains(&b'\n'));

    let mut rng = XorShift64::new(SEED_DIFF);
    let mut random = Vec::new();
    let mut left = data.len();
    while left > 0 {
        let n = (rng.gen(4096) as usize) + 1;
        let n = n.min(left);
        random.push(n);
        left -= n;
    }

    let patterns: Vec<Vec<usize>> = vec![
        chunks_of(data.len(), 1),
        chunks_of(data.len(), 3),
        chunks_of(data.len(), 7),
        chunks_of(data.len(), 64),
        chunks_of(data.len(), 4096),
        random,
    ];

    // 1 字节块必然把 CR 和 LF 拆开。
    let one = &patterns[0];
    let mut off = 0usize;
    let mut saw_end_cr = false;
    let mut saw_start_lf = false;
    for &sz in one {
        if data[off + sz - 1] == b'\r' {
            saw_end_cr = true;
        }
        if data[off] == b'\n' {
            saw_start_lf = true;
        }
        off += sz;
    }
    assert!(saw_end_cr);
    assert!(saw_start_lf);

    let bases = [0u64, 5 * 1024 * 1024 * 1024];
    for base in bases {
        for eof in [false, true] {
            let (expect, expect_st) = oracle(base, data, ScanState::default(), eof);
            // 超长行在 eof 之前只能是一条未完成行的起点，不能被切成多行。
            if !eof {
                let long_end = diff.long_off + diff.long_len;
                let covering = expect.iter().find(|l| {
                    l.content.start <= base + diff.long_off as u64
                        && l.content.end >= base + long_end as u64
                });
                assert!(
                    covering.is_some(),
                    "long line was split or dropped at base {base}"
                );
            }
            for chunks in &patterns {
                for (name, f) in all_fns() {
                    let (got, st) = scan_chunks(f, base, data, chunks, eof);
                    assert_lines(
                        &format!("{name} base={base} eof={eof} chunk0={}", chunks[0]),
                        &got,
                        &expect,
                    );
                    assert_eq!(st, expect_st, "{name} base={base} eof={eof}");
                }
            }
        }
    }
}

#[test]
fn explicit_crlf_split_across_chunks_over_4gib() {
    let diff = diff_input();
    let data = &diff.data;
    let split = data
        .windows(2)
        .position(|w| w == b"\r\n")
        .expect("mixed newlines contain CRLF");
    let chunks = [split + 1, data.len() - (split + 1)];
    assert_eq!(data[split], b'\r');
    assert_eq!(data[split + 1], b'\n');
    let base = 5 * 1024 * 1024 * 1024 + 17;
    for eof in [false, true] {
        let (expect, expect_st) = oracle(base, data, ScanState::default(), eof);
        for (name, f) in all_fns() {
            let (got, st) = scan_chunks(f, base, data, &chunks, eof);
            assert_lines(name, &got, &expect);
            assert_eq!(st, expect_st, "{name}");
        }
    }
    // 近 u64 上界，防止把绝对偏移截成 u32。
    let base = u64::MAX - 16;
    assert_scan(base, b"ab\r\ncd\nxy", ScanState::default(), true);
    assert_scan(base, b"ab\r\ncd\nxy", ScanState::default(), false);
}
