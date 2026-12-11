# logbat 产品验收场景

**共 119 个场景**，涵盖 LogNote 1.2 用户能执行的主要工作流、两种桌面平台的长缓冲区体验，以及 logbat 自身的数据完整性契约。每个编号有输入、操作和可判定的结果。先看下面五条完整旅程，再按编号定位单项。[当前环境逐项可执行性](feasibility.md) · [可填写的验收记录 CSV](runs.csv)

| 场景清单 | 数量 | 范围 |
| --- | ---: | --- |
| 本页的端到端旅程 | 5 | 日常排查、Android 采集交付、长缓冲区、旧用户迁移、会话恢复 |
| [文件与日志查看](viewer.md) | 41 | 打开／追加／重载、五种格式、筛选、高亮、书签、查找、导出、最近文件及迁移 |
| [实时输入与采集](capture.md) | 26 | 跟随及轮转、命令、设备、包与进程、断线重试、分卷与触发器 |
| [桌面与性能](desktop.md) | 24 | 窗格、长行、选区、剪贴板、工具、平台生命周期和八项性能负载 |
| [会话与数据完整性](session.md) | 23 | 分页、并发、确认、背压、预算、快照、宽偏移、归档及崩溃恢复 |

## 先走通的五条旅程

| 编号 | 操作 | 最终要拿到的结果 |
| --- | --- | --- |
| E2E-01 | 打开 six，给原行 2 的 idle 加书签，筛 timeout，开启“仅书签”。关闭该模式并移除书签，在全文找 idle，然后保存筛选结果 | 普通筛选含 0、1、2。仅书签是 2。移除书签后全文查找仍能回到 2，筛选窗格仍是 0、1。分栏保存恰好两行消息正文。参照 NAV-01、NAV-03、OUT-01 |
| E2E-02 | 选择一台有两个应用的设备，只选其中一个包，采集它的五条带序号测试日志，分卷阈值 2，然后停止并重新打开所有卷 | 抓取参数限定该包的 UID，另一包的测试标记未混入。专用测试输出在磁盘形成 2、2、1 三卷，五个序号各一次。模拟设备可做精确字节对照。真机若有该 UID 的其他日志，单独计入卷行数并按测试标记检查完整性。详见 ADB-03、CAP-01、CAP-02 |
| E2E-03 | 用跟随模式载入一份 40 万行文件副本并保持足够的回滚额度，选中原行 200042 的正文。后台追加 60,000 行时滚动、复制、切回跟尾。在两种系统分别记录画面时间戳 | 读历史时原行和选中文字稳定，剪贴板与原文字节对应，开启跟尾能读到最后一行。两平台分别提交帧耗时、输入至绘制延迟和操作记录。详见 PERF-02、PERF-03 |
| E2E-04 | 在 1.2 的隔离配置中保存文件 A 的筛选和行 2 的书签、文件 B 的另一组状态，退出。将配置副本带入产品，在新进程按最近文件重开 A、B | 每份文件恢复自己的条件和正确的原行，无法确定身份的书签有明细，原配置文件未被改写。按 CFG-01 至 CFG-03 登记迁移结果 |
| E2E-05 | 重放 A/B 同文不同来源的 16 个事件，在半行 time 时固定一次导出，随后补全 timeout、结束并保存归档。新进程恢复后再导出全文 | 旧导出为 `time\n`，最终四行顺序和 B 的书签与事件表完全一致，历史重开不会再执行外部动作。详见 API-04、TRG-07、ARC-01 |

若先验收日常阅读，可从 E2E-01、E2E-03 开始。要判断能否把一次长时间抓取交给别人，先跑 E2E-02、CAP-05。两条路线都在完整清单内。

## 参考基线与已知差异

LogNote 参照物为官方 **1.2 的 issue #26 修复发布包**，JAR 的 SHA-256 为 `35f6ef054ef4e3b2546c8a01deb0dc81e31b0e7f77cf5ab4280758e9078bc4ff`。核对了修复版对应源码及 2026-11-29 的主分支树，两者均有 `test_log.txt`，没有找到单列的验收清单、测试目录或 JUnit/Gherkin 套件。`AgingTestManager` 是用户的老化测试工具。上游提供样本、操作说明、复现报告和修复，本文根据它们写出了步骤与期望。[1.2 发布包](https://github.com/cdcsgit/lognote/releases/tag/1.2) · [修复版源码树](https://github.com/cdcsgit/lognote/tree/81908c2446d11ccbac9fc462bb14868f24c1f65d) · [主分支核对版本](https://github.com/cdcsgit/lognote/tree/994704eae53c1e65d5700f9150e69854da4bd046)

| 依据 | 怎样判读 |
| --- | --- |
| 1.2／1.2 实测 | 前者来自发布版操作说明、源码或回归报告。后者有真实发布包输出。标注“实测”只指列出的输入、模式和观察点 |
| v1 | 现有 Rust API 和数据契约。已有回归作为证据，接入桌面后仍须从用户入口复验 |
| 两种契约 | 同一输入保留两个具名期望。产品兼容行为和既有 API 各自判分。产品是否采纳兼容行为仍可单独决定 |
| 建议／候选／可选 | 补充的可靠性、桌面行为、性能目标或后续版本适配。分别标注采纳与否及测试环境，数值目标仍待实机确认 |

