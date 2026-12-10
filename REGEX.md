# 正则竞速

裁判在 `crates/logbat-regex`。一行内容是一个 haystack，终结符不算进去。结果必须和 `regex_line_hits` 相同：Rust `regex`，`unicode(false)`，不是 Java 正则。

`^` / `$` 是这一行的首尾。`foo\nbar` 不能跨行命中。无效模式要返回非空错误。

禁止按模式字符串写死分支。语法上是纯字面量时改走 memmem，可以。

得分是 64MiB 上全部模式（含 `hidden_pattern`）的搜索时间之和。编译时间不计入。8MiB 只作记录。

三套方案各自写在 `regex/line`、`regex/prefilter`、`regex/automata`，不要改 `crates/`。

## 胜者：字面量预筛

三套都通过了 `check_rex`（含隐藏模式，以及 `foo\nbar` 不跨行）。主线上把 release 二进制再各跑了一遍，机器上没有别的竞速在编译。Intel i5-14500，WSL2，rustc 1.100.1，`opt-level=3`、thin LTO。64MiB、928915 行，得分是搜索时间之和，编译不计入。

| 方案 | 第一次 | 第二次 |
| --- | ---: | ---: |
| 字面量预筛 | 135.5 ms | 83.3 ms |
| regex-automata | 176.8 ms | 212.0 ms |
| 逐行 regex | 235.9 ms | 未再跑 |

定为 `regex/prefilter`。两次都比自动机快，也都比逐行对照快。WSL2 上同一套可以差几十毫秒，所以不把 83 ms 当成稳定吞吐，只采用「预筛更快」这个方向。它没有按比赛字符串写分支：纯字面量走 memmem，交替的字面量各扫一次再合并行号，两个字面量之间的间隔按距离确认，抽不出字面量的纯字节类重复逐行扫连续段，其余才退回 `regex::bytes`。

自动机留在 `regex/automata`。有字面前缀时它会对整段文件搜索，没有时用密集 DFA 逐行早停。正确，但这次没有超过预筛。逐行 `regex` 只作对照。
