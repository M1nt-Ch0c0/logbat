# 位图基数：POPCNT 超过采用线

主线 `BitmapCandidates` 的基数建议改成运行时确认 POPCNT 之后的 `_popcnt64`，没有 POPCNT 时仍用 `count_ones`。手写 `popcnt rcx, rcx` 不作为默认。`next_from` 不动。

采用线是：popcnt 在 10% 和 50% 上都比 `count_ones` 至少快 15%，而且两次运行都这样。intrinsic 和 asm 都过线。这四格里最慢的一格是第一次 10% 的 asm，仍快 42.1%。intrinsic 在这四格上快 54.8%–56.7%。

本工位没有改 `crates/`、根 `Cargo.toml`、`CONTRACT.md`。

## 机器和编译

Intel Core i5-14500。`/proc/cpuinfo` 有 POPCNT、BMI1、BMI2、AVX2，没有 AVX-512。`rustc 1.100.1`。包内 release 与根契约相同：`opt-level = 3`、`lto = thin`、`codegen-units = 1`。`RUSTFLAGS` 为空，没有 `+popcnt`，没有 `target-cpu`，没有 AVX-512。`data/results.json` 的 `rustflags` 是 `""`，`opt_level` 是 `"3"`。计时用 `taskset -c 2`。默认目标特性只有 `fxsr`、`sse`、`sse2`。

## 汇编

`objdump -d -C -M intel target/release/bench`。二进制里没有 `zmm`、`vpternlog`、`vpopcnt`。

孤立的 `outline_count_ones` 是整数 SWAR，不是 `popcnt`：

```
mov    rax, rdi
shr    rax, 1
movabs rcx, 0x5555555555555555
and    rcx, rax
sub    rdi, rcx
movabs rax, 0x3333333333333333
shr    rdi, 2
movabs rdx, 0x0f0f0f0f0f0f0f0f
movabs rax, 0x0101010101010101
imul   rax, rdx
shr    rax, 0x38
```

扫完全部 word 的 `sum_count_ones` 也没有 `popcnt`。热循环是 SSE2 的字节 SWAR，每次两段 `movdqu`（4 个 word）：

```
movdqu xmm7, XMMWORD PTR [rdi+rax*8]
movdqu xmm6, XMMWORD PTR [rdi+rax*8+0x10]
psrlw  xmm8, 1
pand   xmm8, xmm2
psubb  xmm7, xmm8
psrlw  xmm7, 2
paddb  xmm7, xmm8
psrlw  xmm8, 4
paddb  xmm8, xmm7
psadbw xmm8, xmm0
paddq  xmm4, xmm8
```

15625 不是 4 的倍数，尾部剩 1 个 word，走上面那种标量 SWAR。基数几乎全在 SSE2 循环上。

`_popcnt64` 的热循环是真的 `popcnt`，按 8 个 word 展开，直接从内存读：

```
popcnt rsi, QWORD PTR [rdi]
popcnt r8,  QWORD PTR [rdi+0x8]
popcnt r9,  QWORD PTR [rdi+0x10]
popcnt rax, QWORD PTR [rdi+0x18]
popcnt rsi, QWORD PTR [rdi+0x20]
popcnt r8,  QWORD PTR [rdi+0x28]
popcnt rsi, QWORD PTR [rdi+0x30]
popcnt rax, QWORD PTR [rdi+0x38]
```

单 word 的 `outline_popcnt_intrinsic_hot` 是 `popcnt rax, rdi`。

手写 asm 只有 caller-saved 的 rcx，不写 rbx/rbp/r12–r15，这条函数也没有保存它们：

```
mov    rcx, QWORD PTR [rdi+rdx]
popcnt rcx, rcx
add    rax, rcx
```

`sum_popcnt_intrinsic` 在进热循环之前做一次已经缓存的特性检测（`bt` 测 POPCNT 位），然后尾调用 hot。检测按整段扫描计一次，不在每个 word 上。这段检测包含在下面的 intrinsic 延迟里。

## 正确性

期望是逐 bit 右移，不调用 `count_ones`。三种结果相等的情况：空切片、全 0、全 1（100 万 bit，基数 1_000_000）、`SEED_DIFF` 上的 0/1、0.1%、1%、10%、50%、1/1，以及这些选择率上两张位图按 word 做 AND 之后再数。与自己相交等于自己的基数。`cargo test` 和 `cargo test --release --test correctness` 都是 7 passed。

## 基准

universe 1_000_000，正好 15625 个 word，125000 字节。不跳过零 word。热身 200 次，计 20000 次。`black_box` 包住输入和输出。表里是扫完一遍并求和的延迟，单位 ns。`data/results.json` 含两次进程。

第一次：

| 选择率 | 命中 | count_ones | intrinsic | asm |
| --- | ---: | ---: | ---: | ---: |
| 0.1% | 970 | 7711.141 | 3393.392 | 3565.304 |
| 1% | 9995 | 7675.105 | 3788.545 | 3591.681 |
| 10% | 100482 | 7963.146 | 3470.806 | 4612.372 |
| 50% | 500297 | 7743.835 | 3350.008 | 3564.597 |
| 100% | 1000000 | 7345.609 | 3533.669 | 3694.490 |

第二次：

| 选择率 | 命中 | count_ones | intrinsic | asm |
| --- | ---: | ---: | ---: | ---: |
| 0.1% | 970 | 7601.283 | 3305.670 | 3360.521 |
| 1% | 9995 | 7390.613 | 3269.918 | 3239.556 |
| 10% | 100482 | 7275.575 | 3280.501 | 3412.842 |
| 50% | 500297 | 7879.826 | 3562.980 | 3305.929 |
| 100% | 1000000 | 7457.548 | 3223.278 | 3307.180 |

100% 是每个 word 都填 `u64::MAX`，不是伯努利抽样。其余选择率是 `XorShift64(SEED_DIFF)`。

相对 `count_ones` 快多少，只列采用线的两档：

| 运行 | 选择率 | intrinsic | asm |
| --- | --- | ---: | ---: |
| 1 | 10% | 56.4% | 42.1% |
| 1 | 50% | 56.7% | 54.0% |
| 2 | 10% | 54.9% | 53.1% |
| 2 | 50% | 54.8% | 58.0% |

按 word 做 AND 再求和（求交基数，不分配第三张位图）同样过线。10% / 50% 上 intrinsic 两次是 3287.566–3598.144 ns，`count_ones` 是 7973.127–8847.622 ns，快 55.8%–60.5%。asm 快 44.7%–51.8%，但比 intrinsic 慢大约 0.7–1.0 µs，因为每次都要先 `mov` 进 rcx。

## 为什么只改基数

主线 `crates/logbat-filter/src/bitmap.rs` 的 `from_words` 用 `w.count_ones()` 求和，`intersect` / `union` / `subtract` 都走那里。`count()` 是构建时算好的缓存，`next_from` 用的是 `trailing_zeros`，这条实验碰不到它。

要改的是：进程确认 POPCNT 之后，用带 `#[target_feature(enable = "popcnt")]` 的 `_popcnt64` 做这次求和；否则留 `count_ones`。不要给默认 release 加 `+popcnt`，否则没有这条指令的机器会 SIGILL，可移植降级也不再是现在测到的 SSE2 SWAR。不要把手写 `popcnt rcx, rcx` 当成默认：指令对了，但寄存器钉死以后在求交上稳定更慢。不要开 AVX-512。

绝对时间是扫 125000 字节：`count_ones` 约 7.3–8.0 µs，intrinsic 约 3.2–3.8 µs。这只出现在构建或重算基数的时候，不是每次 `next_from`。
