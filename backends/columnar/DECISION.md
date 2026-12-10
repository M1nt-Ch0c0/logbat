# 列式过滤

日志本体一份 `Vec<u8>`，不按行分配 `String`。行界是 `u64` 起点（末尾多一个流末尾哨兵）加 `u8` 终结符长度。建索引时用 `scan_dispatch` 切行、`parse_chosen` 取级别，每行留一个字节：`0` 是未解析行，`1..=7` 是 V..=S 的严重度。单线程。没有 AVX-512。

## 哪一次过滤没有碰消息文本

竞速五次里的第二次：`LevelFilter::at_least(Warn)`，包含项和排除项都是空的，`ascii_case_fold` 为 false。`set_filter` 只走 `keep_by_level`，读级别列、写保留行号，不读日志缓冲。

其余四次先用级别丢掉不行的行，字面量只扫活下来的行。包含项是 OR，排除项是 OR，和 `line_kept` 一致。ASCII 折叠只处理 `A-Z`/`a-z`，不是 Unicode casefold。

## 追加

已经换行的行不重算级别。最后一行没有换行时，只丢掉这一行，用 `ScanState` 把新字节拼上去再解析。缓冲以 CR 结尾、追加以 LF 开头时，`prev_was_cr` 把跨边界的 CR+LF 收成一行。

## 64MiB

`race_buffers(64<<20)` + `run_race`，名称 `columnar`。一次测量，查找不进总分。

| 项 | ns |
| --- | --- |
| build_ns | 53410372 |
| filter_ns | 71069857 |
| window_ns | 6412 |
| append_ns | 83782 |
| score_ns | 124570423 |
| lookup_ns（不计分） | 7548432 |

索引字节 `9297158`（追加 800 行之后）。不含日志缓冲，也不含过滤结果 `kept`。构成是起点 `u64`（行数 + 1）、终结符 `u8`、级别 `u8`。原始行数 928915，追加后 929715。线程数 1。

## 8MiB

`score_ns` 14592412（build 5964696，filter 8490939，window 4676，append 132101）。索引字节 1169018。

## 没留下的做法

把活行拷进一块再做整段 `memmem`：拷贝比按行 `memchr` 贵，64MiB 总分更高。手写 SWAR 锚点也慢于 `memchr`。
