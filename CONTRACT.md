# logbat 契约

本文件是共享语义。实现可以换，这些规则不能换。`logbat-types` 里的类型、规范性向量和 `line_kept` 是这份契约的机器可读部分。只有 lead 改它们。

行为参考是 [cdcsgit/lognote](https://github.com/cdcsgit/lognote) 的 logcat 默认格式和 show/hide/level 过滤（只读，不改上游，不移植界面）。

## 1. 范围

只做库。不做界面、产品 CLI、服务、业务编排，也不改 lognote。基准程序是 `cargo bench` 的 harness，不是产品入口。

Windows x86-64 的 i5-14500（AVX2）是既有性能参考机。库保留可移植标量路径；同一个通用二进制按运行时可用的指令子集和算子的实测负载选择实现。CPU 支持额外指令时仍可测试较窄的内核。每个专用内核必须先通过与标量相同的语义裁判，再单独计时，并记录 CPU、实际执行的路径和输入大小。

## 2. 字节与偏移

- 输入是 `&[u8]`。扫描和匹配不要求 UTF-8。
- 偏移是绝对 `u64`（`ByteOffset`）。禁止用 `u32` 保存绝对偏移。超过 4 GiB 不得截断。
- 区间一律半开 `[start, end)`。
- 一行的 `content` 不含终结符。`terminator_len` 只允许 0、1（LF）、2（CRLF）。
- 裸 CR 不是换行，算进行内容。logcat 用 LF，Windows 编辑过的文件用 CRLF。
- 物理行就是一条记录。不把堆栈续行拼进上一条消息。

## 3. 错误

坏日志行不是错误。解析失败返回 `ParsedLine::raw`，`content` 仍是整行原始区间，其余字段清空。禁止半解析。

`Error` 只用于调用方违反契约：越界、倒序区间、空 needle、索引构建时行界不合法、紧凑布局遇到单行跨度超过 `u32::MAX`。库路径不对坏输入 panic。`debug_assert` 只用于内部不变量。

## 4. 换行扫描

各候选共用类型别名 `ScanFn`：

```text
fn(base, buf, state, eof, out) -> ScanState
```

`base` 是 `buf[0]` 的绝对偏移。完成的行追加到 `out`，不要替换 `out` 里已有的元素。

规则：

- 只在 LF 处断行。LF 前一个字节如果是 CR（包括上一块的最后一个字节，见 `prev_was_cr`），终结符长度是 2，CR 不属于 `content`。
- 块尾没有 LF 时，不把半行发出去。`partial_start` 记这行起点。
- 块尾是 CR 时，先不决定它是不是 CRLF。`prev_was_cr = true`，这行仍算未完成。
- `eof == true` 时，把未完成的行以 `terminator_len = 0` 发出去。此时若最后一个字节是尚未配对的 CR，CR 算内容。
- 空行要保留。禁止为了速度跳过空行或中间行。
- 不设行长上限。一行可以跨很多块。
- `prev_was_cr == true` 蕴含 `base > 0`，且 `base - 1` 处是 CR。

规范性用例：`logbat_types::scan_cases()`。另须覆盖：短输入（0、1、2、3 字节）、未对齐起点、SIMD 宽度的尾部、超过缓存的输入。

必须导出：

- `scan_scalar`
- `scan_memchr`（`memchr` crate 找 LF，CRLF 判定仍按上面的规则）
- `scan_avx2`（没有 AVX2 或不是 x86-64 时结果仍正确，可以回退标量）
- `scan_dispatch`（`OnceLock` 或等价物，检测一次）
- `scan_dispatch_detect_every_call`（每次调用都做运行时检测，专供测量检测成本）

## 5. threadtime 解析

签名（`ParseFn`）：`fn(base, line) -> ParsedLine`。`line` 是不含终结符的内容。

文法（全部是 ASCII 结构；消息和标签内部可以是任意字节）：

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

快路径和慢路径必须全字段相等，包括坏行。

必须导出：`parse_baseline`、`parse_table`、`parse_swar`、`parse_chosen`。后三个至少两种得是不同算法，不能只是改个名字。

规范性用例：`logbat_types::parse_cases()`，`base = 100`。

## 6. 字面匹配

签名（`FindFn`）：

```text
fn(base, hay, needle, ascii_case_fold, out) -> Result<(), Error>
```

- 子串搜索，不是单词边界。`bar` 命中 `foobar`。
- 报告每一个起始位置，允许重叠。`aa` 在 `aaaa` 里有 3 处。按起点升序追加。
- 命中区间是绝对偏移：`[base + i, base + i + needle.len())`。
- `ascii_case_fold` 只折叠 ASCII `A-Z`/`a-z`。`>= 0x80` 的字节按原值比较。这不是 Unicode casefold，文档和基准 notes 里必须写明。
- 空 needle 返回 `Err(Error::EmptyNeedle)`，不追加命中。
- 单词串和多词串是同一语义的两类输入：needle 不含 `0x20`，或含至少一处 `0x20`。分开测，不要合成一种“短语语法”。

必须导出：`find_baseline`、`find_memmem`、`find_specialized`、`find_chosen`。大小写不敏感时，`memchr::memmem` 没有直接的 ASCII-fold API，可以预处理或另写比较器，但敏感路径要用 `memchr::memmem`。

规范性用例：`logbat_types::match_cases()`。

## 7. 过滤集合

一行是否保留由 `logbat_types::line_kept` 定义，与 lognote 的阈值过滤对齐：

- `LevelFilter::at_least` 保留未解析行，以及 V..=F 里不低于阈值的级别。S 和 Other 不在这个阶梯里。
- 包含项为空则不加包含约束；非空时命中任意一项即满足（OR）。
- 排除项命中任意一项即丢弃（OR）。
- 不实现 lognote 的按列 token AND，也不声称兼容 Java 正则。

三种表示都要实现 `CandidateSet`，并提供 `intersect`、`union`、`subtract`（self 且非 other）：

- `ScanCandidates`：顺序扫描（存每个行号的 bool，或等价的紧凑标记）
- `SortedCandidates`：升序 `u32` 行号，不重复
- `BitmapCandidates`：位图

`contains` 对越界行号返回 false。`next_from(pos)` 返回最小的被选中行号且 `>= pos`。`collect_range` 是半开区间，升序。

正则只用 `regex` crate 的 `regex::bytes::RegexBuilder`，`unicode(false)`。这是对照，不是自研引擎，也不是 `java.util.regex`。在 notes 里写明不支持反向引用和环视。纯字面量模式可以和字面匹配对照命中集合，但不要把两者说成正则等价。

选择率至少测 0.1%、1%、10%、50%、90%。操作是：构建、`next_from` 扫完全部命中、`collect_range` 取一段、两种表示求交。

## 8. 行索引

三种布局都实现 `LineIndex`，并且都能从 `&[LineSpan]` 构建。构建时检查单调和 `next_start` 衔接，不合法返回 `Error::BadLine`。

- `AosIndex`：每行一个 `LineSpan`（或等价的结构体数组）
- `SoaIndex`：起点 `u64` 数组 + 终结符长度数组 + 流末尾
- `ChunkedIndex`：每块一个 `u64` 基址，块内用 `u32` 差分。单行跨度超过 `u32::MAX` 时返回 `Error::GapTooWide`，禁止截断。绝对偏移超过 4 GiB 但单行跨度放得进 `u32` 时必须成功。

`line_at_offset` 使用二分或等价的正确查找。落在终结符字节上的偏移仍属于这一行。等于流末尾的偏移是越界。

测量：每百万行索引字节数、构建耗时、随机行号和随机偏移的访问延迟。超过 4 GiB 的测试用合成偏移，不要真的分配 4 GiB。

## 9. 基准

用 `logbat_types::time_ns`、`Sample`、`write_report`。release 配置已经是 `opt-level = 3`、`lto = thin`、`codegen-units = 1`。

- 输入用 `SEED_BENCH`。差分测试用 `SEED_DIFF`。
- 同一算子的候选必须同输出、同语义、同数据。
- 计时区间用 `std::hint::black_box` 包住输入和输出。
- 规模至少包括：64 B、4 KiB、约 8 MiB（超过本机 L2）、约 64 MiB（超过 L3）。索引另测 100 万行。
- 扫描和匹配要报 `short64_ns` 和 `short4k_ns`。
- 分配：快路径报输出 `Vec` 的字节增量；解析快路径应当为 0。索引报 `index_bytes`。
- `dispatch` 字段写明路径。检测成本用 `detect-every-call` 单独一条，不要为了成绩把检测挪出计时后又假装那是冷启动。
- 本地报告写到 `target/bench-results/<crate>/results.json`，各 crate 的 `data/results*.json` 保留为参考记录。字段沿用 `write_report`。
- 串行执行。不要开线程池把延迟摊掉。

有证据再写汇编。先看 release 汇编或 profile，指出具体热点指令序列，再加手写汇编候选，和最好的 intrinsic、成熟库放在同一张表里。不能稳定赢就不要当 `*_chosen`，但把失败实验和原因写进本 crate 的 `DECISION.md`。

## 10. 测试

每个工位：

1. 朴素但正确的基线。
2. 独立期望：规范性向量，外加测试里另一份手写 oracle（不要用基线函数生成期望）。
3. 至少两种有意义的候选，加上基线。
4. 固定种子差分：候选之间、候选对 oracle。
5. 边界：空、短、未对齐、SIMD 尾部、跨块、坏行、超过 4 GiB 的偏移（合成即可）。

`cargo test -p <crate>` 必须通过。不要 `#[ignore]` 掉正确性测试。大输入测试可以缩小到 1 MiB，只要基准仍覆盖跨缓存规模。

## 11. 不许做的事

- 不要改 `crates/logbat-types`、仓库根 `Cargo.toml`、`CONTRACT.md`。缺接口就在 `DECISION.md` 里写请求，不要自己改。
- 不要为了吞吐跳过空行、改重叠规则、或把 ASCII fold 说成 Unicode。
- 不要引入产品 CLI、网络服务、日志采集或对 lognote 的补丁。
- 不要改全局 git 配置，不要推送，不要开 PR。
