# 日志内核契约

## 1. 范围

本文约定字节扫描、解析、匹配、过滤和行索引的行为。[共享类型与测试向量](../crates/logbat-types/src/lib.rs)定义接口和边界用例。桌面端的分页、跟随与导出见[日志会话](backend.md)。

## 2. 字节与偏移

输入是 `&[u8]`，扫描和匹配可处理非 UTF-8 字节。所有绝对偏移均为 `u64`，区间采用半开形式 `[start, end)`。每条物理行独立成一条记录，堆栈续行也各自计数。

`content` 不含终结符。`terminator_len` 取 0（无终结符）、1（LF）或 2（CRLF）。裸 CR 属于正文。

## 3. 错误

解析失败返回 `ParsedLine::raw`，`content` 保留整行原始区间，其余字段清空。越界、区间倒序、空匹配词、行界不连续或单行超过紧凑索引表示范围时返回 `Error`。

## 4. 换行扫描

[扫描器](../crates/logbat-scan/src/lib.rs)按 `ScanFn` 约定处理输入。每次调用以 `base` 作为当前块首字节的绝对偏移，把已完成的行追加到 `out`。

- 只在 LF 处断行，保留空行。若 LF 前是 CR，两个字节同属终结符。
- 块尾没有 LF 时，`partial_start` 保留当前行起点。跨块的行可延续任意多个块。
- `prev_was_cr` 表示上一块最后一个字节是 CR。此时 `base > 0`，下一块以 LF 开头就按 CRLF 处理。
- 到达 `eof` 时输出未结束的尾行，终结符长度为 0。未配对的末尾 CR 保留在内容中。

`scan_dispatch` 负责运行时分派，`scan_scalar` 提供标量基线。边界用例见 `logbat_types::scan_cases()`。

## 5. threadtime 解析

[解析器](../crates/logbat-parse/src/lib.rs)接收起始偏移和去掉终结符的行。结构字段使用 ASCII，消息和标签允许任意字节。

```text
DATE   = YYYY "-" MM "-" DD | MM "-" DD
TIME   = HH ":" MM ":" SS "." DIGITS
行     = DATE " " TIME SP+ PID SP+ TID SP+ LEVEL SP+ TAG SP* ":" SP* MESSAGE
```

- `YYYY` 四位，`MM`/`DD`/`HH`/`MM`/`SS` 两位。位数不对即坏行。
- `DIGITS` 是 1 到 9 位。0 位或 10 位以上是坏行。`frac` 存这个整数，`frac_digits` 存位数。
- 月 1..=12，日 1..=31，时 0..=23，分秒 0..=59。不检查日历（2 月 31 日仍算合法）。
- `SP` 只是 `0x20`。制表符不能当分隔符。
- `PID`/`TID` 是无符号十进制，至少 1 位，数值必须放进 `u32`。前导零允许，`0007` 的值是 7。
- `LEVEL` 是单个字节，只认 `V D I W E F S`。小写不是合法级别。
- `LEVEL` 和标签之间至少一个空格。`I:tag` 这种没有空格的形式是坏行。
- 标签从级别后的空格结束处开始，到之后第一个 `:` 之前，再去掉尾部 `0x20`。标签内部的空格算标签（`Test2 test`）。标签可以为空。
- `:` 之后的 `0x20` 不算消息。消息不去掉尾部空格，可以为空，可以再包含 `:`。
- 不分配 `String`。标签和消息只返回 `ByteSpan`。

`parse_baseline`、`parse_table`、`parse_swar` 和 `parse_chosen` 的全部字段应一致，包括解析失败的行。基准用例见 `logbat_types::parse_cases()`。

## 6. 字面匹配

[字面量匹配](../crates/logbat-match/src/lib.rs)按字节查找子串。`bar` 能匹配 `foobar`，`aa` 在 `aaaa` 中有三个重叠的命中。结果按起点升序追加，每个区间为 `[base + i, base + i + needle.len())`。

`ascii_case_fold` 只折叠 ASCII 大小写字母，其他字节保持原值。空匹配词返回 `Error::EmptyNeedle`，不会追加结果。测试向量见 `logbat_types::match_cases()`。

## 7. 过滤集合

一行是否保留由 `logbat_types::line_kept` 定义。

- `LevelFilter::at_least` 保留未解析行，以及 V..=F 里不低于阈值的级别。S 和 Other 不在这个阶梯里。
- 包含项为空则不加包含约束；非空时命中任意一项即满足（OR）。
- 排除项命中任意一项即丢弃（OR）。
- 这里的包含与排除针对整行内容，按列组合条件由视图层处理。

[过滤集合](../crates/logbat-filter/src/lib.rs)支持顺序标记、升序去重的 `u32` 行号和位图三种表示。它们都实现 `CandidateSet`，支持交集、并集和差集。越界行号的 `contains` 返回 false。`next_from(pos)` 查找大于等于 `pos` 的首个命中，`collect_range` 按升序收集半开区间中的命中。

正则匹配使用 `regex::bytes` 并关闭 Unicode，不支持反向引用和环视。

## 8. 行索引

[行索引](../crates/logbat-index/src/lib.rs)从 `&[LineSpan]` 构建。若行界不单调或相邻行没有按 `next_start` 衔接，返回 `Error::BadLine`。偏移落在终结符内时仍属于当前行，到达流末尾即越界。

`AosIndex` 逐行保存区间，`SoaIndex` 分别保存起点和终结符长度。默认的 `ChunkedIndex` 每块使用 `u64` 基址和 `u32` 差分，支持超过 4 GiB 的绝对偏移。单行跨度超过 `u32::MAX` 时返回 `Error::GapTooWide`。

## 9. 视图与输入

- [格式解析](../crates/logbat-format/src/lib.rs)按列切分，最后一列保留剩余正文。非法 UTF-8 行保留为一列，显示时使用替代字符。
- [视图过滤](../crates/logbat-view/src/lib.rs)同时检查显示、隐藏、列、进程和级别条件。隐藏优先。列条件之间取交集，缺列时该条件不命中。
- [输入](../crates/logbat-ingest/src/lib.rs)在追加时保留已有书签。跟随文件时需要区分原文件增长、截断和同路径下的文件替换。
- [文件窗口](../crates/logbat-fuse/src/lib.rs)在正文预算内读取数据。跨窗口的行和末尾未完成的行也要覆盖。

## 10. 测试与基准

用固定种子 `SEED_DIFF` 验证候选实现与独立期望一致。测试覆盖空输入、未对齐起点、SIMD 尾部、跨块 CRLF、坏行和超过 4 GiB 的偏移。专用指令路径保留标量回退。

基准使用 `SEED_BENCH` 生成相同的输入，记录 CPU、编译选项、数据量、实际执行路径、分配量和吞吐。扫描与匹配另测 64 B 和 4 KiB 的延迟。可用 `cargo bench --locked -p logbat-scan --bench scan` 复测扫描。默认报告保存在 `target/bench-results/`，仓库中的 `data/results*.json` 保留作历史参考。

[实现选型与实验记录](archive/README.md) · [验收方法](testing.md)
