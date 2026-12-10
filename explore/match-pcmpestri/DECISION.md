# pcmpestri 没有稳定赢过 memmem

`find_chosen` 敏感路径指向 `find_memmem`，fold 也指向 `find_memmem` 里的 memchr 路径（不分配整块折叠 hay）。`find_pcmpestri` 留在库里。本机是 Intel Core i5-14500（Raptor Lake，WSL2），有 SSE4.2，没有 AVX-512。二进制里 24 条 `pcmpestri`，立即数全是 `0x0C`，没有 `pcmpistri`，`find_pcmpestri_sse` 里没有 zmm。

## 指令

Equal Ordered 的模式在 bits[3:2]，不是低两位。低两位是数据格式：

| 位 | 值 | 含义 |
| --- | --- | --- |
| [1:0] | 00 | unsigned bytes |
| [3:2] | 11 | Equal Ordered |
| [5:4] | 00 | 正极性 |
| 6 | 0 | 最低有效下标 |

`0x0C` = `0000_1100`。把模式 11b 塞进低两位会得到 `0x03`（signed words + Equal Any），那是错的。

release 里 `find_pcmpestri_sse`（AT&T 反汇编；Intel 语法是 `pcmpestri xmm0, [r14+r13-0x10], 0xc`）：

```
2d324:  mov    $0x10, %eax                         # EAX = needle 长（此处是前 16 字节）
2d329:  mov    $0x10, %edx                         # EDX = 窗口长
2d32e:  movdqa 0x50(%rsp), %xmm0
2d334:  66 43 0f 3a 61 44 2e f0 0c
        pcmpestri $0xc, -0x10(%r14,%r13,1), %xmm0  # 最后一字节是立即数 0x0C
```

探测循环里同样是 `mov $0x3, %eax; mov $0x10, %edx; pcmpestri $0xc, ...`。EAX 是 needle 长，EDX 是窗口长。命中后从下一字节继续，重叠全报。needle 长于 16 时只用它确认前 16 字节，尾部标量核对。不用 `pcmpistri`：隐式长度会在 `0x00` 停住，hay 里的 NUL 后面的命中会丢。

## 延迟有没有拖垮吞吐

同一颗 i5-14500 上，依赖链（结果 xor 回下一轮的窗口，多一次 movd）是 **3.26 ns / 8.52 个 TSC 周期**。TSC 标定 2.611 GHz，和墙上时间一致，不一定等于睿频核心周期。相邻调用互不依赖时是 **1.16 ns / 3.04 周期**。指令仍然是微码，但不是十几纳秒那种完全不能流水的延迟。

16 字节 needle 在 16 字节窗口里 Equal Ordered 只能命中下标 0，所以每条指令只确认一个对齐。4 路一起发之后，8MiB 稀疏长词是 **655.5 MiB/s**，大约 1.5 ns/字节，贴近独立发射的 1.16 ns，而不是依赖链的 3.26 ns。延迟被摊掉了大半。拖垮吞吐的是：每字节仍要一条微码指令。memmem 同一行是 **40604.9 MiB/s**，大约 62 倍。

3 字节 needle 未命中时一步跨 14 字节，4 个窗口一起探，稀疏可以到 **7750.0 MiB/s**。这已经接近指令吞吐上限，memmem 仍是 **28841.5 MiB/s**。

## 8MiB（MiB/s）

非密集样本把计时拉到大约 80ms（最快的路径被 200 次上限截住，大约几十毫秒）。`find_chosen` 和 `find_memmem` 是同一个函数，数字还应接近；`sparse-phrase` 的 fold chosen（11813.7）明显低于同函数的 51121.0，是这次运行里的一次调度停顿，不拿来改选择。

敏感，fold 关：

| 场景 | baseline | memmem | pcmpestri |
| --- | ---: | ---: | ---: |
| 短词 `win`（3，日志，42910 处） | 541.6 | 10582.7 | 5149.0 |
| 长词 `RuntimeException`（16，42821 处） | 502.3 | 9550.9 | 726.1 |
| 短语 `window Caught`（含 0x20，3625 处） | 497.3 | 30660.0 | 2710.3 |
| 稀疏短词 `xyz`（6 处） | 492.6 | 28841.5 | 7750.0 |
| 稀疏长词（6 处） | 515.3 | 40604.9 | 655.5 |
| 稀疏短语 `xyz xyz`（6 处） | 527.3 | 37029.4 | 6559.1 |
| 密集 `aa`（8388604 处） | 427.8 | 163.7 | 149.8 |

4KiB 的排序一样，例如长词 memmem 18629.8 对 pcmpestri 740.2，短语 27885.8 对 2794.2，稀疏短词 30035.3 对 7530.5。完整的 4KiB 行和 `short64_ns` 在 `data/results.json`。

密集时每字节都要命中，memmem 从 `at+1` 重开和 pcmpestri 每字节一条都不划算，标量窗口反而更快。pcmpestri 也没有赢过 memmem。这不是“稳定赢过”。

fold 开。`find_pcmpestri` 的 fold 列和 baseline 同级，因为这条指令没有忽略大小写的模式，fold 走标量：只对 `A-Z` 做 `OR 0x20`。裸 `OR 0x20` 会把 `0x84` 折成 `0xA4`，`Ä`/`ä` 会误命中，所以先限制在字母。这不是 Unicode casefold。短语仍然是含 `0x20` 的原始子串，没有短语语法。

| 场景 | memmem（memchr，不分配 hay） | 标量 fold | fold_alloc |
| --- | ---: | ---: | ---: |
| 短词 | 4232.3 | 1524.3 | 5899.9 |
| 长词 | 1757.2 | 946.7 | 3913.8 |
| 短语 | 4077.3 | 1474.8 | 10056.4 |
| 稀疏短词 | 46824.4 | 1633.7 | 6686.6 |
| 稀疏长词 | 26507.9 | 1285.6 | 3843.8 |
| 稀疏短语 | 51121.0 | 1203.7 | 1377.1 |
| 密集 `aa` | 169.5 | 502.9 | 159.2 |

`find_fold_alloc` 在日志上的短词、长词、短语更快（先折一整块再 memmem），但稀疏时要写 8MiB，慢 7 到 37 倍。不是稳定的赢家，所以 fold 的 chosen 仍是不分配的 memchr 路径。`alloc_bytes` 单独记了那两块缓冲，没有把它算成零分配。
