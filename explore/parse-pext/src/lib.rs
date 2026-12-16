//! threadtime 解析实验：标量、SWAR、BMI2 PEXT（intrinsic 与 asm）、AVX2 前缀检查。
//!
//! 快路径不分配 `String`。坏行是 [`ParsedLine::raw`]。
//! `parse_chosen` 指向测完以后仍然又快又对的那条，理由在 `docs/archive/README.md`。

mod avx2;
mod pext;
mod scalar;
mod swar;
mod tail;
mod wide;

use logbat_types::{ByteOffset, ParsedLine};

pub use avx2::parse_avx2_prefix;
#[cfg(target_arch = "x86_64")]
pub use avx2::parse_avx2_hot;
pub use pext::{parse_pext, parse_pext_asm};
#[cfg(target_arch = "x86_64")]
pub use pext::{parse_pext_asm_hot, parse_pext_hot};
pub use scalar::parse_baseline;
pub use swar::parse_swar;

/// 见 `docs/archive/README.md`。BMI2 `pext`（intrinsic 和 asm）以及 AVX2 前缀检查都没有稳定超过 SWAR。
#[inline(always)]
pub fn parse_chosen(base: ByteOffset, line: &[u8]) -> ParsedLine {
    parse_swar(base, line)
}
