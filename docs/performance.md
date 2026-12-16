# Preview 6 与其他工具的窗口响应时间

在已启动的客户端打开同一份 40 万行日志，然后把最低级别从全部切到 INFO。每对测试都用新进程和隔离配置，奇数轮其他工具先运行，偶数轮 Logbat 先运行。不清空系统文件缓存。以下单位为毫秒，越低越好。

| 轮次 | 打开 · Logbat | 打开 · 其他工具 | 切换级别 · Logbat | 切换级别 · 其他工具 |
| --- | ---: | ---: | ---: | ---: |
| 1 | 320.6 | 1,884.9 | 148.3 | 154.6 |
| 2 | 421.2 | 1,260.3 | 151.0 | 214.5 |
| 3 | 257.0 | 1,450.9 | 166.1 | 235.0 |
| 4 | 289.3 | 1,347.1 | 130.3 | 172.8 |
| 5 | 296.9 | 1,437.2 | 169.2 | 217.1 |
| 6 | 299.3 | 1,520.9 | 152.3 | 173.7 |
| **中位数** | **298.1** | **1,444.0** | **151.7** | **194.1** |

以其他工具的各项中位耗时为基准，按 `1 − Logbat 中位数 / 其他工具中位数` 计算，打开文件耗时减少 **79.4%**，切换级别耗时减少 **21.9%**。先用未舍入的样本计算，再保留一位小数。[逐轮记录](../review/preview6/ui/gui-pairs.jsonl)包含每次采样、上一次采样时间、检测区域、参考像素摘要和程序文件指纹。对照工具的名称和文件名已用通用代号替换，原始采样值和文件摘要不变。

## 怎么计时

- **环境**　Linux 6.18.64 x86-64，AMD EPYC 9V45 共享虚拟机，应用限定在逻辑 CPU 0、1。两款应用都在同一个 1600 × 1050 的 Xvfb 显示器上运行，窗口均为 1440 × 900。
- **Logbat**　[Preview 6 发布分支的 1ca3e51](https://github.com/M1nt-Ch0c0/logbat/commit/1ca3e51e5563ab147c05636d8d8df9e14478ce44)，Rust 1.85.1 release、Python 回环服务、Chromium 156.0.8078.79 有界面模式。计时起点为文件选择框或级别框触发 `change`，包含文件经本地服务传给后端的时间。数据采自Preview 7 调整导出提示之前。
- **其他工具**　固定使用同一款桌面日志工具 1.2 的第 26 号问题修复版，OpenJDK 21.0.13，`-Xms96m -Xmx1536m`。由 [Java 驱动](../review/client-runtime/)在 Swing 事件线程上调用原版程序的打开文件方法或切换级别选项，从调用前开始计时。文件按路径直接读取。
- **可见结果**　[采样程序](../review/client-runtime/pixels.py)反复截取显示器画面，检查总行数、筛选行数及代表行原始序号。打开后两个窗格各有 400,000 行，切换级别后全文不变，筛选结果剩 274,988 行，第二条结果的原行号由 1 变为 2。以稳定后的表格区域为参照，回查第一次像素完全匹配的采样时刻。打开看两个窗格，切换级别只看筛选窗格。
- **适用范围**　测量包含绘制和采样误差，不含进程启动、文件选择器操作或人工输入。只检查可见区域和上述行数、行号，未逐字节比较所有行。两款应用的读入路径不同，六轮结果不能推断其他机器、系统 WebView 或其他操作的速度。

## 复测窗口

在上述提交的仓库根目录运行。需要 Rust、Python 3.10+、Playwright、Pillow、系统 Chromium、JDK 21、Xvfb、xauth 和 taskset。请把对照工具的原版 JAR 绝对路径设置为环境变量 `REFERENCE_JAR`。按本机可用逻辑核调整 `0,1`。驱动会校验 [400k.log 的 SHA-256](../review/client-runtime/measure.py) 和对照工具 JAR 的 SHA-256。

```sh
bench=$(mktemp -d)
python3 acceptance/fixtures.py prepare "$bench/input" --large
cp "$REFERENCE_JAR" "$bench/reference.jar"
echo "35f6ef054ef4e3b2546c8a01deb0dc81e31b0e7f77cf5ab4280758e9078bc4ff  $bench/reference.jar" | sha256sum -c -
mkdir -p "$bench/classes"
javac -cp "$bench/reference.jar" -d "$bench/classes" review/client-runtime/Visible*.java
cargo build --release --locked -p logbat-session --bin logbat-bridge
xvfb-run -a -s '-screen 0 1600x1050x24' taskset -c 0,1 python3 -B review/client-runtime/pixels.py \
  --fixture "$bench/input/400k.log" --jar "$bench/reference.jar" \
  --classes "$bench/classes" --output "$bench/gui" --pairs 6
```

## 复现演示视频

在当前源码根目录先构建 release bridge。另需 Python 的 Playwright、NumPy、系统 Chromium、FFmpeg（含 libx264）和 Noto Sans CJK SC 字体。下面的命令将输出放在临时目录。

```sh
demo=$(mktemp -d)
python3 -B review/preview6/ui/capture.py "$demo/shots"
python3 -B review/preview6/ui/render.py "$demo/shots" --out "$demo/media"
```

[capture.py](../review/preview6/ui/capture.py) 临时生成独立的 `checkout.log`，打开真实客户端，输入 `timeout`，选中原行 150,007，在全文定位并核对 14 条导出正文。[双栏原图](media/context.png)取自 `shots/context.png`。[render.py](../review/preview6/ui/render.py) 和 [story.js](../review/preview6/ui/story.js) 从客户端提取欢迎页插画与标志，从逐轮记录计算对比图。演示使用操作过程的截图，另加镜头移动、指针、字幕和合成配乐。影片节奏与性能计时相互独立。
