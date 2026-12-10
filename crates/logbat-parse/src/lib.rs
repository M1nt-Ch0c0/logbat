//! threadtime 字段解析。实现要求见仓库根目录 `CONTRACT.md`。
//! 本文件里的函数体是占位。不要改 `logbat-types`。

use logbat_types::{ByteOffset, ParsedLine};

fn stub(name: &str) -> ParsedLine {
    panic!("logbat-parse::{name} 仍是占位实现");
}

pub fn parse_baseline(_base: ByteOffset, _line: &[u8]) -> ParsedLine {
    stub("parse_baseline")
}

pub fn parse_table(_base: ByteOffset, _line: &[u8]) -> ParsedLine {
    stub("parse_table")
}

pub fn parse_swar(_base: ByteOffset, _line: &[u8]) -> ParsedLine {
    stub("parse_swar")
}

pub fn parse_chosen(_base: ByteOffset, _line: &[u8]) -> ParsedLine {
    stub("parse_chosen")
}
