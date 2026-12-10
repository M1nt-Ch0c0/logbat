# 逐行 regex 对照

这是对照，不是更快的引擎。每一行内容单独交给 `regex::bytes::RegexBuilder`（`unicode(false)`），大小写不敏感只按参数打开。

64MiB 的 `score_ns` 是全部模式的搜索时间之和，不含编译：245596553 ns。同一次测量里编译是 388007 ns，不计入得分。

机器和 rustc 从 `data/results.json` 抄：

- cpu_brand: Intel(R) Core(TM) i5-14500
- target: x86_64-unknown-linux-gnu
- os: linux
- opt_level: 3
- rustflags: （空）
- rustc: rustc 1.100.1 (20ddd0171 2026-11-25)
