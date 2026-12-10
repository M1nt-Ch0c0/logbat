# 正则竞速

裁判在 `crates/logbat-regex`。一行内容是一个 haystack，终结符不算进去。结果必须和 `regex_line_hits` 相同：Rust `regex`，`unicode(false)`，不是 Java 正则。

`^` / `$` 是这一行的首尾。`foo\nbar` 不能跨行命中。无效模式要返回非空错误。

禁止按模式字符串写死分支。语法上是纯字面量时改走 memmem，可以。

得分是 64MiB 上全部模式（含 `hidden_pattern`）的搜索时间之和。编译时间不计入。8MiB 只作记录。

三套方案各自写在 `regex/line`、`regex/prefilter`、`regex/automata`，不要改 `crates/`。
