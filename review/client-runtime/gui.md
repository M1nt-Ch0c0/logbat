# LogNote 与 Logbat 整窗对照

同一份 400,000 行、23,061,812 字节的 Android threadtime 日志，在已启动的窗口中打开。三轮中位数，Logbat 从确认文件到两栏显示日志需 1,430 ms，比官方 LogNote 1.2 少 3,404 ms（70.4%）。随后在界面上选择 INFO 及以上，Logbat 到显示新筛选结果需 789 ms，比 LogNote 多 349 ms（79.3%）。每轮方向一致。两端均读取 400,000 行，筛出 274,988 行。[各次屏幕采样、区域坐标和代码指纹](gui-pairs.jsonl)

| 配对轮次及先后 | LogNote 打开 ms | Logbat 打开 ms | LogNote 换筛选 ms | Logbat 换筛选 ms |
| --- | ---: | ---: | ---: | ---: |
| 1，LogNote 先 | 5,247.90 | 1,430.45 | 523.92 | 834.15 |
| 2，Logbat 先 | 4,834.39 | 1,497.66 | 347.49 | 789.21 |
| 3，LogNote 先 | 3,240.20 | 533.39 | 440.25 | 546.18 |
| **中位数** | **4,834.39** | **1,430.45** | **440.25** | **789.21** |

## 怎样确认已经显示

- 两个窗口大小均为 1,440 × 900。每轮新建配置与进程。LogNote 启动官方 1.2 issue-26 发布 JAR 的完整 Swing 窗口，打开列视图。驱动在 Swing 事件线程调用文件选择确认后使用的 `MainUI.openFile`，以及实际的日志级别下拉框。Logbat 启动本地 HTTP 服务、release Rust 桥接和有界面 Chromium，在产品文件选择器中选择文件，在 `最低级别` 下拉框中选择 I。计时从确认文件或选择级别开始，排除程序冷启动及人工浏览文件目录。两端都复用操作系统文件缓存。[Swing 驱动](VisibleLogNote.java) · [客户端和屏幕采样驱动](pixels.py)
- 每轮校验全表与筛选总数及筛选表第二行的原行号，分别为 1、2。独立进程从 X11 桌面连续抓取像素，根据最终稳定画面中表格行的区域逐帧核验。打开时核验左、右两栏，筛选时核验左栏。表中时间终点是首次捕获到与正确、稳定结果像素一致的画面。瞬间出现的占位符和中间态不会计为结果。每轮同时保留上次未匹配帧的采样时间。两次采样完成时间的间隔为 32–231 ms，数字的小数位来自记录时钟，测量精度受该间隔和区段复制耗时限制。[LogNote 打开](lognote-1-open.png) · [Logbat 打开](logbat-1-open.png) · [LogNote 筛选](lognote-1-filter.png) · [Logbat 筛选](logbat-1-filter.png)
- 工作负载、窗口尺寸、筛选语义和抓屏方式相同。保留两端原有列宽、行高、可见列和打开后的初始位置。LogNote 的全文栏定位到文件尾，Logbat 全文栏显示文件开头。Logbat 的端到端结果包含浏览器上传、服务临时写盘、Rust 完整索引、分页和绘制。LogNote 直接读取本机路径。逐单元格语义一致性由独立模型测试验证。[模型实测](../lognote-session/rerun.md)
- 测量环境为共享 Linux 6.18.64 x86-64 主机，进程和采样器绑定 CPU 0、1，cgroup 总配额四核当量。同一个 1,600 × 1,050、24 位 Xvfb 显示器，Chromium 156.0.8078.79，Debian OpenJDK 21.0.13，JVM 堆参数为 `-Xms96m -Xmx1536m`。软件渲染与抓屏占用 CPU，三轮之间的延迟波动较大。这些实测支持该 Linux 场景下的方向和量级，尚无 macOS 或 Windows 发行版对照，也没有连续滚动帧率、GPU 或物理显示器输出的两产品配对结果。

## 复跑

从仓库根目录运行下列命令。准备 JDK 21（含 Swing）、Xvfb、Chromium、Rust、Python 3.11+、Playwright（本次 1.62.0）和 Pillow（本次 13.0.0）。输入生成器和驱动各自核验文件摘要。驱动还核验官方 JAR，复制当次的客户端及桥接二进制，让三轮使用相同构建。按宿主允许的 CPU 列表调整 `taskset`。

```sh
bench_dir=$(mktemp -d)
cargo build --locked --release -p logbat-session --bin logbat-bridge
python3 acceptance/fixtures.py prepare "$bench_dir/fixtures" --large
curl -fL -o "$bench_dir/release.zip" https://github.com/cdcsgit/lognote/releases/download/1.2/LogNote-1.2-fix_issue_26.zip
unzip -p "$bench_dir/release.zip" 'LogNote-1.2-fix_26/LogNote.jar' > "$bench_dir/LogNote.jar"
mkdir "$bench_dir/classes"
javac -cp "$bench_dir/LogNote.jar" -d "$bench_dir/classes" review/client-runtime/VisibleLogNote.java
xvfb-run -a -s "-screen 0 1600x1050x24" taskset -c 0,1 python3 review/client-runtime/pixels.py \
  --fixture "$bench_dir/fixtures/400k.log" --jar "$bench_dir/LogNote.jar" \
  --classes "$bench_dir/classes" --output "$bench_dir/gui" --pairs 3
```
