# LogNote 1.2 与 logbat 会话后端的同文件对照

**当前复测采用修正后的首屏口径，结果见[最新实测](rerun.md)。** 下表保留历史取样。历史 Rust 首屏只计至拿到前缀页，短行补齐七列的耗时在计时区间外。

两端打开完全相同的 UTF-8 文件，以 threadtime 七列显示，再切换到 I 级及以上。LogNote 使用 1.2 issue-26 发布包的 `LogColumnTableModel`，logbat 使用当前 `logbat_session::Backend`。首屏取前 200 行，小文件取全部 40 行。整表打开计至全部行可读。计时覆盖表格模型或会话 API，窗口绘制、进程启动和磁盘冷读另属不同的测量。[发布包](https://github.com/cdcsgit/lognote/releases/tag/1.2) · [LogNote 驱动](ModelBench.java) · [Rust 驱动](session.rs)

| 输入 | 实现 | 首屏 ms | 完整打开 ms | 换筛选至生效 ms | 随机 20 行 P50 / P95 μs |
| --- | --- | ---: | ---: | ---: | ---: |
| Android 前 40 行 | LogNote | 2.71 | 2.55 | 51.12 | 3.78 / 11.99 |
| 同上 | logbat | 0.45 | 0.38 | 0.17 | 7.62 / 16.18 |
| Android 2,000 行 | LogNote | 18.61 | 17.99 | 51.88 | 10.30 / 24.20 |
| 同上 | logbat | 0.74 | 0.75 | 0.79 | 25.85 / 35.69 |
| 合成 400,000 行（23,061,812 B） | LogNote | 1,401.64 | 1,401.53 | 121.00 | 7.42 / 12.11 |
| 同上 | logbat | 0.87 | 107.35 | 131.55 | 106.22 / 204.49 |

40 万行场景下，两端均选中 274,988 行。LogNote 在 Swing 事件线程将文件读完，才交付第一张可读页，其列视图预存字段字符串。logbat 在全表就绪前可发布前缀，窗口按请求从受预算限制的存储中读取并生成字段。此次完整打开的中位耗时比为 13.06。该场景中，LogNote 已建表后的随机取页更快。两端五轮筛选耗时范围分别为 100.89–147.60 ms 和 120.52–136.35 ms。LogNote 的筛选线程有 100 ms 轮询间隔，表中统计从设置条件到结果发布，包含等待时间。[30 次原始计时，第 4 列为请求相位延迟](pairs.csv)

## 测量条件

- 同一台 Linux x86-64 Xeon Platinum 8573C，两个程序均允许使用逻辑 CPU 0–3。Rust 1.85.1 release，OpenJDK 21.0.13。LogNote 在独立 Xvfb 显示器初始化真实表格模型，选择列模式。logbat 在小文件使用 16 MiB 会话内存预算，在 40 万行使用 6 MiB 和自动落盘。JVM 初始堆 96 MiB、最大堆 1,536 MiB，两种限额的含义不同。
- 每个文件做五对测量，交替运行顺序。每个进程使用同一输入先做一次完整预热，再清空并计时。表内各项是五轮中位数。第一张页和完整读取分别观察，可能在同一毫秒内先后完成。先前的 Rust 单独基准每次新建进程即开表，没有进程内这次完整预热，两组绝对数字各自在其协议内使用。
- 在未过滤的结果就绪后，各轮分别等待 0、25、50、75、90 ms 再请求筛选。LogNote 计至过滤模型发出匹配行数的 `EVENT_FILTERED`，logbat 计至返回可读的新修订。
- 每轮按同一伪随机序列取 100 张最多 20 行、每行七个文本字段的页，P50 和 P95 在每轮内计算。LogNote 已有字符串，驱动取出单元格。logbat 驱动将不满七列的行按 LogNote 方式展示在正文列。独立 Python 参考程序核对所有筛中行的原始序号顺序，以及首屏和 100 张随机页的序号与全部字段内容。摘要计算在计时区间外。[配对与校验程序](pairs.py)

## 复跑

在 Linux 上准备 JDK 21（含 Swing）、Xvfb、Python 3 和 Rust 1.85.1。从仓库根目录执行下列命令。配对脚本会为 LogNote 创建单独的配置目录。若当前系统可用逻辑 CPU 不含 0–3，调整最后一条命令的 CPU 列表。

```sh
repo=$(pwd)
bench_dir=$(mktemp -d)
cargo build --locked --release -p logbat-session --message-format=json > "$bench_dir/build.jsonl"
rlib=$(python3 -c 'import json,sys; print(next(f for x in map(json.loads,open(sys.argv[1])) if x.get("target",{}).get("name")=="logbat_session" for f in x.get("filenames",[]) if f.endswith(".rlib")))' "$bench_dir/build.jsonl")
profile_dir=$(dirname "$rlib")
rustc --edition=2021 -C opt-level=3 -C lto=thin -C codegen-units=1 -L "dependency=$profile_dir/deps" --extern "logbat_session=$rlib" review/lognote-session/session.rs -o "$bench_dir/session"
cd "$bench_dir"
curl -fL -o release.zip https://github.com/cdcsgit/lognote/releases/download/1.2/LogNote-1.2-fix_issue_26.zip
unzip -p release.zip 'LogNote-1.2-fix_26/LogNote.jar' > LogNote.jar
echo '35f6ef054ef4e3b2546c8a01deb0dc81e31b0e7f77cf5ab4280758e9078bc4ff  LogNote.jar' | sha256sum -c -
mkdir classes
javac -cp LogNote.jar -d classes "$repo/review/lognote-session/ModelBench.java"
curl -fL -o android.log https://raw.githubusercontent.com/logpai/loghub/master/Android/Android_2k.log
echo '47641549915e662ff590291df266a45f635eedca7c5f1b41a4fa853fe5d2f409  android.log' | sha256sum -c -
python3 "$repo/review/depth/corpus.py"
cat corpus.log corpus.log corpus.log corpus.log > large.log
echo '1b57a634ba462feca412412bf87a343c4b6c2df3b4f9e83a2d211ebdcd56871e  large.log' | sha256sum -c -
xvfb-run -a taskset -c 0-3 python3 "$repo/review/lognote-session/pairs.py" --jar LogNote.jar --classes classes --session ./session --android android.log --large large.log --output pairs.csv
```
