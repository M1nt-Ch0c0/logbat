# 分片映射

文件按字节区间切成片，片界对齐到 LF 之后，一行不会被切进两片。半行和跨 poll 的 CR+LF 用 `ScanState`：未结束的最后一行（终结符长度 0）在下次 `poll` 从该行起点重扫，这样块尾的 CR 能和后补的 LF 合成 CRLF，不会把 CR 留在正文里。

同时映射的只有各线程的 `read_at` 窗口，不把整文件放进 `Vec<u8>`。调用返回后窗口丢掉，`resident_payload` 为 0。行起点、终结符、级别和命中行号常驻，算进 `index_bytes`，不算 payload。

## 线程

预算记为 `B`。文件长度不超过 `B` 时只有一片，`threads()` 为 1，这一片可以用满 `B`。超过 `B` 时片窗口缩到 `B/8`，线程数是 `min(8, ceil(len / (B/8)))`，同时存在的窗口之和不超过 `B`。用 `std::thread`，不用 tokio，也不用 rayon。

竞速文件约 64MiB，预算 8MiB，实际用了 **8** 个线程，每片窗口 1MiB。正确性预算 64KiB 时窗口是 8KiB，4000 行的输入同样会切成多片。

## poll 重滤

不整文件重滤。已结束的行内容不会变，只重做未完成的最后一行，再加上新尾巴，然后把命中接到已有结果后面。换条件（`set_filter` / `set_regex`）仍是整段并行重滤。

这次竞速初始文件截在换行上，没有半行（`partial=0`）。`poll` 重滤了 **800 行、57727 字节**，没有重读前面的片。

## 过滤

字面量和 `recompute` 同一条规则：`parse_baseline` 取级别，`line_kept` 决定去留。包含项、排除项在不折叠时用 memmem 判断是否出现（和 `find_baseline` 的存在性一致）；ASCII 折叠走 `find_baseline`。只有级别、没有字面量时不读正文。

正则替换字面量条件：`line_kept(级别, 无包含, 无排除)` 并且这一行内容命中。`regex::bytes`，`unicode(false)`，`^` `$` 是行首行尾，按行喂 haystack，所以 `foo\nbar` 不能跨行。无效模式返回 `FuseError::Regex`，文本用编译错误，空的话填 `invalid pattern`。不按比赛字符串写分支：HIR 上是纯字面量就 memmem；能抽出长度至少 2 的必现字面量就先筛再确认；其余逐行正则。`Caught.*window` 走 Caught 和 window 两个必现字面量。

## 得分

release：`opt-level=3`、`lto=thin`、`codegen-units=1`。Intel i5-14500，WSL2，rustc 1.100.1。输入 67166549 字节、929715 行。`resident=0`，`index_bytes=9673406`，`threads=8`。

| 项 | ns |
| --- | ---: |
| score | 73825456 |
| open | 20871083 |
| filter（五次） | 41740877 |
| regex | 10233933 |
| window（三次） | 325515 |
| poll | 654048 |
