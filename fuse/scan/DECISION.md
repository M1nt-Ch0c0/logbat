# 顺序重滤（对照）

`poll` 在已经设过条件时从文件偏移 0 整段重扫并重滤，不是只处理新尾巴。最后一行若被追加字节拼长，按新的行内容重新判断。半行和跨窗口的 CR+LF 用 `scan_scalar` 的 `ScanState`（窗口从半行起点续上，行尾的 CR 留在窗口里）。文件变短返回 `Shrunk`。

磁盘文件是正文权威副本。过滤和建索引都在不超过 `payload_limit` 的 `read_at` 窗口上滑动，不把文件读进 `Vec<u8>`。`resident_payload` 只计当前窗口；行索引、级别和命中行号常驻，计入 `index_bytes`。字面量条件用 `parse_baseline` 和 `find_baseline`，与 `recompute` 一致。正则替换字面量条件：`line_kept(级别, 无包含, 无排除)` 且该行命中。纯字面量走 memmem；能抽出必现字面量时先筛再交给 `regex::bytes`（`unicode(false)`）确认；其余直接用引擎。单线程。

正确性：`cargo test`（`check_fuse`，预算 64KiB）通过。竞速：`cargo run --release --bin race` 通过后才写入 `data/results.json`。

## 得分

`score_ns` = open + 五次字面量过滤 + 一次正则 + 三次窗口 + 一次 poll。

| 项 | ns |
| --- | ---: |
| score_ns | 521853075 |
| open_ns | 93433725 |
| filter_ns | 240024968 |
| regex_ns | 56205554 |
| window_ns | 219878 |
| poll_ns | 131968950 |

输入 67166549 字节、929715 行。`index_bytes` 27262976。`resident` 57864（预算 8388608）。`threads` 1。这是对照数字，不是和另外两套方案比出来的胜负。
