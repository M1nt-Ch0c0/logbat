# 历史参考机测量记录

本表记录 i5-14500 上的选择。在支持 AVX-512 的新机器上，当前扫描和位图计数还有按输入长度选择的宽指令路径。见[扫描分派](crates/logbat-scan/DECISION.md)及[位图分派](crates/logbat-filter/DECISION.md)。

采用决定是在 Linux 上做的：差距要稳定大于噪声，才换掉更简单的实现。手写汇编只有在同一张表上稳定赢过 intrinsic 和成熟库时才进默认路径。下面这些都没进。Windows 数字是事后在同一台机器上用 MSVC 重跑，用来对照，不自动改默认路径。

机器是 Intel Core i5-14500（6 核 12 线程，L2 合计 7.5 MiB，L3 24 MiB）。有 AVX2、SSE4.2、BMI1/BMI2、POPCNT。没有 AVX-512，默认路径也不生成 AVX-512。

release 配置：`opt-level=3`、`lto=thin`、`codegen-units=1`、`debug=line-tables-only`，`RUSTFLAGS` 为空。种子 `SEED_BENCH`。吞吐是 MiB/s（1024²）。

| | Linux | Windows |
| --- | --- | --- |
| 系统 | WSL2，`x86_64-unknown-linux-gnu` | Windows 11，`x86_64-pc-windows-msvc` |
| rustc | 1.100.1 | 1.96.0 |
| 算子基准 | 各 crate 的 `data/results.json`，`taskset -c 0` | 同目录的 `results-windows.json`。一次只跑一个基准，不钉核。五个算子都已落地 |
| 融合路径 | `crates/logbat/data/results.json` | `crates/logbat/data/results-windows.json` |

各算子的完整表和落选理由在对应 crate 的 `DECISION.md`。这里只留采用项和拿来做决定的数字。

## 采用

| 算子 | 默认 | 原因 |
| --- | --- | --- |
| 切行 | `scan_dispatch`：检测一次 AVX2，没有 AVX2 时标量 | 8 MiB 上 AVX2 13135 MiB/s，memchr 8089，标量 2158。三轮耗时不重叠 |
| 解析 | `parse_chosen` → `parse_swar` | 8 MiB 上 1544 MiB/s，基线 1309，类别表 1232。快路径不分配 |
| 字面匹配 | 无折叠用 `memmem`；ASCII 折叠用 AVX2 双锚点 | 敏感路径和库打平或更慢，选库。折叠在 8 MiB 上 specialized 11276，memmem 2908 |
| 过滤集合 | ≤0.1% 用排序行号，≥1% 用位图。基数在有 POPCNT 时用 `_popcnt64` | 稀疏时排序数组的交更快、也更小。1% 起位图的交稳定在 17–19 µs。`count_ones` 被编成 SSE2 SWAR，真 popcnt 快 54% 以上 |
| 行索引 | `ChunkedIndex`（1024 行一块） | 100 万行 5.01 MB。`line_span` 5.3 ns，`line_at_offset` 41 ns。绝对偏移留在块基址的 `u64`，不截断超过 4 GiB 的文件 |
| 进程内后端 | `backends/shards`，8 线程 | 安静机器上 64 MiB 总分 49.2 ms。分块 126.9，列式 131.4，串行对照 259.2。见 `ARCHITECTURE.md` |

切行的短缓冲不是采用标准：64 字节 memchr 7.8 ns，AVX2 15 ns。从 4 KiB 起 AVX2 更快。

解析四个候选的 `alloc_bytes` 都是 0。8 MiB（118073 行）SWAR 每行 43.9 ns，`parse_chosen` 45.4 ns，同一次运行里的先后抖动。64 MiB 仍是 SWAR 1540、基线 1342、类别表 1205。

匹配的 ASCII 折叠只动 `A-Z`/`a-z`，不是 Unicode casefold。密集 `aa` 的命中数等于输入量级，时间花在写 `Vec<ByteSpan>` 上，算法拉不开，敏感路径仍用 memmem。

过滤没有一种表示全赢。`ScanCandidates` 构建最快（100 万行约 0.11 ms），但不做默认：交在每个选择率都是最慢的一档。正则只用 `regex::bytes`，`unicode(false)`，不声称兼容 Java 正则。10 万行上字面量 `Caught` 1.58 ms（31234 次命中），`error|fatal` 1.35 ms（0 次命中）；0 命中少了写回，不能说交替更便宜。

行索引每百万行：AoS 24.0 MB，SoA 9.0 MB，Chunked 5.01 MB。批量取 4096 行是 AoS 最快，因为它本来就是 `LineSpan` 数组。单行跨度超过 `u32::MAX` 时 Chunked 返回 `GapTooWide`，不截断。

## Windows 对照

rustc 1.96.0，MSVC，不钉核。排序和 Linux 一致，默认路径不改。

切行 8 MiB：标量 2503，memchr 5994，AVX2 11210，`scan_dispatch` 11948 MiB/s。64 MiB：标量 2597，memchr 5672，AVX2 7571，dispatch 8526。64 字节上这次 AVX2 是 7.0 ns，memchr 是 8.7 ns；Linux 上 64 字节是 memchr 更快。采用看的是 8 MiB，不因为这一格改。

