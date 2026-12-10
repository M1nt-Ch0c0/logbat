# logbat

日志处理内核。只提供切行、threadtime 解析、字面匹配、过滤集合和行索引，外加可复跑的测试与基准。

语义在 [CONTRACT.md](CONTRACT.md)。类型在 `crates/logbat-types`。组合路径在 `crates/logbat`：按 1 MiB 切块扫描，再解析、按级别和字面量融合过滤，返回保留行的起始偏移。lognote 只作只读行为参考，本仓库不改它。

## 假设

- 行终结符只有 LF 和 CRLF。裸 CR 算内容。
- 一条物理行是一条记录，不拼接堆栈续行。
- 偏移是 `u64`。过滤集合的行号空间是 `u32`。
- ASCII 大小写折叠不是 Unicode casefold。
- 正则使用 Rust `regex` crate（字节模式、关闭 Unicode），不兼容 Java 正则。
- 性能目标是本机 Windows x86-64（AVX2）。标量路径始终保留，运行时检测一次后再走 SIMD。

## 命令

```text
cargo test --workspace
cargo test -p logbat-scan
cargo bench -p logbat-scan
```

`cargo bench` 的 harness 自己计时，不使用 criterion。release 配置见根 `Cargo.toml`。

最终串行数字在 Windows 原生工具链上复跑：`cargo.exe test --workspace --release` 与各 crate 的 `cargo.exe bench`。原始记录在各 crate 的 `data/results.json`。
