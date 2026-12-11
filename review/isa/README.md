# x86 指令集实验复测

2026-12-10 在同一台 Linux x86-64 云实例运行。Xeon Platinum 8573C 支持 SSE4.2、POPCNT、BMI2、AVX2 和 AVX-512F。计时入口分别检测 SSE4.2、BMI2 加 AVX2、POPCNT，支持额外指令集的主机也可以参加。每份 JSON 的 `machine` 字段记录 CPU、目标三元组、编译器和优化级别。

## 数据来源

在临时目录复制对应实验的源码、锁文件及路径依赖，使用 Rust 1.85.1 和各自的 release 配置编译。构建命令为 `cargo build --bin bench --release --locked --offline -j1`，`RUSTFLAGS` 为空。编译目标使用通用 x86-64，选定函数局部启用对应指令。POPCNT 基准另外检查编译参数，避免全局启用 POPCNT 或 AVX-512 改变标量对照。各程序在 CPU 0 上串行运行。表中的样本为程序写出的原始 JSON，单位由字段名给出。

| 实验 | 调用 | 样本 | 原始结果 |
| --- | --- | ---: | --- |
| 日期解析 | `taskset -c 0 ./bench` | 9 | [parse-pext.json](parse-pext.json) |
| 字面匹配 | `taskset -c 0 ./bench` | 128 | [match-pcmpestri.json](match-pcmpestri.json) |
| 位图计数，进程 1 | `taskset -c 0 ./bench 1` | 30 | [popcnt-count-run1.json](popcnt-count-run1.json) |
| 位图计数，进程 2 | `taskset -c 0 ./bench 2` | 30 | [popcnt-count-run2.json](popcnt-count-run2.json) |

## 正确性与回退

原生测试通过 29 项，其中解析 10 项、匹配 13 项、计数 6 项。另外用 QEMU 10.0.13 的 `core2duo` CPU 运行相同测试。进程内探测确认 SSE4.2、POPCNT、BMI2 和 AVX2 均不可用。匹配、解析、计数的公开入口均与裁判一致，PEXT 专用指令单测在探测到缺少 BMI2 时提前返回。该 CPU 模型下三套计时程序都在入口报告缺少所需指令，未生成样本。

## 选型

- **解析保留 SWAR。** 8 MiB 输入、116,422 行、5 轮中位数。SWAR 为 85.28 ns/行，PEXT intrinsic 为 92.64，手写 PEXT 为 88.04，AVX2 前缀检查为 97.09。
- **精确字面匹配保留 memmem。** 8 MiB、区分大小写的 7 种输入中，memmem 在 6 种领先。3 字节词为 4,657 对 2,238 MiB/s，16 字节词为 1,837 对 323 MiB/s。高密度重叠 `aa` 上 PCMPESTRI 为 72.96 MiB/s，memmem 为 68.32 MiB/s。
- **在原来三个对照中选择 POPCNT intrinsic。** 使用 1,000,000 位的位图计算基数。和 `count_ones` 相比，两次进程在 10% 选择率下分别缩短 58.6% 和 47.0% 的耗时，在 50% 下分别缩短 55.2% 和 48.8%。四项均超过既有的 15% 采用线。缺少 POPCNT 时使用软件计数。

本轮另对实际库入口测试了 AVX-512BW 切行及 AVX-512VPOPCNTDQ 位图基数。实测分派条件见[扫描决策](../../crates/logbat-scan/DECISION.md)与[位图决策](../../crates/logbat-filter/DECISION.md)。
