# 过滤候选集合：按选择率分段，没有一种全赢

机器：Intel Core i5-14500，`x86_64-unknown-linux-gnu`，rustc 1.100.1，`opt-level=3`，`lto=thin`，`codegen-units=1`。数字来自单次串行 `cargo bench -p logbat-filter`（`CARGO_BUILD_JOBS=2`），种子 `SEED_BENCH`。`latency_ns` 是整段操作的单次延迟，不是每个命中。`index_bytes` 只计已占用的数据字节，不含 `Vec` 余量。集合操作的 `input_bytes` 留 0，吞吐字段因此是 null。

三种表示：

- `ScanCandidates`：每个行号一个字节（0 或 1）。`next_from` 从 `pos` 起逐字节线性扫，不是排序数组，也不用尾随零跳空字。
- `SortedCandidates`：升序去重的 `u32` 行号。`next_from` 二分。交并差是双指针归并。
- `BitmapCandidates`：`Vec<u64>`。`next_from` 用 `trailing_zeros`；空字的尾随零是 64，整字跳过。

正确性不靠这三种互相生成期望。`filter_cases()` 的 9 行 `keep` 与 `line_kept` 对齐后，再检查 `contains`。另外有一份手写的 8 位交并差，以及 `Vec<bool>` 上的朴素 oracle。种子 `SEED_DIFF`，universe 含 0、1、63、64、65、1000、10000，选择率含 0%、0.1%、1%、10%、50%、90%、100%。行 63/64/65 单独做了字边界。

## 100 万行，谁更快

延迟单位是微秒。加粗是该格最快。

| 选择率 | 操作 | scan | sorted | bitmap | 最快 |
| --- | --- | ---: | ---: | ---: | --- |
| 0.1% | 构建 | **108** | 254 | 242 | scan |
| 0.1% | 整段 next_from | 240 | 18.4 | **9.0** | bitmap |
| 0.1% | 中间 10% collect | 22.8 | **0.063** | 0.59 | sorted |
| 0.1% | 交 | 292 | **1.44** | 17.5 | sorted |
| 1% | 构建 | **111** | 362 | 310 | scan |
| 1% | 整段 next_from | 305 | 258 | **75.4** | bitmap |
| 1% | 中间 10% collect | 34.4 | **0.48** | 3.0 | sorted |
| 1% | 交 | 275 | 62.8 | **17.4** | bitmap |
| 10% | 构建 | **105** | 1123 | 1216 | scan |
| 10% | 整段 next_from | 1123 | 3243 | **393** | bitmap |
| 10% | 中间 10% collect | 111 | **5.2** | 30.3 | sorted |
| 10% | 交 | 284 | 788 | **18.6** | bitmap |
| 50% | 构建 | **115** | 3269 | 3153 | scan |
| 50% | 整段 next_from | 3716 | 18164 | **1495** | bitmap |
| 50% | 中间 10% collect | 332 | **27.8** | 155 | sorted |
| 50% | 交 | 290 | 3725 | **18.1** | bitmap |
| 90% | 构建 | **111** | 1088 | 1406 | scan |
| 90% | 整段 next_from | **1522** | 33672 | 2950 | scan |
| 90% | 中间 10% collect | 111 | **46.1** | 275 | sorted |
| 90% | 交 | 300 | 2368 | **18.9** | bitmap |

100 万行的 `index_bytes`：scan 固定 1_000_000；bitmap 固定 125_000；sorted 随选择率是 4_000、40_000、400_000、2_000_000、3_600_000。内存交叉点大约在 3.1%（`4 * 选择率 = 1/8`）。0.1% 和 1% 时 sorted 更小，10% 起 bitmap 更小。

构建在 50% 上 sorted 和 bitmap 都比 90% 慢。这是逐位置位分支在 50% 时几乎不可预测，不是阶跃。scan 的构建延迟不随选择率变（编译器把字节标记收成了平的存储）。单次测量，不把 50% 和 90% 的构建次序当成稳定排名；scan 在所有选择率上都明显更快这一点是稳定的。

1 万行的形状相同，只有两处贴在一起：

- `next_from`、0.1%：sorted 55ns，bitmap 60ns。宇宙只有 157 个字，位图的固定扫描和 10 次二分分不出来。
- 交、1%：sorted 144ns，bitmap 145ns，平局。

## 默认推荐

按「构建一次，然后做包含/排除的交和差，再遍历或取一段」来选，不按单项冠军：

- 选择率 ≤ 0.1%：默认 `SortedCandidates`。100 万行只占 4KB。交比位图快一个数量级（1.44µs 对 17.5µs），取区间也是它。整段 `next_from` 位图更快（9.0µs 对 18.4µs），但还在同一量级，换不回 32 倍的内存。
- 选择率 ≥ 1%：默认 `BitmapCandidates`。交是按字 AND，从 1% 到 90% 都在 17–19µs，不随命中变多而变贵。1% 时 sorted 的交已经是 63µs，50% 是 3.7ms。内存固定为每行 1 位。
- `ScanCandidates` 不作为默认。它构建始终最快（100 万行约 0.11ms），90% 时整段 `next_from` 也最快（1.52ms 对位图 2.95ms），但每行 1 字节，交在每个选择率都是最慢的一档（约 0.28–0.30ms）。只适合建完就线性扫一遍、不再做集合运算。

