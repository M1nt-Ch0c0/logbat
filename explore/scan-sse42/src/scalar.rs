use logbat_types::{ByteOffset, LineSpan, ScanState};

use crate::acc::ScanAcc;

/// 逐字节扫描。LF 断行；CR 只在紧挨 LF 时并进 CRLF，否则算内容。
pub fn scan_scalar(
    base: ByteOffset,
    buf: &[u8],
    state: ScanState,
    eof: bool,
    out: &mut Vec<LineSpan>,
) -> ScanState {
    let mut acc = ScanAcc::new(base, buf.len(), state, out);
    for (i, &b) in buf.iter().enumerate() {
        let at = base + i as u64;
        match b {
            b'\n' => acc.lf(at),
            b'\r' => acc.cr(),
            _ => acc.ordinary_span(at, at + 1),
        }
    }
    acc.finish(eof)
}
