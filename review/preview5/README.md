# Preview 5 实测

在同一台 Linux x86-64 主机上复测完整客户端分支 `c7365b9`、本版和官方 LogNote 1.2 issue #26 修复包。**40 万行窗口切换到 INFO 及以上，首次捕获正确结果的中位数由 263 ms 降至 148 ms**。LogNote 为 238 ms。随机取页仍有差距。以下区分整窗、会话模型及桌面进程间请求，均为热文件缓存，数值越小越好。

## 整窗操作

在相同 Xvfb 显示器中轮换三者顺序，每轮使用新进程、空配置，窗口 1440 × 900。Logbat 使用 Chromium 156、Python 本地服务和 Rust release 程序，打开包括上传和临时落盘。LogNote 使用真实 Swing 窗口直接打开本机路径。起点为选定文件或切换级别，终点为首次捕获与稳定结果像素完全一致的表格区域。每轮检查两栏计数与第二行原行号。三轮输入均为 400,000 行，筛选后均为 274,988 行。

| 场景，ms | 旧版三轮 | Preview 5 三轮 | LogNote 三轮 |
| --- | --- | --- | --- |
| 确认打开到双栏出现 | 228 / 262 / 293 | 294 / 264 / 321 | 1688 / 1399 / 1280 |
| 切换级别到筛选栏更新 | 273 / 248 / 263 | 148 / 149 / 137 | 270 / 238 / 145 |

打开的中位数从 262 ms 增至 294 ms，未达到 250 ms。前后差值接近一帧抓屏间隔，三次样本不足以判断是否稳定回退。级别筛选三轮均快于旧版。屏幕采样间隔、坐标、哈希和两次操作的完整记录见[原始数据](gui-pairs.jsonl)。窗口数据仅说明这套 Linux 环境，无法外推目标系统 WebView 的绘制延迟。

## 会话模型

Rust 1.85.1 release，256 MiB 会话内存上限。每种输入、每个程序各五轮，每轮先完整预热一次。所有 30 次计时均校验首屏 200 行、筛选全量原行号、100 个随机页的行号和七列文本摘要。百万行筛中 687,470 行。表列五轮中位数，随机页为各轮的分位数再取中位数。两端按引擎分批运行，限定 CPU 0、1。LogNote 的级别筛选包含模型轮询等待。其随机取页直接取已有字段，Logbat 在请求时切列并返回拥有所有权的文本。

| 用例 | 旧版 | Preview 5 | LogNote |
| --- | ---: | ---: | ---: |
| 40 万行完整打开，ms | 22.86 | 22.65 | 542.32 |
| 40 万行级别筛选，ms | 71.97 | 45.41 | 87.35 |
| 40 万行随机取 20 行 P50 / P95，μs | 19.12 / 24.30 | 9.02 / 12.59 | 7.18 / 9.91 |
| 百万行完整打开，ms | 66.25 | 49.70 | 1384.73 |
| 百万行级别筛选，ms | 196.69 | 122.30 | 146.58 |
| 百万行随机取 20 行 P50 / P95，μs | 21.37 / 31.53 | 10.56 / 16.55 | 8.12 / 11.86 |

[旧版](before.csv) · [Preview 5](after.csv) · [LogNote](lognote.csv) · [对照包来源、预算、计时边界和复跑步骤](lognote.md)

## 桌面请求与落盘压力

[桥接驱动](bridge.py)每份文件预热一轮，再跑五轮。计时从写入请求到解析响应，包含进程间传输。全文及正文使用忽略大小写的 `MESSAGE  9999`，校验 40 或 100 条命中的全部原行号。查找使用 `NoSuchWord`，两个方向都要求到末端无命中。结果为各轮中位数，单位 ms。[旧版逐次结果](bridge-before.csv) · [本版逐次结果](bridge-after.csv)

