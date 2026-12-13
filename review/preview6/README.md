# Preview 6 导出与分页复测

在 Linux x86-64 上用同一份百万行样本对比 Preview 5 和 Preview 6。切到 INFO 及以上后，导出 687,470 行正文，再按固定种子随机取 50 页，每页 512 行。两版均先预热一轮，再交替先后顺序测五轮。使用 Rust 1.85.1 release，两个进程均限制在逻辑 CPU 0、1。每次请求从开始写入桌面桥接进程到读完标准输出响应，包含进程间通信。导出包含写入临时文件和最终文件替换。客户端画面刷新及 Python 解析、校验耗时另计。

| 测量项 | Preview 5 | Preview 6 | 耗时减少 |
| --- | ---: | ---: | ---: |
| 筛选结果导出正文，五轮中位数 | 185.685 ms | 107.695 ms | 42.0% |
| 单次随机取页，每轮取中位数再取五轮中位数 | 3.290 ms | 2.578 ms | 21.6% |

两版每轮均逐字节核对完整导出文件和所有分页回复。导出大小均为 10,144,590 字节。正文导出按索引页遍历，避免为每一行重复定位。分页时复用计量 JSON 转义字节数的缓冲区，原文、分列字符串和整页数据直接移交响应。另用回归测试检查落盘和滚动淘汰后的四种范围导出，及含 NUL、损坏 UTF-8 和跨 4 KiB 边界长行的分页续读。

[原始数据与摘要](results.json) · [对照程序](compare.py)

从仓库根目录运行，需 Python 3.10+、Rust 1.85.1、Git 及 taskset。按本机可用逻辑核调整 CPU 列表。

```sh
set -eu
tmp=$(mktemp -d)
mkdir "$tmp/old"
git archive v0.1.0-preview.5 | tar -x -C "$tmp/old"
(cd "$tmp/old" && cargo build --release --locked -p logbat-session --bin logbat-bridge)
cargo build --release --locked -p logbat-session --bin logbat-bridge
python3 acceptance/fixtures.py prepare "$tmp/fixtures" --large
taskset -c 0,1 python3 review/preview6/compare.py "$tmp/old/target/release/logbat-bridge" \
    target/release/logbat-bridge "$tmp/fixtures/1m.log"
```