单独看 `collect_range`（行号区间的中间 10%），五个选择率都是 sorted 最快：命中在数组里是一段，拷出来即可。若调用方几乎只做区间导出、而且放得下 `4 * 命中数` 字节，可以继续用 sorted，哪怕选择率到 90%（46µs 对位图 275µs，但内存是 3.6MB 对 125KB）。

## 正则对照

10 万行 threadtime（`SEED_BENCH`），共 7_105_536 字节，平均 71.1 字节/行。`regex::bytes::RegexBuilder`，`unicode(false)`，计时含编译。这是 Rust regex，不是 `java.util.regex`，没有反向引用和环视。

- 字面量 `Caught`：1.58ms，31_234 次命中。
- 交替 `error|fatal`：1.35ms，0 次命中。

这次样本上交替模式略快，大约 15%。两者都扫完整个缓冲。字面量要多写三万个行号，0 命中的交替少了这部分写回，不能把这点差距说成交替更便宜。

## 汇编

没有手写汇编。

release 基准二进制里，位图 `next_from` 被内联进 `filter::main`。空字跳转是：

```text
tzcnt  (%r8,%rdi,8), %rcx
cmp    $0x40, %rcx
jb     <found>
inc    %rdi
cmp    %rdi, %rsi
jne    <loop>
```

空字的 `tzcnt` 得到 64，比较之后整字前进。`tzcnt` 前有一条 `mov $0x40, %ecx`，对 `tzcnt` 是多余的（它总会写下目标寄存器），但不是空字路径上的空洞。第一个字用 `shr`/`shl` 掩掉 `pos` 之前的位，然后同样 `tzcnt`。

100 万行、1% 选择率的整段 `next_from` 是 75.4µs，约 7.5ns/命中。循环已经是「读一个字、tzcnt、和 64 比、下标加一」。手写 `test/jz` 顶多在空字上少一次比较，去不掉 `black_box` 带来的栈上往返，也改变不了和 sorted（258µs）、scan（305µs）的差距。源码继续用可移植的 `u64::trailing_zeros`，没有加 `target-feature`。没有一条能稳定赢的手写序列，所以不加汇编。

## 基数改用运行时 popcnt

`next_from` 不动。`from_words` 的求和改了。

`explore/popcnt-count` 在同一台 i5-14500 上、默认 release（没有 `+popcnt`）里看到：`u64::count_ones` 被编成 SSE2 SWAR（`psrlw` / `pand` / `psadbw`），不是 `popcnt`。15625 个 word 的求和，10% 和 50% 上 `_popcnt64` 比 SWAR 快 54% 以上，两次运行都超过事先定的 15%。手写 `popcnt rcx, rcx` 也更快，但比 intrinsic 省不了那一次搬寄存器，不采用。

最初的主线在 `is_x86_feature_detected!("popcnt")` 为真时用 `_popcnt64`，否则仍用 `count_ones`。不给整个 crate 加 `target-feature=+popcnt`。

## Xeon Platinum 8573C 上的向量基数

`BitmapCandidates::from_words` 和公共算子 `popcount_words` 使用同一分派。少于 64 个 word 时优先使用 POPCNT；更大的位图在支持 AVX-512VPOPCNTDQ 时使用 `vpopcntq`，缺少该扩展仍走 POPCNT 或可移植计数。宽路径读完整的 64 字节块，在 Rust 中累加剩余的 0 至 7 个 word。AVX 代码在返回时执行 `vzeroupper`。

正反序各两轮，输入相同，分别调用独立保留的 `popcount_words_narrow` 和 `popcount_words_avx512`。8 个 word 时窄路径中位耗时 5.66 ns，宽路径 13.58 ns；64、65、128、512、15,625 个 word 上，四轮都是宽路径较快。100 万 bit 的 15,625 个 word 上，逐轮窄/宽耗时比的中位数为 3.28。8 MiB 输入的中位数为 1.51，但宽路径只领先两轮；64 个 word 的阈值在更大的、受内存带宽影响的输入上仍属外推。

`review/isa/popcount-v2-1.json` 至 `popcount-v2-4.json` 记录最终向量实现。较早的 `popcount-1.json` 至 `popcount-4.json` 测量的是原型，原型在 ZMM 指令之后没有清理向量上半部，8 个 word 耗时中位数为 273 ns。用 `LOGBAT_POPCOUNT_AB=ab` 或 `ba` 选择顺序，`LOGBAT_POPCOUNT_REPORT` 指定输出，运行 `cargo bench -p logbat-filter --bench popcount --locked` 可复测。[原始结果](../../review/isa/)
