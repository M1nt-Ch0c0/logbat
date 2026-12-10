# 串行拼装

这是对照，不是要赢的方案。线程数是 1。机器是 Intel i5-14500，`x86_64-unknown-linux-gnu`，rustc 1.100.1，release `opt-level=3`、thin LTO、`codegen-units=1`。没有开 AVX-512。数字来自 `data/results.json`（64MiB）和 `data/results-8mib.json`（8MiB）。输入是 `SEED_BENCH` 的 threadtime，`race_buffers` 再追加 800 行。

## 结构

日志字节留在一块 `Vec<u8>` 里，行不拷成 `String`。

- 建索引：`scan_dispatch` 对整段做一次切行（`eof = true`）。每行用 `parse_chosen` 只留下级别。行号和偏移用 `DefaultIndex`，也就是 `ChunkedIndex`：1024 行一块，块基址 `u64`，块内 `u32`。
- 过滤：每次 `set_filter` 按行重扫 content，不重建文本。级别用建索引时留下的结果挡住明显不符合的行；字面量每次调用 `find_chosen`。包含项是 OR，排除项是 OR，最后用 `line_kept` 判定。没有对着竞速的五条 needle 做特判。`ascii_case_fold` 只折叠 ASCII `A-Z`/`a-z`，不是 Unicode。
- 窗口：按保留序列取 `LineSpan`。`content` 是缓冲上的区间，不含终结符。
- 偏移：交给 `ChunkedIndex::line_at_offset`。落在终结符上仍属这一行，等于流末尾则越界。
- 追加：字节接到流尾，然后整段重建行表和级别。没有换行的最后一行会和新增数据拼成同一行；跨在边界上的 CR+LF 由整段重扫合成一个终结符。失败则把缓冲截回追加前。

索引字节不含日志缓冲，也不含当前过滤结果 `kept`。公式是 `ChunkedIndex::index_bytes()` 加上每行一个 `Option<Level>`（2 字节）。64MiB 这份在追加 800 行之后是 929715 行：行表 4656755 字节，级别列 1859430 字节，合计 6516185。裁判取 open 和 append 里较大的那个，所以报的是追加后的体积。

## 64MiB

`bytes` 67108822，建索引时 928915 行。第一次过滤留下 136087 行。线程数 1。

| 项 | 纳秒 |
| --- | ---: |
| build | 64358730 |
| filter（五次） | 137531362 |
| window（三次 200 行） | 6913 |
| append（800 行，整段重建） | 56877367 |
| score | 258774372 |

`lookup_ns` 是 4665674（10 万次按偏移找行），不计入 score。过滤最贵，因为每换一次条件都把活下来的行再扫一遍字面量。追加和建索引同一量级，因为追加不做增量，整段重切、重解析、重建 `ChunkedIndex`。窗口只取 200 行，可以忽略。

## 8MiB

`bytes` 8388565，116101 行，索引 819350 字节，线程数 1。build 6144495，filter 18817946，window 7809，append 6583548，score 31553798。lookup 2112623，不计入。
