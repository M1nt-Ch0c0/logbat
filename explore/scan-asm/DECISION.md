# scan-asm：不采用

手写 AVX2 汇编 **不作为默认切行实现**。8MiB 上它没有稳定超过 intrinsic 和 memchr 里较好的那个（intrinsic）。噪声内的偶尔领先不算赢。代码留在本目录。

## 8MiB 吞吐（采用判据）

同一进程、同一缓冲：`SEED_BENCH` threadtime，`Newline::Mixed`，`bad_every = 32`，前 8MiB，118713 行。每轮 warmup 2 + 计时 80 次，5 轮取耗时中位数。CPUID 不在计时里。release：`opt-level=3`、`lto=thin`、`codegen-units=1`。机器 Intel i5-14500，WSL2，`x86_64-unknown-linux-gnu`，rustc 1.100.1，无 `RUSTFLAGS`。数字与 `data/results.json` 的中位数一致。

| 候选 | 中位 MiB/s | 五轮 MiB/s（快→慢） |
| --- | ---: | --- |
| scalar | 1029.2 | 1088.5, 1076.7, 1029.2, 1012.7, 1011.0 |
| avx2-intrin | **4410.7** | 4469.7, 4443.9, 4410.7, 4357.6, 4156.7 |
| avx2-asm | 3946.8 | 4636.0, 4611.0, 3946.8, 3808.2, 3664.8 |
| memchr | 3660.6 | 3967.1, 3813.6, 3660.6, 3486.5, 3471.3 |

asm 的中位数低于 intrinsic 最慢的一轮（4156.7）。最快的两轮超过了 intrinsic，另外三轮没有。这不是稳定获胜。

## 其它规模

- 64B 单次延迟中位数：memchr 19.5 ns，asm 36.3，scalar 39.5，intrin 45.3。短缓冲 memchr 赢。
- 4KiB 单次延迟中位数：asm 395.5 ns，intrin 417.2，memchr 622.4，scalar 3515。asm 的中位数略好，但最慢一轮 424 ns 落在 intrinsic 的区间（403–448 ns）里，仍然不算稳定超过。
- 64MiB 只跑 3 次：intrin 3475.8，asm 3290.5，memchr 3017.4，scalar 1092.3 MiB/s。intrinsic 仍然领先。样本太少，只作旁证。
- `detect-every-call`（每次 CPUID.1 + XGETBV + CPUID.7，不读 std 缓存）：2071 ns/次。这条没有加进上面的扫描计时。

## 热循环

`objdump -d -M intel` 取 `scan_avx2_asm_hot` 里 `jb` 回到 `vmovdqu` 的那一段。循环内只用 rax/rcx/rdx/rsi/rdi/r8/r9/r10/r11 和 ymm0/ymm1。函数开头的 `push rbx/r12–r15` 是 rustc 给标量头尾和 `Vec` 簿记用的，不在热循环里。rsi/rdi 在约束里声明为 clobber：Linux 上本来就是 caller-saved；Windows x64 上它们和 rbx 一样是 callee-saved，由 rustc 在 asm 块外保存。没有 ymm6+，没有 AVX-512。没有 AVX2+BMI1 时走标量。

```
vmovdqu ymm1, YMMWORD PTR [rsi]
vpcmpeqb ymm1, ymm1, ymm0
vpmovmskb eax, ymm1
test    eax, eax
je      .no_lf
test    r11, r11
je      .bits
test    eax, 1
je      .bits
mov     QWORD PTR [rdi], r10
lea     r8, [r9-1]
mov     QWORD PTR [rdi+8], r8
mov     BYTE PTR [rdi+0x10], 2
add     rdi, 0x18
lea     r10, [r9+1]
and     eax, 0xfffffffe
.bits:
test    eax, eax
je      .no_lf
tzcnt   ecx, eax
test    ecx, ecx
je      .plain
cmp     BYTE PTR [rsi+rcx-1], 0xd
je      .crlf
.plain:
; LineSpan: start=r10, end=r9+bit, term=1
jmp     .store_done
.crlf:
; LineSpan: start=r10, end=r9+bit-1, term=2
.store_done:
add     rdi, 0x18
blsr    eax, eax
jne     .bits
.no_lf:
cmp     BYTE PTR [rsi+0x1f], 0xd
sete    r11b
movzx   r11d, r11b
add     rsi, 0x20
add     r9, 0x20
cmp     rsi, rdx
jb      .loop
vzeroupper
```

进循环前用 `mov eax, 0x0a0a0a0a` / `vmovd xmm1, eax` / `vpbroadcastd ymm0, xmm1` 做 LF 广播。r11 是跨向量的 CR 标志：本向量末字节是 CR 则置 1，下一向量首字节是 LF 则记 CRLF（终结符 2，CR 不算内容）。头尾不对齐的部分走标量。

同一二进制里的 intrinsic 也被 LLVM 收成同一骨架：`vpcmpeqb ymm, ymm, [mem]`、`vpmovmskb`、`tzcnt`、`blsr`，外加每次 `push` 都回读 `Vec` 的 len/cap。手写循环少了这次检查（调用前按「每向量最多 32 行」预留容量，直接写 spare），但 8MiB 中位数仍然更慢。

## 为什么没赢

- 输出本身很重：8MiB 有 118713 行，大约 2.8MB 的 `LineSpan` 存储。四条实现都要做这件事，扫描指令省下的周期被写结果吃掉一截。
- 编译器已经会发规定的那几条指令，而且把比较做成了带内存操作数的 `vpcmpeqb`，少一次单独的 `vmovdqu` 依赖。手写循环按任务写成显式 `vmovdqu` + `vpcmpeqb`，关键路径更长。
- 每个 LF 还有 `tzcnt`、回读前一字节、以及 LF/CRLF 两条存储路径。日志行大约 70 字节，多数向量都要走进这条标量路径，展开优势不大。
- 为了最坏情况（每个字节都是 LF）不写爆 `Vec`，一次 asm 调用最多吃 `spare/32` 个向量。8MiB 容量约 131072 个槽，要重入几十次。开销不大，但帮不上忙。
- memchr 在 8MiB 上更慢：`memchr_iter` 每找到一个 LF 就重新进入搜索，然后再做 CRLF 判断和 `push`。它在 64B 上明显最好，所以短输入不该换掉它。
- WSL2 上 asm 的五轮跨了大约 20%。这种分布里的领先轮次不能当成赢。

因此默认路径应继续用 intrinsic（大缓冲）并保留 memchr（短缓冲或非 x86）。本目录的 asm 只作负结果。