| 用例 | 40 万行旧版 → 本版 | 百万行旧版 → 本版 |
| --- | ---: | ---: |
| INFO 及以上 | 66.7 → 46.6 | 187.5 → 128.4 |
| 清空筛选 | 6.6 → 2.3 | 16.8 → 6.3 |
| 原文筛选 | 224.0 → 44.5 | 484.6 → 119.5 |
| 正文筛选 | 97.8 → 60.7 | 254.4 → 161.3 |
| 正向查找 | 172.7 → 39.2 | 452.8 → 104.3 |
| 反向查找 | 168.8 → 40.2 | 460.3 → 106.7 |

另取前 20,000 行，设 `Storage::Disk` 强制索引和正文都落盘，CPU 2、3。使用简单前缀判断隔离读取开销，每次必须正好访问 20,000 行，交替正反向，预热一轮，记录五轮。正向中位数从 23.46 ms 降到 1.91 ms，反向从 119.18 ms 降到 2.05 ms。临时文件受操作系统缓存影响。[驱动](spill.rs) · [旧版](spill-before.csv) · [本版](spill-after.csv)

## 修复与边界

- 编译视图时决定是否需要字段。原文和内置级别筛选省掉逐行字段数组与额度申请。清空筛选直接复用存活或书签位图。选择级别立即提交，文本输入仍等 130 ms 以合并按键，关闭自动应用时仍需手动提交。
- 向前和向后查找分别沿扫描方向预读。按索引页定位、读取一次，在页内按选定窗格遍历。纯 ASCII 输入直接给已完成 Unicode 大写展开的匹配器供给字符，其他输入保留原来的替换和展开规则。
- 七列分页在栈上暂存字段区间，合并每行工作额度申请。宽表依旧先申请额度。测试覆盖跨页、滚动淘汰、合并书签、游标排他、损坏 UTF-8、中文高亮以及临界字节预算。[读取回归](../../crates/logbat-session/tests/desktop_reading.rs) · [预算回归](../../crates/logbat-session/tests/page_render.rs) · [体验问题和真实交互回归](../../acceptance/ux.md)

## 复跑

从仓库根目录开始。先按[对照包步骤](lognote.md)准备 `$bench`、输入和 JAR，并安装 Python Playwright、Chromium、Pillow（支持 XCB）、Xvfb 和 JDK 21。以下命令将旧版源码解包到空目录，避免切换当前分支。各程序分批运行，使用同一套输入、驱动和 CPU。

```sh
set -eu
mkdir "$bench/old" "$bench/classes"
git archive c7365b9 | tar -x -C "$bench/old"
for name in before after; do
  src="$PWD"
  if [ "$name" = before ]; then src="$bench/old"; fi
  (cd "$src" && cargo build --locked --release -p logbat-session --lib --bin logbat-bridge)
  bin="$src/target/release"
  for driver in review/lognote-session/session.rs review/preview5/spill.rs; do
    rustc --edition=2021 -C opt-level=3 -C lto=thin -C codegen-units=1 \
      -L "dependency=$bin/deps" --extern "logbat_session=$bin/liblogbat_session.rlib" \
      "$driver" -o "$bench/$(basename "$driver" .rs)-$name"
  done
  taskset -c 0,1 python3 review/preview5/lognote.py --fixtures "$bench/input" \
    --session "$bench/session-$name" --output "$bench/$name.csv"
  taskset -c 0,1 python3 review/preview5/bridge.py "$bin/logbat-bridge" "$bench/input" "$bench/bridge-$name.csv"
  head -n 20000 "$bench/input/400k.log" > "$bench/spill.log"
  taskset -c 2,3 "$bench/spill-$name" "$bench/spill.log" > "$bench/spill-$name.csv"
done
javac -cp "$bench/LogNote.jar" -d "$bench/classes" review/client-runtime/VisibleLogNote.java
xvfb-run -a -s '-screen 0 1600x1050x24' taskset -c 0,1 python3 review/client-runtime/pixels.py \
  --fixture "$bench/input/400k.log" --jar "$bench/LogNote.jar" --classes "$bench/classes" \
  --baseline-client "$bench/old/client" --baseline-bridge "$bench/old/target/release/logbat-bridge" \
  --output "$bench/gui" --pairs 3
```
