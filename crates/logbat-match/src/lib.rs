//! 字面量子串匹配。实现要求见仓库根目录 `CONTRACT.md`。
//! 本文件里的函数体是占位。不要改 `logbat-types`。

use logbat_types::{ByteOffset, ByteSpan, Error};

fn stub(name: &str) -> Result<(), Error> {
    panic!("logbat-match::{name} 仍是占位实现");
}

pub fn find_baseline(
    _base: ByteOffset,
    _hay: &[u8],
    _needle: &[u8],
    _ascii_case_fold: bool,
    _out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    stub("find_baseline")
}

pub fn find_memmem(
    _base: ByteOffset,
    _hay: &[u8],
    _needle: &[u8],
    _ascii_case_fold: bool,
    _out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    stub("find_memmem")
}

pub fn find_specialized(
    _base: ByteOffset,
    _hay: &[u8],
    _needle: &[u8],
    _ascii_case_fold: bool,
    _out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    stub("find_specialized")
}

pub fn find_chosen(
    _base: ByteOffset,
    _hay: &[u8],
    _needle: &[u8],
    _ascii_case_fold: bool,
    _out: &mut Vec<ByteSpan>,
) -> Result<(), Error> {
    stub("find_chosen")
}
