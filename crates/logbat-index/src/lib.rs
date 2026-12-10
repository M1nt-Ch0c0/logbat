//! 行索引。实现要求见仓库根目录 `CONTRACT.md`。
//! 占位类型保证 crate 能编过；工位换成三种真实布局。不要改 `logbat-types`。

/// 结构体数组。占位。
#[derive(Clone, Debug)]
pub struct AosIndex;

/// 按字段分开存。占位。
#[derive(Clone, Debug)]
pub struct SoaIndex;

/// 块基址 u64 + 块内 u32 差分。占位。
#[derive(Clone, Debug)]
pub struct ChunkedIndex;
