# scan-hoist：不改主线

把 LF 的 `vpbroadcastb` 提到 128 字节循环外，**不作为默认切行实现**。8MiB 上 hoist 没有三轮都快过 inside，中位也没有到 3%。代码留在本目录。

## 比的是什么

主线 `scan_avx2_inner` 的源码里 `_mm256_set1_epi8` 已经在循环外，但 release 汇编仍在每 128 字节重做一条 `vpbroadcastb ymm, [rip+nl]`。本探索只动这一条：

- `broadcast-inside`：同一段 4×32 对齐比较，循环内每 128 字节一条 rip 相对的 `vpbroadcastb`。
- `broadcast-hoisted`：同一条指令只在进入循环前做一次，循环里复用那个 ymm。
- `mainline-avx2`：直接调用 `logbat_scan::scan_avx2`，只作参照。

两边热路径都先 `reserve(字节数)`（一行最多一个 LF），再用同样的掩码扫描写 `LineSpan`。不这么做的话，扩容调用会把 ymm 打掉，LLVM 要么把广播做回循环里，要么每轮 `vmovdqu` 重载 32 字节。空行照样逐条写出，没有为了吞吐少报。没有 AVX-512。

## 8MiB 吞吐（采用判据）

同一进程、同一缓冲：`SEED_BENCH` threadtime，`Newline::Mixed`，前 8MiB，116102 行。3 轮，每轮热身 2 次、计时 10 次。轮换谁先跑。`taskset -c 0`。release：`opt-level=3`、`lto=thin`、`codegen-units=1`。机器 Intel i5-14500，WSL2，`x86_64-unknown-linux-gnu`，rustc 1.100.1，`RUSTFLAGS` 为空。数字是 `data/results.json` 的吞吐。

| 轮 | inside | hoisted | mainline | hoist 相对 inside |
| --- | ---: | ---: | ---: | ---: |
| 0 | 14001.4 | 14637.1 | 10787.5 | +4.54% |
| 1 | 14191.9 | 14573.6 | 13449.0 | +2.69% |
| 2 | 14586.7 | 12765.8 | 12397.6 | −12.48% |
| 中位 | 14191.9 | 14573.6 | 12397.6 | **+2.69%** |

采用线是：hoist 三轮都快于 inside，且中位至少快 3%。中位差 2.69%，第 2 轮 hoist 更慢。两条都不满足。

mainline 中位更低，是因为它仍在每行做容量检查，并且广播还在循环里。那不是这次的差值。差值只看 inside 和 hoisted。

## 热循环

`objdump -d -M intel`，基准用的 `target/release/scan-hoist-bench`。回边都落到 `sub r12, -128` 这一段。inside 的下一条就是 `vpbroadcastb`。hoist 的 `vpbroadcastb` 在这段之前，只执行一次；回边不再经过它。循环体内没有 `vpbroadcastb`，也没有 `vmovdqu`/`vmovdqa` 重载 ymm。

inside（广播在循环内）：

```
mov     r10, QWORD PTR [rsp+0x70]
mov     QWORD PTR [r10+0x10], rdx
sub     r12, 0xffffffffffffff80
cmp     r12, rax
jae     .tail
vpbroadcastb ymm0, BYTE PTR [rip+LF_BYTE]
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+r12]
vpmovmskb r9d, ymm1
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+r12+0x20]
vpmovmskb r8d, ymm1
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+r12+0x40]
vpmovmskb edi, ymm1
vpcmpeqb ymm0, ymm0, YMMWORD PTR [r13+r12+0x60]
vpmovmskb esi, ymm0
```

hoisted（广播在循环外，循环复用 ymm0）：

```
vpbroadcastb ymm0, BYTE PTR [rip+LF_BYTE]
; 进入循环前的 bulk_end 计算，然后 jmp .loop
.loop:
mov     r10, QWORD PTR [rsp+0x70]
mov     QWORD PTR [r10+0x10], rdx
sub     r12, 0xffffffffffffff80
cmp     r12, rax
jae     .tail
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+r12]
vpmovmskb r9d, ymm1
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+r12+0x20]
vpmovmskb r8d, ymm1
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+r12+0x40]
vpmovmskb edi, ymm1
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+r12+0x60]
vpmovmskb esi, ymm1
```

inside 第四次比较会改掉 ymm0，下一轮再广播。hoist 第四次比较写成 `ymm1, ymm0`，ymm0 留到下一轮。没有 zmm，没有 AVX-512。

## 结论

不改主线。循环外留住 ymm 在安静的两轮里大约快 3% 到 4%，但第三轮反向，中位只有 2.69%，过不了「三轮全胜且中位至少 3%」。主线继续用现在的四路展开。
