# LogNote 1.2 发布包对照

[逐轮原始数据](lognote.csv)来自 [LogNote 1.2 的 issue #26 修复版](https://github.com/cdcsgit/lognote/releases/tag/1.2)。两份输入、十轮进程均通过独立 Python 参考实现校验。40 万行切到 I 级及以上后保留 274,988 行，100 万行保留 687,470 行。每轮校验全部筛中行的原始行号及顺序、首屏 200 行与 100 次随机翻页的行号和七列文本摘要。

| 输入 | 七列首屏 ms | 完整打开 ms | I 级发布 ms | 随机 20 行 P50 / P95 μs |
| --- | ---: | ---: | ---: | ---: |
| 40 万行 | 543.00 | 542.32 | 87.35 | 7.18 / 9.91 |
| 100 万行 | 1,384.85 | 1,384.73 | 146.58 | 8.12 / 11.86 |

各列取五轮中位数。随机页先按每轮的 100 次测量计算第 50、95 个有序样本，再取五轮中位数。40 万行筛选耗时范围 41.32–139.94 ms，100 万行为 90.10–182.20 ms。

## 计时边界

- Linux 6.18.64 x86-64，共享的 AMD EPYC 9V45 虚拟机，限定逻辑 CPU 0、1。OpenJDK 21.0.13 使用 `-Xms96m -Xmx1536m`，通过 Xvfb 初始化真实 Swing 分栏模型。每轮启动新 JVM，先完整预热同一输入一次，然后清空模型重开。进程启动、绘制和摘要校验不计时。
- [Java 驱动](../lognote-session/ModelBench.java)从请求打开起，分别计至全文模型加载返回和取齐前 200 行的七列文本。等待未过滤模型就绪后，各轮分别延迟 0、25、50、75、90 ms，再测从请求 I 级至收到正确行数的 `EVENT_FILTERED` 事件。筛选包含后台轮询等待。随后按固定种子随机取 100 页，每页至多 20 行。LogNote 读取已存好的字段字符串。
- [Rust 驱动](../lognote-session/session.rs)的首屏也包含短行补全原文。完整打开计至等待线程观察到提交。筛选计至可读的新修订返回。随机页读取包括生成字段。默认传入 `--budget 256`，即主内存预算 256 MiB，驱动将工作预算设为其一半。产品默认工作预算为 32 MiB。预算与 JVM 堆上限含义不同。
- [复跑脚本](lognote.py)按引擎整批分别运行，与过去交替运行的样本分开记录。[校验程序](../lognote-session/pairs.py)在每轮计时之外计算期望结果。CSV 时间单位为纳秒。

## 复跑

从仓库根目录执行，需要 Python 3、JDK 21、Xvfb、xauth、curl 和 unzip。以下命令在临时目录隔离配置并核验发布 JAR 的 SHA-256。

```sh
bench=$(mktemp -d)
python3 acceptance/fixtures.py prepare "$bench/input" --large
curl -fL -o "$bench/release.zip" https://github.com/cdcsgit/lognote/releases/download/1.2/LogNote-1.2-fix_issue_26.zip
unzip -p "$bench/release.zip" 'LogNote-1.2-fix_26/LogNote.jar' > "$bench/LogNote.jar"
xvfb-run -a taskset -c 0,1 python3 -B review/preview5/lognote.py --jar "$bench/LogNote.jar" --fixtures "$bench/input" --output "$bench/lognote.csv"
```

可按[会话驱动编译说明](../lognote-session/README.md#复跑)编译对应版本的 `session.rs`，将可执行文件放在 `$bench/session`，再运行下列命令。两端使用同一份样本和相同的 CPU 列表。

```sh
taskset -c 0,1 python3 -B review/preview5/lognote.py --session "$bench/session" --fixtures "$bench/input" --output "$bench/logbat.csv"
```
