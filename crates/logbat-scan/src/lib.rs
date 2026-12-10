//! 换行扫描。实现要求见仓库根目录 `CONTRACT.md`。
//! 本文件里的函数体是占位，工位必须换成真实实现。不要改 `logbat-types`。

use logbat_types::{ByteOffset, LineSpan, ScanState};

fn stub(name: &str) -> ScanState {
    panic!("logbat-scan::{name} 仍是占位实现");
}

pub fn scan_scalar(
    _base: ByteOffset,
    _buf: &[u8],
    _state: ScanState,
    _eof: bool,
    _out: &mut Vec<LineSpan>,
) -> ScanState {
    stub("scan_scalar")
}

pub fn scan_memchr(
    _base: ByteOffset,
    _buf: &[u8],
    _state: ScanState,
    _eof: bool,
    _out: &mut Vec<LineSpan>,
) -> ScanState {
    stub("scan_memchr")
}

pub fn scan_avx2(
    _base: ByteOffset,
    _buf: &[u8],
    _state: ScanState,
    _eof: bool,
    _out: &mut Vec<LineSpan>,
) -> ScanState {
    stub("scan_avx2")
}

pub fn scan_dispatch(
    _base: ByteOffset,
    _buf: &[u8],
    _state: ScanState,
    _eof: bool,
    _out: &mut Vec<LineSpan>,
) -> ScanState {
    stub("scan_dispatch")
}

pub fn scan_dispatch_detect_every_call(
    _base: ByteOffset,
    _buf: &[u8],
    _state: ScanState,
    _eof: bool,
    _out: &mut Vec<LineSpan>,
) -> ScanState {
    stub("scan_dispatch_detect_every_call")
}
