# mmap：页对齐映射窗口

正文权威副本在磁盘上。`resident_payload` 只计当前映射窗口的字节，不计行起点、内容终点、级别列和 `kept`。

## 窗口

页大小取 `sysconf(_SC_PAGESIZE)`，这台机器是 4096。窗口上限是 `payload_limit` 向下取整到页倍数，不写死成比 64KiB 更大的块：

- `check_follow` 预算 64KiB，上限就是 65536。
- 竞速预算 8MiB，上限就是 8388608。

映射起点按页对齐。长度是 `min(上限, 文件末尾 - 起点)`，所以文件尾巴可以短于一整窗，也不会为了对齐把驻留撑过预算。一行跨在窗口外时用 `pread` 读进临时 `Vec`，公开方法返回前丢掉，不为这一行加大映射。

这次竞速结束时窗口停在文件尾，`resident = 82261`，低于预算 8388608。过滤过程中滑过的是整段 8MiB 窗口，不是始终只映这 80KB。

## poll

只扫新尾巴。已写进行起点的行不会重扫。`ScanState` 留下未完成的半行，以及上一块最后一个字节是不是 CR；下一次开头的 LF 与这个 CR 合成 CRLF（`scan_memchr` 和 `scan_scalar` 共用同一套 `feed` / `finish`）。文件变短返回 `FollowError::Shrunk`。

竞速里这一次追加约 800 行，`poll_ns = 112660`。

## 得分

`follow/mmap/data/results.json`，候选 `mmap`。输入 67166549 字节、929715 行。越低越好。没有超预算，过滤与 `recompute` 一致。

| 项 | ns |
| --- | --- |
| score_ns | 277521468 |
| open_ns | 67256724 |
| filter_ns | 209601530 |
| window_ns | 114647 |
| random_ns | 435907 |
| poll_ns | 112660 |

`index_bytes = 16894851`（行起点、内容终点、级别、kept）。`resident = 82261`。
