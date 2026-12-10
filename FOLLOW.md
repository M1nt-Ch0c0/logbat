# 大文件和跟读

裁判在 `crates/logbat-follow`。磁盘上的文件是正文的权威副本。

`resident_payload` 只计日志正文的缓存或当前映射窗口，不计行索引、级别列、过滤结果。每个公开方法返回之后不得超过预算。调用中可以临时读一行进调用方的 `Vec`，返回前放下。块大小必须能放进预算，不能写死成比 64KiB 还大的最小块。

历史行要还能读到，靠换入换出，不是丢掉。文件只追加、不轮转。变短时 `poll` 返回 `Shrunk`。测试不发 inotify，只调用 `poll`。半行和跨 poll 的 CR+LF 与 `scan_scalar` 一样。过滤和 `recompute` 一样。这次不比解析，用现成的 `parse_baseline` / `find_baseline` 即可。

`check_follow` 的预算是 64KiB，文件比它大。竞速约 64MiB，预算 8MiB。得分是打开 + 五次过滤 + 三次窗口 + 256 次随机读行 + 一次 800 行跟读。超预算或结果不对出局。

三套方案各自写在 `follow/mmap`、`follow/lru`、`follow/sparse`，不要改 `crates/`。
