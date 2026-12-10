//! SSE4.2 `pcmpestri` 换行扫描，和 AVX2 intrinsic 放在同一张表里。
//!
//! 语义严格等于仓库根目录 `CONTRACT.md` 第 4 节和 `logbat_types::scan_cases()`。
//! 本包是探索，不改 `crates/`，也不把 `scan_sse42` 当成库的默认路径。
//! 不执行 AVX-512。

mod acc;
mod avx2;
mod scalar;
mod sse42;

pub use avx2::scan_avx2_intrin;
pub use scalar::scan_scalar;
pub use sse42::scan_sse42;