| 已有证据 | 可用于哪些判定 |
| --- | --- |
| 本轮让发布版分栏模型和当前 Rust 公共接口打开上游样本，逐个比较原行号 | FILE-01 的四组结果完全一致，依次为 78、11、33、45 行。五种格式亦从发布版读取，具体字段、样本哈希及转义竖线的模型异常都已记录。[本轮参考输出](reference.json) |
| 前次同文件、同查询的对照已经复现差异 | FILE-03、FILE-05、FMT-01、FLT-02/03/05/06/07/08、NAV-01/03、OUT-01、CFG-02、ADB-03、CAP-01、TRG-01/03 均有具体差异。例如旧 XML 加载失败，三行分卷现场的内容不同。单项只引用已测部分。[逐项分析](../review/lognote-parity.md) · [原始对照](../review/lognote-parity-results.json) |
| 本轮重跑 Linux 会话常规回归 | 26 项通过，包含 7 项单元、14 项公共集成、4 项适配层和 1 项文档示例。超过 4 GiB 的专项默认跳过，之前的独立运行见 v1 验收。不能据此填报桌面或实体设备通过。[v1 验收记录](../BACKEND-V1.md) |
| 原生 macOS、原生 Windows、实体 Android 与一小时采集 | 这次交付的是这些环境的场景和判据，各自的实机结果待填。已有 Linux 模型性能对照与模拟 adb 记录可供复现。[历史性能对照](../review/lognote-session/README.md) |

## 准备样本

从仓库根目录执行。需要上游样本时，取固定版本的 `test_log.txt` 原始字节，不转换换行。脚本读入后验证 SHA-256 为 `3aabd7ce89c53736e21c7ebe7df2e90fe694a6089344bc95fca0385a384fe0f5`。省略 `--sample` 时仍可生成其余本地样本。`--large` 额外生成约 81 MB 的数据，仅在做大缓冲区测试时需要。Windows 可用 `py -3` 替代 `python3`。[上游样本原件](https://raw.githubusercontent.com/cdcsgit/lognote/81908c2446d11ccbac9fc462bb14868f24c1f65d/test_log.txt) · [样本生成与序号核验脚本](fixtures.py)

```sh
python3 acceptance/fixtures.py prepare acceptance-input --sample test_log.txt --large
python3 acceptance/fixtures.py stream --rows 1000 --rate 100
python3 acceptance/fixtures.py check-stream --rows 5 volume-1.log volume-2.log volume-3.log
cargo test -p logbat-session --locked --offline
```

`stream` 把固定格式的数据写到标准输出，可作为“读命令”输入。`check-stream` 的文件参数按实际创建顺序提供。它核对每一行的完整内容、序号与总数，接受 LF 或 CRLF。真机来自应用自己的日志格式应提取序号另验。所有改变文件、轮转、模拟失败和退出进程的操作都在独立的验收副本上进行。

| 样本 | 固定内容／作用 |
| --- | --- |
| upstream.log | 官方样本 10,286 字节，78 条物理行，最后一条为空行 |
| six.log、append.log、bare-cr.log | 行 0/1 为两条 timeout，2 为 idle，3 为 panic code42，4 有竖线和 Straße，5 为 broken row。追加文件仅有 new-line。另有裸 CR 边界 |
| tags.log、studio.log、time.log、custom.log | 核对 Tag 冒号、带空格及空 Tag、零 PID/TID、四种结构化输入和自定义级别 |
| empty.log、mixed.bin、long.log | 空文件、包含 CRLF／坏 UTF-8／NUL／尾行的输入、恰为 1 MiB 的单行正文和一条 after |
| 400k.log、1m.log | 同一套混合语料的 40 万与 100 万行。40 万行的 SHA-256 与历史性能对照一致 |
| Android_2k.log | 真实 Android 日志 2,000 行，另取前 40 行。SHA 和下载命令见[同文件基准](../review/lognote-session/README.md)。最低 I 时分别保留 1,093 行、13 行 |
| [双来源事件表](../review/backend-v1-case.json) | 每个输入批、书签、导出、归档操作及预期字节，可直接重放 |

## 执行与记录

在 CSV 每个目标平台列写“通过／失败／阻塞／不适用”。默认是“未执行”。通过附输出路径、日志或屏幕轨迹。失败附实际值和对应行号。阻塞写清缺少的环境。一次只跑了组合用例的一部分时，在证据里列出已跑步骤，保留整项待验。建议另存一份 CSV 对应每次构建，连同应用版本、OS／架构、模拟或实体设备、输入 SHA 和日期保存。[验收记录 CSV](runs.csv)

| 上游场景从哪里来 | 对应的用例 |
| --- | --- |
| README 的文件、命令、跟随、最近文件和按行分卷 | FILE、LIVE、CFG、CAP。[模式说明](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md#L48) |
| README 的分栏／整行、筛选框、颜色标记、预设、查找、双窗格、长行和快捷键 | FMT、FLT、NAV、OUT、UI。[显示与操作说明](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md#L63) |
| 包过滤、设备进程信息、日志命令、触发动作与命令按钮 | ADB、TRG、E2E-02。[上游使用实例](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md#L40) |
| 用户报告的 Tag 解析、长行和复制、Mac 退出或找不到 adb、切格式卡死 | FMT-04/05、UI-03、OUT-02、OS-02、ADB-02/08。每个章节末尾链接到相应 issue 或维护者回复 |
| 上游 README 的 Linux 桌面快捷方式及后续 Flatpak 请求 | 用来界定平台范围。此次桌面验收目标是 macOS、Windows。Linux 用于库与参考包复验。[上游平台请求](https://github.com/cdcsgit/lognote/issues/30) |
