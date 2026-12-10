# 位图 next_from：不采用手写 tzcnt

`next_chosen` 和 `CandidateSet::next_from` 走 `u64::trailing_zeros`。手写 `tzcnt` 不作为 chosen。

默认 release 已经把 `trailing_zeros` 编成 `tzcnt`。手写 `tzcnt rcx, rcx` 没有在各选择率上稳定更快。事先定的采用线是：0.1%、1%、10%、50% 都至少快 5%。不满足。

## 机器和编译

Intel Core i5-14500。`/proc/cpuinfo` 有 BMI1（tzcnt）和 POPCNT，没有 AVX-512。`rustc 1.100.1`。包内 release/bench 与根契约相同：`opt-level = 3`、`lto = thin`、`codegen-units = 1`。没有 `RUSTFLAGS`，没有 `+bmi1`，没有 `target-cpu=native`。`data/results.json` 里 `rustflags` 为空，`opt_level` 为 `"3"`。

## 汇编

对象是 bench 二进制里的 `walk_next_*` / `outline_*`（`objdump -d -M intel`）。

孤立的 `outline_trailing_zeros` 先写 `0x40` 打断 tzcnt 对目的寄存器的假依赖，然后就是 tzcnt：

```
22020: b8 40 00 00 00     mov    eax, 0x40
22025: f3 48 0f bc c7  tzcnt  rax, rdi
```

`walk_next_trailing_zeros` 在 `test` 证明 word 非零之后直接发 tzcnt。后一处和手写形式相同：

```
2206a: f3 49 0f bc fb  tzcnt  rdi, r11
220b7: f3 48 0f bc c9  tzcnt  rcx, rcx
```

`walk_next_tzcnt_asm` 是显式 `tzcnt rcx, rcx`。热路径上多一次把 word 搬进 rcx，因为约束钉死了寄存器：

```
21f7f: 4c 89 c9        mov    rcx, r9
21f82: f3 48 0f bc c9  tzcnt  rcx, rcx
21fd7: f3 48 0f bc c9  tzcnt  rcx, rcx
```

asm 只写 caller-saved 的 rcx，不写 rbx/rbp/r12–r15，也不碰栈（`nomem, nostack`）。函数序言里的 `push rbx` 是编译器保存自己的局部变量，不是这条 asm 的操作数。

`walk_next_scalar` 没有被收成 tzcnt 或 bsf，而是 4 位一组的 test/shr：

```
21dd0: 41 f6 c3 01     test   r11b, 0x1
21dda: 41 f6 c3 02     test   r11b, 0x2
21de4: 41 f6 c3 04     test   r11b, 0x4
21dee: 41 f6 c3 08     test   r11b, 0x8
21df8: 49 c1 eb 04     shr    r11, 0x4
```

二进制里没有 `zmm`。仅有的 `bsf` 在 `std::backtrace_rs::symbolize::gimli`，不在这三条 walk 里。

`outline_count_ones` 仍是 SWAR（`movabs rcx, 0x5555555555555555` 然后 shift/and）。`popcnt rcx, rcx` 只来自手写计数。

## 正确性

三种 `next_*` 共用一个骨架：当前 word 右移掉 `pos` 以下的位，再找最低置位；该 word 为 0 就前进。没有为了成绩跳过空 word，也没有改命中集合。

期望来自测试里的 `Vec<bool>` 逐行扫描，不用位图生成期望。另有一组手写常量：universe 65，位 `{0,63,64}` 与 `{2,63,64}` 的交是 `{63,64}`，并是 `{0,2,63,64}`，差是 `{0}`。

universe：0、1、63、64、65、127、128、129（每个位置单独置位，以及 63/64 两侧成对置位）、8 的全部 256 种模式、10_000、100_000，以及 1_000_000。选择率用 `XorShift64(SEED_DIFF)` 的 `gen(denom) < numer`（0.1%、1%、10%、50%，10 万行再加 90%）。1_000_000 另有置位 0、63、64、65、127、128、999_999。`contains` 对越界返回 false。`collect_range` 是半开区间、升序、只追加；`start > end` 为 `InvertedRange`，端点超过 universe 为 `OutOfRange`。

## 基准

universe 1_000_000。串行，`taskset -c 2`，`black_box` 包住输入和输出。表里的延迟是把全部命中走完的一次时间，不是单次命中。

`data/results.json` 是同二进制的第二次测量。1%（9995 命中，5000 次）：

| candidate | latency_ns | per_hit_ns |
| --- | --- | --- |
| scalar | 194409.295 | 19.451 |
| trailing_zeros | 74870.513 | 7.491 |
| tzcnt_asm | 68477.050 | 6.851 |

第一次同条件的 1% 是 158945.837 / 66931.631 / 54202.528 ns。绝对时间在 WSL 上随频率漂了大约一到三成。两次都是：标量在 0.1%、1%、10%、50% 明显慢于 `trailing_zeros`；90% 标量更快，因为最低位几乎总是 1，`test` 马上返回，tzcnt 却付固定延迟。手写 asm 相对 `trailing_zeros` 的快慢在两次运行、不同选择率之间换号（第一次 1% 大约快 19%，第二次大约快 8%；10% 一次持平、一次 asm 更慢）。没有稳定优势。

`collect_range` 用 `trailing_zeros` 抽 `[250_000, 500_000)`，数字在 json 里。

## 计数

`next_popcnt_count` 是交集的基数，不是查找。非空交集上 `popcnt rcx, rcx` 比逐位循环快两个数量级（json 里 50%：popcnt 约 5.2 µs，标量约 532 µs）。0.1% 这次交集是 0 个命中，标量看到全零 word 就跳过，反而略快。这个结果不改变 `next_from`。构建时缓存的 `count()` 仍用可移植的 `count_ones` 算一次。

## 范围

没有改 `crates/`、根 `Cargo.toml`、`CONTRACT.md`。没有 AVX-512。顺序扫描和有序行号两种表示不在本工位。
