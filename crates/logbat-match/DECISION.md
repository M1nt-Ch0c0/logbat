# 字面匹配选择

ASCII 折叠只处理 `A-Z`/`a-z`。`>= 0x80` 的字节不折叠。这不是 Unicode casefold，也不做单词边界。

数字来自本机 Intel Core i5-14500（L3 24 MiB）的一次 release 基准：`opt-level=3`、`lto=thin`、`codegen-units=1`，`SEED_BENCH`，串行，`black_box` 包住输入和输出。8 MiB 落在 L3 里，64 MiB 超出 L3。64 MiB 热身 1 次、计时 3 次。完整表在 `data/results.json`。吞吐单位是 MiB/s（1024²）。同一次运行里，同一条路径前后两次可以差一截，下面只把反复拉开的差距当结论；落在噪声里就选更简单、依赖成熟库的 `memmem`。

`find_chosen` 对单词和多词用同一条对外规则：

- needle 含 ASCII 字母且 `ascii_case_fold` 为真：`find_specialized`
- 否则：`find_memmem`（大小写敏感路径用 `memchr::memmem::Finder`）

空格不决定对外实现。它只改变 specialized 内部怎么选锚：短单词（长度 < 16，且不含 `0x20`）用首尾字节；长单词用两个最稀有字节；多词避开空格，用两个最稀有的非空格字节。

## 单词

不含 `0x20`。敏感路径采用 **memmem**，折叠路径采用 **specialized**。

大小写敏感时两者接近，选库：

| 场景 | 规模 | baseline | memmem | specialized |
| --- | --- | --- | --- | --- |
| 短词 `Alpha` | 8 MiB | 1558 | 30582 | 24073 |
| 短词 `Alpha` | 64 MiB | 1627 | 10202 | 11115 |
| 长词 `ActivityManager` | 8 MiB | 1460 | 27433 | 26153 |
| 长词 `ActivityManager` | 64 MiB | 1630 | 11566 | 11604 |

短词 8 MiB 上 memmem 更快。长词和 64 MiB 短词的差距在这次运行的抖动里，没有稳定赢过 Finder。

折叠时 specialized 稳定快数倍，不选库：

| 场景 | 规模 | memmem | specialized | chosen |
| --- | --- | --- | --- | --- |
| 短词折叠 | 8 MiB | 2908 | 11276 | 15469 |
| 短词折叠 | 64 MiB | 2129 | 8569 | 8021 |
| 长词折叠 | 8 MiB | 3131 | 20015 | 20242 |
| 长词折叠 | 64 MiB | 2895 | 10559 | 10674 |

memmem 的折叠路径是 `memchr`/`memchr2` 锚点再逐个核对，锚点是常见字母时假候选很多。specialized 用 AVX2 对两个锚点做大小写对（`vpcmpeqb`/`vpor`/`vpand`），假候选少。

64 字节延迟：短词敏感 chosen 30.1 ns（4 KiB 122.6 ns）；短词折叠 chosen 34.9 ns（4 KiB 149.7 ns）。折叠时 64 字节上 memmem 有时更低（这次 24.8 ns），但 4 KiB 已经是 648 ns 对 226 ns，大缓冲差约 4 倍，所以折叠仍用 specialized。

## 多词

含 `0x20`。敏感路径采用 **memmem**，折叠路径采用 **specialized**。

短语 `foo bar`：

| 场景 | 规模 | memmem | specialized | chosen |
| --- | --- | --- | --- | --- |
| 敏感 | 8 MiB | 36842 | 26405 | 30279 |
| 敏感 | 64 MiB | 11957 | 12721 | 12661 |
| 折叠 | 8 MiB | 2973 | 19596 | 19738 |
| 折叠 | 64 MiB | 2606 | 10240 | 10355 |

敏感在 64 MiB 上打平（约 12 GiB/s 量级），8 MiB 上 memmem 更快，按噪声规则用 Finder。折叠在 8 MiB 和 64 MiB 都是约 4 到 7 倍，用 specialized。64 字节延迟上折叠的 memmem 是 24.2 ns、specialized/chosen 约 42–44 ns；4 KiB 则是 700 ns 对 176–201 ns。短延迟的那一点优势盖不住大缓冲。

## 8 MiB 密集和稀疏

这两条 needle 都不含空格，算单词。密集是全 `a` 里搜 `aa`，重叠命中全部返回。

稀疏敏感（`Qzx7#kLm`，大约每 4 KiB 一处）：8 MiB 上 memmem 39687、specialized 32117；64 MiB 上 12657 对 13380。8 MiB memmem 更快，64 MiB 打平，chosen 走 memmem（8 MiB 38883，64 MiB 12481）。

稀疏折叠：64 MiB 上 memmem 反而更快，7900 对 specialized 5672（chosen 5655）。这条 needle 里有 `#`，`memchr` 只扫一个稀有字节，比双加载的 AVX2 少一趟内存。8 MiB 上 specialized 那一列是 20388、memmem 是 7993，但同路径的 chosen 只有 6853，单次对不上，不当结论。不因为这一条稀有字节把普通单词的折叠选择翻回去。

密集敏感：8 MiB 上 baseline 296、memmem 537、specialized 628、chosen 610；64 MiB 上 baseline 549、memmem 618、specialized 620、chosen 601。8 MiB 有 8388607 个命中，64 MiB 有 67108863 个。每个命中 16 字节，输出比输入大约 16 倍，四条路都卡在写 `Vec<ByteSpan>`，没有谁在算法上拉开。选 memmem。

密集折叠：8 MiB memmem 509、specialized 608、chosen 661；64 MiB memmem 505、specialized 615、chosen 605。仍然是输出带宽，specialized 只略好。chosen 因为折叠走 specialized，没有比 memmem 差。

## 汇编

先看 release 汇编，没有先写汇编。

比较和写出放在同一个函数里时，未命中循环每 32 字节都从栈上重载广播：`vmovdqu ymm0, [rsp+160]`、`vpcmpeqb`、`vmovdqu ymm1, [rsp+256]`、`vpcmpeqb`、`vpand`、`vpmovmskb`。命中处理还在热路径上，寄存器不够。

长 needle 的写出改成 `#[cold] #[inline(never)]` 之后，`scan_chunks<false, false>` 的未命中循环是：

```text
vpcmpeqb ymm3, ymm0, [rdi+rax]
vpcmpeqb ymm2, ymm1, [r15+rax]
vpand    ymm2, ymm3, ymm2
vpmovmskb r8d, ymm2
test     r8d, r8d
jne      hit
add      rax, 32
cmp      rax, r13
jbe      loop
```

广播留在 `ymm0`/`ymm1`，第二根指针在 `r15`。这就是这条 AVX2 过滤该有的指令，没有更短的明显替代。

`n == 2` 的 `scan_full` 把位遍历内联了，广播又从 `[rsp+32]` 和 `[rsp+64]` 重载。密集输出是每输入字节约 16 字节的 span，这两次 L1 加载盖不过存储。没有再加手写汇编：主循环已经是上面那段，n==2 的栈重载也没有证据能稳定赢过 memmem 和这段 specialized。
