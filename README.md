![Logbat · 筛出关键行，看清前后文。适用于 macOS 和 Windows 的桌面日志查看器](docs/media/hero.png)

<p align="center">
  <a href="https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/Logbat-macOS-arm64.dmg"><strong>下载 macOS · Apple 芯片</strong></a>
  &nbsp; · &nbsp;
  <a href="https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/Logbat-Windows-x64.zip"><strong>下载 Windows · x64</strong></a>
  &nbsp; · &nbsp;
  <a href="docs/media/logbat.mp4">观看 30 秒演示</a>
  &nbsp; · &nbsp;
  <a href="review/preview6/ui/README.md">同机性能实测</a>
</p>

Logbat 把筛选结果和完整日志并排放在一个窗口里。左边找出异常，右边看它发生前后的每一行。可以拖入本地文件，也可以接上 Android 设备实时查看。

## 40 万行里有 14 次超时，哪笔支付需要排查？

![实际操作演示。打开 checkout.log，输入 timeout，选中订单 1705，定位到原行 150007，查看重试结果并导出 14 条正文。片尾为同机性能对比。](docs/media/workflow.gif)

1. **筛出超时**　打开 `checkout.log`，在「正文」里输入 `timeout`。左侧只剩 14 条，右侧仍然保留 40 万行。
2. **看清后续**　选中订单 `#1705`，点击「在全文定位」。第 150,007 行记录了超时，接着是 `retry started` 和 `payment accepted`。这笔支付在重试后成功了。
3. **分享结果**　打开「导出」，选择「筛选命中」和「仅消息正文」，把 14 条记录单独存成文件。

