# parse-pext：BMI2 PEXT 没有稳定超过 SWAR

`parse_chosen` = `parse_swar`。

本机 Intel i5-14500，有 BMI2 和 AVX2，没有 AVX-512（`avx512f` 检测为假，二进制里也没有 `zmm` / `vpternlog`）。release：`opt-level=3`、`lto=thin`、`codegen-units=1`，`RUSTFLAGS` 为空，没有 `-C target-feature=+avx512`。计时用 `taskset -c 2`，同一份 `SEED_BENCH` 数据。

## 测的是什么

四个解析都返回 `ParsedLine`，坏行是 `ParsedLine::raw`，不分配 `String`。变长 pid / tid / 标签 / 消息是同一条标量尾部。差别只在定宽日期时间：

| 候选 | 做法 |
| --- | --- |
| `parse_baseline` | 逐字节读 `YYYY-MM-DD` 或 `MM-DD` 和 `HH:MM:SS` |
| `parse_swar` | 非对齐 `u64`，减 `'0'`，`* 10` 加移位拼出数字对。不调用 baseline |
| `parse_pext` | 同一套 SWAR 校验，再用 `_pext_u64` 把数字低 4 位压出来 |
| `parse_pext_asm` | 同上，但 `pext` 写成 `asm!`，模板里只有 `rax` / `rcx` / `rdx` |
| `parse_avx2_prefix` | VEX 检查 16 字节日月时间是不是数字和分隔符，失败再走标量。不读进 pid |

`asm!` 对照的是 intrinsic，不是拿来替换校验。年、月日时分、秒各用一次 `pext`。

## 8MiB 每行延迟

`append_threadtime(..., SEED_BENCH, bad_every=0, LF)`，截到约 8MiB：

- 8 388 690 字节，116 422 行，约 72.1 B/行
- 5 轮，每轮热身 1 次、计 12 次整段扫描
- `per_line_ns = elapsed_ns / iters / lines`
- 表里是中位数。`alloc_bytes = 0`（计时前用计数分配器扫了一遍，增量为 0）
- 特性检测不在这几条的计时里。`detect-every-call` 另记，不参与 chosen

这是写进 `data/results.json` 的那一次（第三次，CPU 已经热）：

| 候选 | 每行 ns | 最小 | 最大 | MiB/s |
| --- | ---: | ---: | ---: | ---: |
| baseline | 35.866 | 35.485 | 43.019 | 1915.9 |
| **swar / chosen 算法** | **33.500** | 33.033 | 35.413 | 2051.3 |
| pext intrinsic | 34.547 | 33.995 | 34.670 | 1989.0 |
| pext asm | 35.285 | 34.913 | 35.903 | 1947.4 |
| avx2 前缀 | 34.311 | 33.270 | 37.686 | 2002.7 |
| chosen 这次测量 | 34.055 | 32.609 | 36.006 | 2017.8 |

`parse_chosen` 就是 `parse_swar`（`#[inline(always)]` 进同一个 SWAR 体）。它单独再测一次，中位数和 swar 行差约 0.6 ns，落在轮次噪声里，不是另一套算法。

另一次热跑（同二进制，写文件之前）中位数：swar 32.220，avx2 32.734，asm 33.198，baseline 34.355，pext 34.476。排序一样。第一次冷跑整体大约慢一倍（swar 63.5，pext 68.5，asm 70.5，avx2 64.7，baseline 68.4），排序也一样：swar 最快，pext 比 swar 慢。

逐轮看，pext 或 asm 偶尔有一轮低于 swar，但 5 轮里赢不过一半，中位数也更高。AVX2 同样赢不稳，中位数更差。所以都不做 chosen。

检测每次都做（std 已经缓存 cpuid）大约再多 1–2 ns/行：pext 35.983，asm 36.842，avx2 36.236。没有把检测挪出计时再当成冷启动成绩。

## 汇编里的 pext

`objdump -d -M intel target/release/bench`。intrinsic 热路径 `parse_pext_hot` 把掩码 `PEXT_PAIRS = 0x0F0F_000F_0F00_0F0F` 放进 `rdx`，然后：

```
movabs rdx, 0xf0f000f0f000f0f
pext   r10, rax, rdx
pext   rax, r9, rdx
mov    edx, r10d
shr    edx, 0x10
and    edx, 0xf
lea    rdx, [rdx+rdx*4]
```

`pext` 确实发出去了，没有被 LLVM 降成移位。紧跟着的 `shr` / `and` / `lea`（`lea [rdx+rdx*4]` 是 ×5，再配合 ×2 得到 ×10）还要把挤在一起的 nibble 拼回十进制。校验（高 nibble 是 `0x3`、低 nibble ≤ 9、分隔符相等）在 `pext` 之前用 AND/CMP 做完，省不掉。所以 `pext` 只替换了 SWAR 的乘加拼数，净指令没有变少。

`asm!` 热路径按模板只写 caller-saved 的 `rax/rcx/rdx`：

```
mov    rcx, rbx
pext   rax, rcx, rdx
mov    r10, rax
mov    rcx, r11
pext   rax, rcx, rdx
```

指令是 `pext rax, rcx, rdx`。因为目的和源被钉死，每次都要先 `mov` 进 `rcx`、再把 `rax` 接走。这比 intrinsic 让 LLVM 自己分配寄存器更慢，也没有超过 SWAR。函数其它地方编译器会用 `rbx`（callee-saved，入口已经保存）；asm 模板本身没有碰 `rbx` 或 `r12–r15`。

AVX2 前缀是 16 字节 VEX，不是 AVX-512：

```
vmovdqu   xmm1, xmmword ptr [r14]
vpcmpeqb  xmm3, xmm0, xmm2
vpmovmskb ecx, xmm0
```

模式匹配之后仍然用标量把数字抽出来。对 72 字节的行，这 16 字节检查省不下尾部扫描，中位数也没打过 SWAR。

## 为什么不选 pext

1. 三次进程（一次冷、两次热）里，pext intrinsic 的中位数都高于 swar（34.5 / 34.5 / 68.5 对 33.5 / 32.2 / 63.5 ns）。
2. asm 更慢：固定 `rax/rcx/rdx` 带来额外 `mov`。
3. 日期时间只有两个 `u64`。SWAR 用一次乘法和一次移位就能拼出三对数字；`pext` 之后还得把 nibble 拆开再乘 10。尾部 pid/标签是变长的，两边一样，把前缀上的差别稀释了。
4. AVX2 只适合做 16 字节形状检查。pid、标签长度不固定，没有做成定宽 SIMD 解析。

SWAR 对 baseline 则是每次热跑的每一轮都更快，所以 chosen 用 SWAR。
