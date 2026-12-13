# Logbat

Logbat 是一款桌面日志查看器。可同时查看筛选结果与全文，跟随本地文件，或通过 ADB 读取 Android 设备日志。

## [下载 Preview 6](https://github.com/M1nt-Ch0c0/logbat/releases/tag/v0.1.0-preview.6)

- **macOS · Apple 芯片**　打开 `Logbat-macOS-arm64.dmg`，将应用拖入「应用程序」。也可解压同版本 ZIP。菜单位于系统菜单栏，顶部工具栏可打开文件、采集设备日志和切换紧凑模式。
- **Windows x64**　完整解压 `Logbat-Windows-x64.zip` 后运行 `Logbat.exe`。请保留同目录下的依赖。应用使用系统 WebView2 Runtime。
- 预览包未使用发行证书签名，未做 Apple 公证。可用发布页的 `SHA256SUMS.txt` 核对下载文件。
- 两个平台均内置 ADB。连接 Android 设备并允许 USB 调试后，打开「设备采集」。如需切换 ADB，在「高级设置」中填写路径并刷新。「恢复默认」可切回内置版本。部分 Windows 设备需要厂商 USB 驱动。

Preview 6 加快了大日志正文导出，减少了滚动翻页时重复复制的文本。暂停筛选窗格后，新增行提示会排除暂停前已经显示的行。[百万行对照实测与复跑](review/preview6/README.md)

Preview 5 的测试记录见[同机 LogNote 对照与性能复跑](review/preview5/README.md) · [三项体验回归](acceptance/ux.md)

## 阅读与采集

- 拖动表头分隔线调整列宽，双击恢复默认。筛选和全文窗格分别记忆列宽，正文使用剩余空间。分隔线获得焦点后，也可用左右方向键调整。
- 实时采集时，向上滚动、选行或跳转只暂停当前窗格。点击状态栏的「查看新增」或「回到末尾」恢复暂停的窗格。
- 多条筛选条件以「且」连接。取消勾选可暂时停用，条件内容会保留。
- 点击状态栏中的日志格式可预览解析结果，修改样本后点击「刷新预览」。
- 拖入日志文件即可打开。按住 Shift 拖入可追加到当前标签。
- 点选或拖选整行。按住 Ctrl（macOS 用 ⌘）增减选中行，按住 Shift 扩选。复制保留原始行内容。双击查看原文，可单独复制文字。
- 右上角可切换紧凑模式。右下角可切换自动换行，关闭时横向滚动查看长行。
- 列表对单行显示最多 4 KiB 预览。单行超过 16 MiB 时请在原文详情中分段复制或导出文件。
- 跟随本地文件时，停止后重新读取会从头追加，并保留已有记录。

## Rust 后端

可嵌入的 Rust 日志后端支持多个来源、按字段筛选、查找、翻页、书签、导出固定修订和版本化归档。

从 `logbat_session::Backend` 进入版本化 API。原有的 `logbat_session::Session` 同步调用也使用该后端。[公共入口和可运行示例](crates/logbat-session/src/lib.rs) · [四步实施规格与验收](BACKEND-V1.md) · [LogNote 与双平台产品验收场景](acceptance/README.md)

底层组合路径 `pipeline_offsets` 按 1 MiB 切块扫描，再解析、按级别和字面量过滤，返回保留行的起始偏移。[内核语义](CONTRACT.md) · [组合路径](crates/logbat)

## 从源码启动客户端

需要 Rust 1.85.1 和 Python 3.10 或更新版本。从仓库根目录运行：

```sh
cargo build --release --locked -p logbat-session --bin logbat-bridge
python client/serve.py --open-browser
```

浏览器通过回环地址连接当前工作区，启动链接中的随机令牌授权本次会话。本机文件经上传后交给 Rust，窗口按页读取。设备采集依赖主机可用的 Android platform-tools。命令采集直接启动指定程序，采集卷默认保存在用户主目录下的 `Logbat Captures`，可通过 `--capture-dir` 更改。

macOS 和 Windows 也提供系统 WebView 启动入口：

```sh
python -m pip install -r client/desktop-requirements.txt
python client/serve.py --desktop
```

在 macOS 或 Windows 上运行 `python client/build_bundle.py` 可构建对应平台的桌面包。需先安装 PyInstaller 并完成上面的 Rust release 构建。构建脚本从 Google 下载固定版本的 Platform-Tools 37.0.3，校验 SHA-256 后仅包含 ADB、所需 USB 库和声明文件。可通过 `LOGBAT_PLATFORM_TOOLS_ZIP` 指定相同版本的本地归档。源码启动仍使用系统 ADB。

客户端实现、静态 UX 原型与实际测试记录分别见 [客户端](client/)、[交互设计稿](design/client-workbench.html) 和 [验收场景](acceptance/README.md)。

## 假设

- 行终结符只有 LF 和 CRLF。裸 CR 算内容。
- 一条物理行是一条记录，不拼接堆栈续行。
- 会话字节偏移、稳定行序号和分页位置都使用 `u64`。独立的 `logbat-filter` 位图算子使用 `u32` 行号。
- ASCII 大小写折叠不是 Unicode casefold。
- 正则使用 Rust `regex` crate（字节模式、关闭 Unicode），不兼容 Java 正则。
- Windows x86-64（AVX2）是历史参考平台；扫描和位图计数可在运行时选择可用的 AVX-512 子集，并保留较窄指令及标量路径。

## 命令

```text
cargo test --workspace --locked
cargo test -p logbat-session --locked
cargo bench -p logbat-session --bench session --locked
cargo test -p logbat-scan
cargo bench -p logbat-scan
```

`cargo bench` 的 harness 自己计时，不使用 criterion。release 配置见根 `Cargo.toml`。

采用项和决定性数字在 [RESULTS.md](RESULTS.md)。Linux 原始记录在各 crate 的 `data/results.json`，Windows 复跑在同目录的 `results-windows.json`。

本轮 Linux 云环境的正确性复核、各方案重测和后端组合建议见 [后端复审](REVIEW.md)。

整套进程内后端的数据流、接口边界、端到端实测和迁移次序见[后端设计](BACKEND.md)。
