# 分块 LRU

磁盘文件是正文权威副本。`read_at` 只读固定块，LRU 里所有块的字节数就是 `resident_payload`。行起点、终结符长度和级别常驻，不算正文。

## 块大小

`choose_block_size` 取不超过 `min(payload_limit, 64KiB)` 的最大 2 的幂。预算为 0 时不留缓存，64KiB 只当作一次性读取长度。

不把块写死成 1MiB：`check_follow` 的预算只有 64KiB，更大的最小块放不进去。64KiB 预算因此只有 1 块。竞速预算 8MiB 时块仍然是 64KiB，缓存最多 128 块；随机读一行不会拖进整兆字节。文件尾块按实际字节数计，所以驻留可以略小于预算。

这次 release 结束时 `resident = 8380757`，预算 `8388608`。差出来的是变长之后的短尾块，不是超限。

## poll

只读 `[已扫长度, 新长度)`。已经建好的前缀不重读；尾块若之前因文件较短而读短了，会按新长度重读这一块。半行留在 `ScanState` 里：块尾的 CR 先不判，下一次若以 LF 开头就合成一个 CRLF，CR 不进正文。文件变短返回 `FollowError::Shrunk`，不改索引。

800 行追加的 `poll_ns` 是 122523（约 0.12ms）。打开整份 64MiB 要 65ms，所以这次跟读没有把文件再扫一遍。

## 得分

`cargo run --release --bin race`，`opt-level=3`、`lto=thin`、`codegen-units=1`。单线程，没有 rayon，没有 AVX-512。输入 67166549 字节、929715 行。

| 项 | ns |
| --- | ---: |
| score_ns | 285571650 |
| open_ns | 65824244 |
| filter_ns | 217021926 |
| window_ns | 50468 |
| random_ns | 2552489 |
| poll_ns | 122523 |

过滤占大头：五次 `set_filter` 里有四次要用 `find_baseline` 再看全文，级别已经否掉的行不再读正文。打开时扫一遍换行并 `parse_baseline`，级别列留下来，后面的过滤不再解析。原始记录在 `data/results.json`。
