API：`regex_automata::meta::Regex`，按字节语义配置（`utf8(false)`、`unicode(false)`、`utf8_empty(false)`、`MatchKind::LeftmostFirst`）。没有够长的字面前缀时，改用 `regex_automata::dfa::dense::DFA` 逐行扫描，见到匹配就停。

整段搜索：有。模式没有锚点、环视和词边界，最短匹配至少 1 字节，语言不含 LF，并且抽出的字面前缀够长时，对整个文件 `search`。这种匹配穿不过 `\n`，所以不会把相邻两行拼起来。一行确认命中后从行尾继续。若匹配多吃了 CRLF 里的 CR，再用该行内容 `is_match` 复核。其余模式逐行 `is_match`，`^` / `$` 只对这一行，`foo\nbar` 不会因为两行相邻而命中。

64MiB score_ns：133731245
