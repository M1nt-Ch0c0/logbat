# 行索引二分：不改主线

`find_plain` 保持普通二分。`find_prefetch` 不接入 `line_at_offset`。

事先定的采用线是：100 万行、100 万次随机偏移，prefetch 三轮都更快，并且两边延迟的中位数至少快 5%。两次独立测量都是三轮全胜，但中位加速一次 6.6%、一次 4.8%。第二次没有到 5%，两次对采用线的结论不一致。不稳，不改主线。

## 机器和编译

Intel Core i5-14500。没有 AVX-512。`rustc 1.100.1`。包内 release 与根契约相同：`opt-level = 3`、`lto = thin`、`codegen-units = 1`。没有 `RUSTFLAGS`，没有 `target-cpu=native`。`data/results.json` 里 `rustflags` 为空，`opt_level` 为 `"3"`。计时用 `taskset -c 2`，串行，`black_box` 包住函数指针、输入和输出。

## 算法

`starts` 是行起点加一个流末尾哨兵，和 `SoaIndex` 一样。偏移落在 `[starts[i], starts[i + 1])`，等于流末尾则越界。两条查找的中点、比较和边界更新相同，都是 `partition_point(|&start| start <= offset) - 1`。

`find_prefetch` 先把当前中点载入寄存器，再对下一步的左右中点发 `prefetcht0`（`_mm_prefetch`，`_MM_HINT_T0`）。右半为空时只预取左中点。预取不参与比较。这是 SSE 提示，不是 AVX-512。

## 汇编

对象是 `target/release/bench` 里的 `find_plain` / `find_prefetch`（`objdump -d -M intel`）。

`find_plain` 的热循环只有一次比较加载，没有 `prefetcht0`：

```
2608b: 49 89 d0           mov    r8, rdx
2608e: 49 29 f8           sub    r8, rdi
26091: 49 d1 e8           shr    r8, 1
26094: 4d 8d 0c 38        lea    r9, [r8+rdi*1]
26098: 4a 39 0c ce        cmp    QWORD PTR [rsi+r9*8], rcx
2609c: 76 e2              jbe    26080
```

`find_prefetch` 先加载当前中点到 `r10`，算出下一步的两个下标，再 `prefetcht0`，然后才用 `r10` 做比较：

```
26488: 4e 8b 14 ce        mov    r10, QWORD PTR [rsi+r9*8]
264a8: 0f 18 0c de        prefetcht0 BYTE PTR [rsi+rbx*8]
264b6: 42 0f 18 0c f6     prefetcht0 BYTE PTR [rsi+r14*8]
264bb: 49 39 ca           cmp    r10, rcx
```

全二进制只有这两条 `prefetcht0`，都在 `find_prefetch`。没有 `zmm`。序言里的 `push rbx` / `push r14` 是编译器保存循环下标，不是预取指令在写被调用者保存的寄存器。

## 正确性

`cargo test --release`：4 项通过（`empty_and_edges`、`small_indexes_every_byte`、`hundred_k_offsets_agree`、`over_4gib_is_synthetic_u64`）。

期望来自 `slice::partition_point`，并与 `SoaIndex::line_at_offset` 对过。覆盖空索引、单元素、首行起点、流末尾前一个字节、流末尾越界。10 万行上 10 万个随机偏移，加上每个行界。超过 4 GiB 的起点是合成 `u64`（10 万行的起点数组约 800 KiB，跨 4 GiB 的夹具只有 4 个 `u64`），没有分配 4 GiB 的字节流。

## 基准

100 万行的起点数组是 8_000_008 字节。延迟是一次查找。100 万次查找的总时间就是 `elapsed_ns`。奇数轮先 plain，偶数轮先 prefetch。表中的加速是 `(plain - prefetch) / plain`。

`data/results.json` 是第二次测量。

| 轮 | plain ns | prefetch ns | 100 万次 plain | 100 万次 prefetch | 加速 |
| --- | --- | --- | --- | --- | --- |
| 1 | 119.723 | 115.350 | 119.723 ms | 115.350 ms | 3.65% |
| 2 | 117.587 | 109.967 | 117.587 ms | 109.967 ms | 6.48% |
| 3 | 119.848 | 113.925 | 119.848 ms | 113.925 ms | 4.94% |

中位：plain 119.723 ns（100 万次 119.723 ms），prefetch 113.925 ns（100 万次 113.925 ms），快 4.84%。三轮都更快，不到 5%。

第一次同条件的三轮是 plain 128.959 / 117.652 / 117.652 ns，prefetch 114.526 / 109.904 / 108.980 ns。中位 117.652 ns 对 109.904 ns，快 6.59%。那一次过线，这一次不过。

64 行不作为采用标准。第二次中位 plain 10.559 ns，prefetch 13.551 ns，预取慢大约 28%。第一次中位 10.883 ns 对 14.222 ns，预取慢大约 31%。短数组整段在 L1 里，预取只是额外指令。

## 范围

没有改 `crates/`、根 `Cargo.toml`、`CONTRACT.md`。没有 AVX-512。默认的 `ChunkedIndex` 仍是主线索引；本工位只比较平坦 `Vec<u64>` 上的两种二分。