[查看双栏原图](docs/media/context.png) · [下载带配乐的 MP4](docs/media/logbat.mp4) · [生成示例日志并复现操作](review/preview6/ui/README.md#复现演示)

## 打开同一份日志，要等多久？

![Linux 同机六轮中位耗时。打开 40 万行，Logbat Preview 6 用时 298.1 毫秒，其他工具 用时 1444.0 毫秒。切换到 INFO 及以上，分别为 151.7 和 194.1 毫秒。](docs/media/chart.png)

这次测试里，Logbat Preview 6 打开文件的等待时间比另一款日志工具 **少了 1.15 秒**。切换到 INFO 及以上时，两边都保留了 **274,988 行**，Logbat 用时少 21.9%。

计时从选定文件或切换级别开始，到首次采集到与稳定结果一致的表格画面为止。两款应用在同一台 Linux 机器上交替运行 6 轮，取中位数。Logbat 使用 Chromium 客户端，对照工具使用 Swing 窗口。数据不含应用启动时间，不能直接推算 macOS 或 Windows 上的耗时。上面的操作演示使用另一份示例日志，经过剪辑。

[逐轮数据与复测方法](review/preview6/ui/README.md) · [百万行导出对比](review/preview6/README.md)

## 安装 Preview 7

| 平台 | 安装方式 |
| --- | --- |
| macOS · Apple 芯片 | 打开 [DMG](https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/Logbat-macOS-arm64.dmg)，将 Logbat 拖到「应用程序」。也可下载 [ZIP](https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/Logbat-macOS-arm64.zip)。菜单在系统菜单栏。 |
| Windows · x64 | 完整解压 [ZIP](https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/Logbat-Windows-x64.zip)，在原目录运行 `Logbat.exe`。请保留同目录的依赖，系统需安装 WebView2 Runtime。 |

[Preview 7 预览包](https://github.com/M1nt-Ch0c0/logbat/releases/tag/v0.1.0-preview.7)尚未使用发行证书签名，也未做 Apple 公证。可用 [SHA256SUMS.txt](https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/SHA256SUMS.txt) 核对下载文件。

### 接入设备，边看边查

两个平台的安装包都内置了 ADB。连接 Android 设备并允许 USB 调试，打开「设备采集」。需要使用其他版本时，在「高级设置」中填写 ADB 路径并刷新。「恢复默认」可切回内置版本。部分 Windows 设备需要厂商 USB 驱动。

实时采集时，向上滚动、选行或跳转只会暂停当前窗格。可以让右边的全文继续更新，在左边慢慢排查。读完后，点击状态栏的「查看新增」或「回到末尾」。

<details>
<summary>文件、筛选和阅读技巧</summary>

- 拖入文件即可打开。按住 Shift 拖入可追加到当前标签。跟随本地文件时，停止后重新读取会从头追加，并保留已有记录。
- 多条条件以「且」连接。取消勾选可暂时停用，内容会保留。关闭「自动应用」后，记得先应用修改，再导出新的筛选结果。
- 点选或拖选整行。按住 Ctrl（macOS 用 ⌘）增减选中行，按住 Shift 扩选。复制保留原始行内容。双击查看原文，可单独复制文字。
- 拖动表头分隔线调整列宽，双击恢复默认。聚焦分隔线后也可用左右方向键。两个窗格分别记忆列宽，正文使用剩余空间。
- 点击状态栏的日志格式可预览解析结果，修改样本后点击「刷新预览」。右上角可切换紧凑模式，右下角可切换自动换行。
- 列表对单行最多显示 4 KiB 预览。单行超过 16 MiB 时，请在原文详情中分段复制或导出文件。

</details>

## 从源码启动

需要 Rust 1.85.1 和 Python 3.10 或更新版本。在仓库根目录运行

```sh
cargo build --release --locked -p logbat-session --bin logbat-bridge
python client/serve.py --open-browser
```

浏览器通过回环地址连接本机服务，启动链接中的随机令牌授权本次会话。文件上传给本机服务后交给 Rust，窗口按页读取。源码启动时使用系统 ADB。命令采集直接启动指定程序，采集卷默认保存在主目录的 `Logbat Captures`，可通过 `--capture-dir` 更改。

<details>
<summary>macOS 和 Windows 原生窗口与打包</summary>

```sh
python -m pip install -r client/desktop-requirements.txt
python client/serve.py --desktop
```

安装 PyInstaller 并完成 Rust release 构建后，运行 `python client/build_bundle.py` 构建对应平台的桌面包。构建脚本从 Google 下载 Platform-Tools 37.0.3，校验 SHA-256 后只包含 ADB、所需 USB 库和声明文件。可通过 `LOGBAT_PLATFORM_TOOLS_ZIP` 指定同版本的本地归档。

[客户端实现](client/) · [交互设计稿](design/client-workbench.html) · [产品验收场景](acceptance/README.md) · [交互回归](acceptance/ux.md)

</details>

<details>
<summary>Rust 后端、接口约定与测试</summary>

从 `logbat_session::Backend` 进入版本化 API，支持多来源、字段筛选、查找、翻页、书签、导出固定修订和版本化归档。同步入口 `logbat_session::Session` 也使用此后端。底层 `pipeline_offsets` 按 1 MiB 切块扫描，解析并按级别和字面量过滤，返回保留行的起始偏移。

```sh
cargo run --locked -p logbat --example quickstart
cargo test --workspace --locked
cargo test -p logbat-session --locked
cargo bench -p logbat-session --bench session --locked
cargo bench -p logbat-scan --locked
```

- LF 和 CRLF 终止一行，裸 CR 算内容。一条物理行是一条记录，不拼接堆栈续行。
- 会话字节偏移、稳定行序号和分页位置使用 `u64`。独立的 `logbat-filter` 位图算子使用 `u32` 行号。
- 字面量仅折叠 ASCII 大小写。正则使用 Rust `regex` 的字节模式，关闭 Unicode，不兼容 Java 正则。
- 扫描与位图计数在运行时选择可用的 AVX-512 子集，也保留较窄指令及标量路径。
- 基准程序自行计时，release 配置在根 `Cargo.toml`。本地内核报告写入 `target/bench-results/`，保留各 crate 的 `data/results*.json` 参考记录。

[公共入口与示例](crates/logbat-session/src/lib.rs) · [实施规格](BACKEND-V1.md) · [内核语义](CONTRACT.md) · [组合路径示例](crates/logbat/examples/quickstart.rs) · [后端设计](BACKEND.md) · [性能记录](RESULTS.md) · [后端复审](REVIEW.md)

</details>
