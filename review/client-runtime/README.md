# Linux 客户端实测

真实 Chromium 经文件选择器读入指定路径。浏览器向本地服务上传原文件，服务核验 SHA-256、写临时文件，再由 release Rust 进程打开文件。两栏从 Rust API 分页取数。三轮分别新建服务器、浏览器和空工作区，复用操作系统热文件缓存。计时从文件选择完成的 change 事件起，排除了人为选择文件和启动服务器所用时间。每轮均校验日志总数、原行 1 的内容，以及切换 I 及以上后的筛中总数。[运行驱动](measure.py) · [六轮原始数据](samples.jsonl) · [输入与代码指纹](environment.json)

官方 LogNote 和 Logbat 在同一桌面上的打开、筛选耗时见[完整窗口像素配对实测](gui.md)。

## 打开与筛选

| 指标（三轮中位数，ms） | 400,000 行 | 1,000,000 行 |
| --- | ---: | ---: |
| 独立启动本地服务器至打印可访问地址 | 161.72 | 166.36 |
| 浏览器上传 HTTP 请求至响应完成 | 289.82 | 424.05 |
| 打开 API 请求至响应完成（含完整索引） | 78.37 | 326.96 |
| 文件选择至收到完整索引已提交的响应 | 465.57 | 752.27 |
| 文件选择至两栏均出现真实行 DOM | 579.30 | 905.10 |
| 文件选择至 DOM 更新后的第二次 rAF 回调 | 600.80 | 941.70 |
| 文件选择至浏览器截图确认返回 | 701.50 | 1,099.10 |
| I 级选择变更至新计数、新行与两次 rAF | 419.30 | 765.70 |

打开 API 内部等待 `start_open(...).wait()`，收到完整打开响应后才发起两栏第一页请求。上传区间包含服务器写临时文件与计算摘要，打开 API 区间包含本地 HTTP、进程间通信、索引建立与响应传输。逐项取中位数后各项不保证可加。服务器启动是独立计量项。两种大小的筛选结果分别为 274,988 和 687,470 行。[Rust 桥接](../../crates/logbat-session/src/bin/logbat-bridge.rs) · [文件打开流程](../../client/app.js)

DOM 和 rAF 时间戳来自浏览器单调时钟。截图通过 Chromium 合成器实际生成，截图返回耗时包含采样启动、像素复制和编码，是画面确认时间的上界。此处使用无头 Chromium，物理屏幕呈现和原生 WebView 另需实机采样。40 万行三轮 DOM 到达均超过仓库建议的 250 ms 热开目标；三轮数据不足以稳定估计总体 P95。可分别核对渲染出的时间、Tag、原行号和消息文本。[40 万行实际首屏](first-400k.png) · [百万行实际首屏](first-1m.png)

## 持续滚动和随机跳转

第一轮分别对两份输入在全文窗格执行 4 个指定跳转与 100 个固定种子随机跳转。通过真实跳转对话框提交原行号，检查选中原行在滚动容器可视矩形内。选取行 200042 和最后一行用于检验大缓冲区压缩滚动坐标。各份文件随后在开头、中间、末尾三个位置分别持续滚轮操作 10 秒。

| 指标 | 400,000 行 | 1,000,000 行 |
| --- | ---: | ---: |
| 目标行在视口内 | 104 / 104 | 104 / 104 |
| 100 次随机跳转，点击至可见行后的下一帧 P50 / P95，ms | 207.2 / 385.2 | 64.5 / 126.1 |
| 30 秒滚轮操作，浏览器 rAF 间隔 P50 / P95，ms | 16.7 / 16.8 | 16.7 / 33.4 |
| 超过 100 ms 的 rAF 间隔数 | 3 | 5 |
| 最长 rAF 间隔，ms | 133.4 | 166.7 |
| 视口中心落在空白行区域的次数 / 抽样次数 | 0 / 169 | 0 / 151 |

滚动时浏览器每 10 次 rAF 对视口中心取一次样。帧间隔是浏览器可获得的绘制机会，未对每一帧进行截图。40 万行滚动 P95 满足建议的 20 ms，最长停顿超线。百万行滚动 P95 及最长停顿都超线。两份输入在同一共享宿主依次运行，跳转延迟差异还受宿主同时运行的任务影响，不宜据此推断文件越大跳转越快。原始文件保存所有目标行、可见行范围、逐次延迟、各时段帧间隔及空白抽样结果。[桌面验收判据](../../acceptance/desktop.md)

## 进程内存

从 Linux `smaps_rollup` 记录浏览器通过 DevTools 报告的所有进程，以及本地 HTTP 服务和 Rust 桥接子进程的 RSS 与 PSS。PSS 将共享内存按比例分摊。40 万行打开后的 PSS 总和三轮中位数约 286 MiB，空窗口约 215 MiB；百万行分别约 338 MiB、218 MiB。这些是首屏截图后的一次快照。长期采集峰值、内存增长趋势和磁盘占用需按 PERF-06 另测。

## 复跑

在有 Linux /proc、Python 3.11+、Playwright、Chromium 和 Rust 工具链的机器，从仓库根目录执行。输出目录使用新的路径，以保存原始证据。两份工作负载分别为 23,061,812 B、57,654,530 B。运行期间驱动复制一份当时的客户端和桥接二进制，每轮都用这一份启动，原始指纹保存在 environment.json。

```sh
cargo build --release --locked -p logbat-session --bin logbat-bridge
python3 acceptance/fixtures.py prepare /tmp/logbat-runtime-fixtures --large
python3 review/client-runtime/measure.py --fixtures /tmp/logbat-runtime-fixtures --output /tmp/logbat-runtime-results
```

不同实现的 API 计时及独立参考结果见[模型同文件配对复测](../lognote-session/rerun.md)。

## Linux 系统 WebView 与文件选择器

在 Linux Qt WebEngine 6.140.0 中另行运行原生宿主。命令行打开含中文路径和正文的 UTF-8 文件后，窗口实际显示三行，正文筛选定位原行 1。第二项从已经打开文件的窗口点击“打开”，在可见的 Qt 系统文件对话框输入另一份日志的绝对路径并按回车。验收程序读取新渲染的三行、核对中文正文并检查最近文件条目中的完整本机路径。运行了两次独立的产品进程和真实 Rust 桥接。[原生筛选结果](native-linux-smoke.json) · [系统选择器结果](native-linux-picker.json) · [选择器验收驱动](native_picker_linux.py)

Linux 复跑需安装 `pywebview[qt]>=5,<7` 及 PyQt6。以下命令在有桌面的机器上运行；在 CI 中可用 Xvfb 提供显示服务。macOS 和 Windows CI 从目标系统的实际发行 ZIP 解包后启动程序，验证启动文件及筛选。Linux 的结果单列。[发行件验收流程](../../.github/workflows/client.yml)

```sh
PYWEBVIEW_GUI=qt python3 client/native_smoke.py target/release/logbat-bridge --report /tmp/logbat-native.json
PYWEBVIEW_GUI=qt python3 review/client-runtime/native_picker_linux.py --report /tmp/logbat-picker.json
```
