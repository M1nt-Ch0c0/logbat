# 增量跟读

单线程。磁盘是正文权威副本。行界、级别、命中行号常驻；`read_at` 窗口等于 `payload_limit`（正确性 64KiB，竞速 8MiB），调用返回后不留映射，`resident_payload` 为 0。不把文件读进一个 `Vec<u8>`。

## poll 重做哪些行

已完成的行（有 LF 或 CRLF，内容没被这次追加改到）不读、不重滤，命中行号原样留下。

只重做两类：

1. 未完成的最后一行。`scan_scalar(..., eof=false)` 留下的 `ScanState.partial_start` 指向它，索引里它的 `terminator_len` 是 0。`poll` 先把它从行索引和命中里拿掉，再用这块状态只扫新增字节。拼长之后重新 `parse_baseline` 并按当前条件判定，命中可能从无到有，也可能反过来。文件若以 CR 结尾，`prev_was_cr` 为真；下一次读到的 LF 和这个 CR 合成 CRLF，CR 不进正文。
2. 新增字节里新出现的完整行，以及扫完后仍然没有换行的新半行。按同样的规则追加进命中，不回头改更早的行。

字面量和正则走同一条判定。正则不会因为换了引擎就把全文件再滤一遍。

换 `set_filter` 或 `set_regex` 不是这条增量路径：先把变长的尾巴补进索引，再按预算滑动窗口把当前文件每一行重滤。字面量用 `parse_baseline` 和 `find_baseline`，和 `recompute` 一致。正则是 `line_kept(级别, 无包含, 无排除)` 并且这一行命中：纯字面量走 memmem；有必现前缀或后缀就先筛再确认；其余用 `regex::bytes`，`unicode(false)`。`^` / `$` 打在单行内容上，`foo\nbar` 不能跨行。

竞速输入被截到换行，没有半行。这次 `poll` 只处理追加的 800 行。

## 分数

`fuse/incremental/data/results.json`，release（opt-level=3，lto=thin，codegen-units=1），单线程。输入 67166549 字节、929715 行。索引 9673414 字节，resident 0，预算 8388608。

| 项 | ns |
| --- | ---: |
| open | 94646537 |
| filter（五次） | 231977002 |
| regex | 27417561 |
| window（三次） | 179899 |
| poll | 165098 |
| **score_ns** | **354386097** |
