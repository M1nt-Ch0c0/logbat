# 换行扫描

## 候选

| 候选 | 做法 |
| --- | --- |
| scalar | 逐字节找 LF，再看前一字节是不是 CR |
| memchr | `memchr::memchr_iter` 找 LF，CRLF 仍按契约回看 |
| avx2 | AVX2，32 字节一组，4 组展开；不对齐的头和不足 32 字节的尾用标量。没有 AVX2 时回退标量 |
| avx512bw | 每次比较 64 个字节，掩码给出 LF 下标，不足 64 字节的尾部由标量处理 |
| dispatch | `OnceLock` 缓存硬件选择。支持 AVX-512BW 与 AVX2 时，单次输入至少 64 MiB 走宽路径，更小输入走 AVX2 |
| detect-every-call | 每次调用重新选择 CPU 路径，再按相同规则处理输入 |

输入是 `SEED_BENCH`、`Newline::Mixed`。8MiB 平均行长 72.3 字节，116102 行。8MiB 报的是 3 轮（每轮热身 3 次、计时 20 次）的中位耗时。64MiB 热身 1 次、计时 3 次。`taskset -c 0`。

## i5-14500 历史测量

8MiB 吞吐（MiB/s），括号里是 20 次合计耗时的最小 / 中位 / 最大：

| 候选 | 8MiB | 20 次耗时 min / median / max |
| --- | ---: | --- |
| scalar | 2157.9 | 73.44 / 74.14 / 78.62 ms |
| memchr | 8089.0 | 19.27 / 19.78 / 19.93 ms |
| avx2 | 13135.0 | 12.02 / 12.18 / 12.19 ms |
| dispatch | 13515.3 | 11.77 / 11.84 / 12.13 ms |
| detect-every-call | 12528.1 | 11.48 / 12.77 / 14.19 ms |

64MiB（超过 L3）同一排序：scalar 2028、memchr 5700、avx2 7691、dispatch 7479、detect-every-call 7474 MiB/s。

短缓冲不是采用标准，但记在这里：64B 延迟 memchr 7.8 ns，avx2 15.0 ns，dispatch 16.4 ns；4KiB 是 avx2 122 ns，memchr 310 ns，标量 1258 ns。

## 采用谁

这台 i5-14500 使用 AVX2 内循环。缺少 AVX2 的目标使用标量。

8MiB 上 avx2 比 memchr 高约 62%（13135 / 8089）。两边的三轮耗时没有重叠，avx2 自己的波动只有大约 0.17 ms，不是噪声。标量大约只有 avx2 的六分之一。

dispatch 和 detect-every-call 走的是同一条内循环。8MiB 上和 avx2 的差距落在轮次波动里：dispatch 略快、detect-every-call 略慢，区间互相盖住。检测一次还是每次检测，对 8MiB 看不见；短缓冲上每次检测也只有几纳秒。

## 落选原因

- 标量是逐字节基线。release 汇编是 `cmp byte ptr [rdx+rbp+1], 10` 再回看 CR，没有向量化。正确，但 8MiB 只有 2158 MiB/s。
- memchr 每找到一个 LF 就重新进入 SIMD 搜索。行长大约 72 字节，对齐和函数指针的开销摊不掉。它在 64B 上最快（小输入这条路径更合适），从 4KiB 起就落后于 avx2。
- 不把 memchr 选进 `scan_dispatch`：8MiB 差距稳定，大于噪声。按规则，噪声内才退回更简单的实现。

## 汇编

看过 release 汇编（`cargo rustc --release -p logbat-scan -- --emit asm`）。AVX2 热循环是：

```
vpbroadcastb ymm1, [rip+nl]
vpcmpeqb     ymm0, ymm1, [rdx+r8]
vpmovmskb    r15d, ymm0
vpcmpeqb     ymm0, ymm1, [rdx+r8+32]
vpmovmskb    r13d, ymm0
vpcmpeqb     ymm0, ymm1, [rdx+r8+64]
vpmovmskb    edi, ymm0
vpcmpeqb     ymm0, ymm1, [rdx+r8+96]
vpmovmskb    ecx, ymm0
; or 四个掩码，全 0 就跳过
rep bsf
cmp byte ptr [rdx+idx-1], 13
; 写 24 字节 LineSpan
```

第一版 4 路展开会把还没用完的 YMM 用 `vmovdqu [rsp+…]` 溢出，因为位扫描插进了后面的 `vpmovmskb`。现在先把四个掩码钉进通用寄存器再扫描，热循环里没有 YMM 溢出。`vzeroupper` 只出现在 `Vec` 扩容那条冷路径上。`vpbroadcastb` 仍在 128 字节循环里，每 128 字节一条。

i5-14500 上的这轮没有再加手写汇编候选。剩下能抠的是循环内那条广播，以及每行的 `rep bsf`、回看 CR、容量检查和三次存储。存储是输出本身，手写序列去不掉。这些相对 8MiB 上 avx2 自己 0.17 ms 的波动，以及和 memchr 之间大约 7 ms 的差距，都不够单独做成一条候选。没有把汇编放进结果表，也没有让它当 `scan_dispatch`。

## Xeon Platinum 8573C 的 AVX-512BW 分派

在 CPU 0 上用 Rust 1.85.1 编译并以 AB、BA、AB、BA 顺序复测。每对使用同一份包含 LF 的数据，先与标量逐行、逐状态比较，再复用输出向量计时。16 B 到 4 KiB 输入覆盖起始地址模 64 等于 0、1、31。64 MiB 的四轮中，AVX2 用时与 AVX-512BW 用时之比为 1.09 至 1.36，中位数 1.19；8 MiB 有一轮 AVX2 更快。64 B 整块有收益，但相邻长度的标量尾部使优势变化。

在同时支持 AVX2 与 AVX-512BW 的目标上，`scan_dispatch` 仅当**本次传入的切片**达到 64 MiB 时使用宽扫描。组合流水线每次传入 1 MiB，仍走 AVX2。64 MiB 以上属于基于当前测量的保守外推，其他 CPU 型号需要单独复测。64 位 LF 掩码的所有位与 0 至 63 字节尾部均有裁判验证。AVX2 和标量回退分别通过 QEMU Haswell 及 Core 2、Nehalem CPU 模型检查。

原始数据在 [review/isa](../../review/isa/) 的 `scan-focus-1.json` 至 `scan-focus-4.json`。可用 `LOGBAT_SCAN_AB=ab` 或 `ba` 选择顺序，`LOGBAT_SCAN_REPORT` 指定输出文件，运行 `cargo bench -p logbat-scan --bench scan --locked`。
