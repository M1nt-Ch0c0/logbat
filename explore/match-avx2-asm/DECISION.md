# 手写 AVX2 没有稳定的额外收益

`find_chosen` 调用 `find_avx2_intrin`，不调用手写汇编。

汇编只在一部分稀疏、大小写敏感的 8MiB 输入上快过 intrinsic 和 memmem。fold 打开或长 needle 密集重叠时，它没有稳定超过这两者里较好的一个。按「只有稳定超过才选用」这条，不选汇编。

这不是 Unicode casefold。只把 ASCII `A-Z` 的 bit 0x20 置位，`>= 0x80` 的字节原样比较。没有 AVX-512。

机器：Intel Core i5-14500，`x86_64-unknown-linux-gnu`，rustc 1.100.1，release opt-level 3，thin LTO。数字来自 `data/results.json`（8MiB，12 次稀疏或 4 次密集）。同机再跑时 memmem 的敏感稀疏吞吐会晃，下面只把差距很大、两次方向一致的结论当真。

## 热循环并不几乎一样

手写汇编把首字节留在 `ymm0`，mask 为 0 就直接下一块。只用 caller-saved：`rax/rcx/rdx/rsi/rdi/r8–r11` 和 `ymm0–ymm5`。空转路径（`asm_kernel_raw`，Intel 语法）：

```asm
mov    r11, QWORD PTR [rsp]
cmp    rdx, QWORD PTR [r11+0x8]
jae    done
cmp    rdx, r9
jae    done
vmovdqu ymm1, YMMWORD PTR [rsi+rdx]
vpcmpeqb ymm1, ymm1, ymm0
vpmovmskb eax, ymm1
test   eax, eax
je     next_chunk
; mask 非 0 才 tzcnt，再按 8 字节核对 needle
tzcnt  ecx, eax
```

fold 版在 `vpcmpeqb` 之前对这一块做范围判断再 `vpor` 0x20，只动 `A-Z`：

```asm
vmovdqu ymm1, YMMWORD PTR [rsi+rdx]
vpcmpgtb ymm2, ymm1, ymm3          ; x > '@'
vmovdqu YMMWORD PTR [rsp+0x20], ymm0
vpcmpgtb ymm0, ymm1, ymm4          ; x > 'Z'
vpandn ymm0, ymm0, ymm2            ; (x <= 'Z') & (x >= 'A')
vpand  ymm0, ymm0, ymm5            ; 0x20 或 0
vpor   ymm1, ymm1, ymm0
vmovdqu ymm0, YMMWORD PTR [rsp+0x20]
vpcmpeqb ymm1, ymm1, ymm0
vpmovmskb eax, ymm1
```

编译器给 `intrin_kernel` 的对应循环不是这串指令。fold 被改写成饱和加法，广播每轮从栈上重载，并且每块都做掩码修剪。还使用了 `rbx`（`ebx`）这类被调用者保存的寄存器；手写汇编没有。len = 1、fold 打开时的内循环：

```asm
mov    rax, QWORD PTR [rsp+0x10]
vmovdqu ymm0, YMMWORD PTR [rax+r12]
vpaddb ymm1, ymm0, YMMWORD PTR [rip+fold_add]
vpminub ymm2, ymm1, YMMWORD PTR [rip+fold_min]
vpcmpeqb ymm1, ymm1, ymm2
vpand  ymm1, ymm1, YMMWORD PTR [rip+fold_and]
vpor   ymm0, ymm1, ymm0
vpcmpeqb ymm0, ymm0, YMMWORD PTR [rsp+0x40]
vpmovmskb eax, ymm0
mov    rcx, QWORD PTR [rsp+0x20]
sub    rcx, r12
mov    ebx, 0xffffffff
shl    ebx, cl
cmp    rcx, 0x20
not    ebx
mov    ecx, 0xffffffff
cmovae ebx, ecx
and    ebx, eax
je     next_chunk
tzcnt  ecx, ebx
```

不 fold、needle 长度为 1 时，编译器每轮执行 `vmovdqu ymm0, [rsp+0x40]` 再 `vpcmpeqb`，同样带着上面的 `shl/not/cmov` 修剪。更长的 needle 则对每个候选位 `call bcmp`。手写版本把 8 字节比较留在循环里，不调用。

所以稀疏敏感路径汇编更快，是循环更短，不是同一段机器码。这点收益盖不住下面的失败场景。

## 8MiB 吞吐（MiB/s）

| 场景 | baseline | memmem | avx2_intrin | avx2_asm | 较好者 | asm 赢了吗 |
| --- | ---: | ---: | ---: | ---: | --- | --- |
| short-sparse fold 关 | 460 | 41136 | 33938 | 47763 | memmem | 是 |
| short-sparse fold 开 | 1393 | 9227 | 23836 | 22004 | intrin | 否 |
| long32-sparse fold 关 | 464 | 23049 | 28390 | 39101 | intrin | 是 |
| long32-sparse fold 开 | 1044 | 7973 | 20850 | 18533 | intrin | 否 |
| phrase-sparse fold 关 | 447 | 23732 | 27107 | 44818 | intrin | 是 |
| phrase-sparse fold 开 | 1230 | 6976 | 20102 | 10094 | intrin | 否 |
| short-dense fold 关 | 437 | 154 | 331 | 472 | intrin | 是 |
| short-dense fold 开 | 421 | 153 | 382 | 378 | intrin | 否（持平） |
| long32-dense fold 关 | 434 | 146 | 310 | 299 | intrin | 否（持平） |
| long32-dense fold 开 | 50 | 147 | 38 | 43 | memmem | 否 |
| phrase-dense fold 关 | 370 | 329 | 714 | 646 | intrin | 否 |
| phrase-dense fold 开 | 598 | 315 | 511 | 418 | intrin | 否 |

密集重叠（`aa` / 32 个 `a` / `a a`）的输出本身就很重，首字节过滤省下来的比较会被写回命中吃掉。长词再打开 fold 时，每个命中都要逐字节折叠核对；memmem 先折整段 haystack 再做敏感搜索，这一格它更快。短语是完整字节序列（含 `0x20`），不是先搜第一个词再验证。

4KiB 的排序和 8MiB 相同，延迟在 `results.json` 的 `short4k_ns` / `latency_ns`。64 字节延迟在 `short64_ns`。

## 正确性

`match_cases()`、独立 oracle、起点对齐 0..31、长度 `32*n+r`、密集重叠、含 `>= 0x80` 的 fold，以及超过 1MiB 的差分，五条路径一致。空 needle 返回 `EmptyNeedle` 且不追加命中。重叠从 `i+1` 继续。`memmem` 只用于大小写敏感路径；fold 是 1:1 预处理后再交给 `memchr::memmem`。