解析 8 MiB：基线 1458，类别表 1109，SWAR 1609，`parse_chosen` 1568 MiB/s。64 MiB：1363、1083、1652、1581。`alloc_bytes` 仍是 0。SWAR 仍然最快。

字面匹配的选择也不改。短词 `Alpha`、大小写敏感，8 MiB 上 memmem 33633，specialized 32149；折叠则是 2856 对 22018。短语 `foo bar` 敏感在 8 MiB 上 specialized 这次略快（35508 对 31360），64 MiB 上 memmem 又略快（16561 对 15399），两边方向相反，仍用 memmem。折叠短语 8 MiB 是 20540 对 2296，仍用 specialized。带 `#` 的稀疏折叠 needle 上 memmem 更快，和 Linux 上看到的一样，不因此把普通单词的折叠路径改回库。

过滤的分段也不改。100 万行的交：0.1% 时排序数组 1.54 µs，位图 13.1 µs；1% 时反过来，位图 13.6 µs，排序数组 66 µs。10% 和 50% 的位图交仍是约 13 µs。90% 的整段 `next_from` 仍是逐字节扫描最快（1.45 ms 对位图 2.62 ms），但它的交还是最慢的一档，继续不作为默认。正则 `Caught` 1.59 ms（31234 次命中），`error|fatal` 1.43 ms（0 次命中）。

行索引体积没变：AoS 24.0 MB，SoA 9.0 MB，Chunked 5.01 MB。`line_span` 是 7.87 / 4.53 / 5.79 ns，`line_at_offset` 是 96.0 / 48.3 / 37.9 ns。Chunked 的按偏移找行仍然最快，批量 4096 行仍然是 AoS 最快（3.0 µs）。默认继续用 Chunked。

## 融合路径

`pipeline_offsets`：1 MiB 分块切行，再解析，按级别和字面量过滤，只返回保留行的起始偏移。包含 `Caught`，排除 `alpha`，级别 ≥ Info。不是后端那次「先建索引再换五次过滤」。

640000 行、43304404 字节（约 41.3 MiB），热身 1 次、计时 3 次：

| | 吞吐 | 一趟 | 62 字节 |
| --- | ---: | ---: | ---: |
| Linux | 543 MiB/s | 76.0 ms | 109 ns |
| Windows | 518 MiB/s | 79.8 ms | 142 ns |

大输入上 Windows 大约慢 5%。编译器版本不同，各只跑了一轮。输出是偏移数组：41.3 MiB 那次 `alloc_bytes` 是 1 MiB 的缓冲区容量，没有按行分配 `String`。单独切行是每秒十余 GiB，融合路径慢一个数量级，时间在解析和过滤。

## 后端

64 MiB，67108822 字节，928915 行。得分是建索引 + 五次过滤 + 三次 200 行窗口 + 一次 800 行追加。10 万次按偏移找行不计入。四套都通过 `check_store`，第一次过滤都留下 136087 行。

| 方案 | 线程 | 总分 | 索引 |
| --- | ---: | ---: | ---: |
| 分片并行 | 8 | 49.2 ms | 9.30 MB |
| 分块行表 | 1 | 126.9 ms | 4.65 MB |
| 列式过滤 | 1 | 131.4 ms | 9.30 MB |
| 串行拼装 | 1 | 259.2 ms | 6.52 MB |

这组是 Linux release、机器空闲时各跑一次。分片赢在过滤并行，以及追加只重扫最后一行。只能用一个线程时，分块总分最低、索引也最小。

## 测过、没有采用的

留在 `explore/`，不改 `crates/` 里的默认实现。

- 切行：SSE4.2 `pcmpestri`、手写 AVX2、把 `vpbroadcastb` 提出循环、热循环只记 `u32` 下标再展开。都没有稳定超过现在的 AVX2 循环。
- 解析：BMI2 `pext`。没有稳定超过 SWAR。
- 匹配：手写 AVX2、SSE4.2 `pcmpestri`。没有稳定超过 memmem 和 intrinsic。
- 过滤：手写 `tzcnt`。编译器已经在发 `tzcnt`。
- 索引：`prefetcht0`。中位没有稳定超过 5%。

POPCNT 是例外：`_popcnt64` 两次都超过事先定的 15%，已经用在位图基数上。没有给整个 crate 加 `+popcnt`。

## 正则和跟读

正则采用 `regex/prefilter`：纯字面量和必现字面量先筛，其余才进引擎。安静机器上 64MiB 两次是 135.5 ms 和 83.3 ms，都快于 `regex-automata`（176.8 ms、212.0 ms）和逐行对照（235.9 ms）。噪声大，方向稳定。详见 [REGEX.md](REGEX.md)。

大文件跟读采用 `follow/mmap`。64MiB、8MiB 预算，总分 251.1 ms；分块 LRU 285.1 ms；稀疏锚点 531.5 ms，但索引只有 227 KB。详见 [FOLLOW.md](FOLLOW.md)。这两场都是 Linux 数字。

映射窗口上的过滤采用 `fuse/shards`。同一份 64MiB、8 线程，总分 78.0 ms；增量跟读 382.3 ms（`poll` 只有 0.16 ms，但过滤是单线程）；顺序重滤 557.0 ms，其中跟读整段重滤 135 ms。详见 [FUSE.md](FUSE.md)。
