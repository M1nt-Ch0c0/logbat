# LogNote 1.2 功能对照

2026 年 12 月 11 日核对了官方 LogNote 1.2 的 issue #26 修复包和当前工作区的 Rust 会话后端。**以能否接替 LogNote 用户现有工作流为标准，当前后端尚未达到功能对等。** 文件打开、筛选、书签、查找和抓取都有可用入口，其中几项在相同输入下会返回不同的行或写出不同的文件。仓库的 v1 验收范围见四阶段规格，最初的行为参照范围见日志契约。[官方发布](https://github.com/cdcsgit/lognote/releases/tag/1.2) · [v1 验收](../BACKEND-V1.md) · [日志契约](../CONTRACT.md#L5)

## 怎样核对

在 Linux x86-64 上启动发布包里的 JAR，分别通过 LogNote 的分栏模型和整行模型打开同一份 UTF-8 文件。在 Swing 筛选结果发布后读取原始行号、表格单元格和实际导出文件。Rust 一侧通过 `logbat_session::backend::Backend` 的公开接口读取同一文件。另用可记录命令参数的模拟 adb 对照设备抓取，用三个输入行对照分卷后磁盘上的文件。原始记录附输入全文、包与源码指纹、每条查询的结果和 adb 调用参数。[实验数据](lognote-parity-results.json) · [上游使用说明](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md)

基础对照中，两边都读出 6 行，行号从 0 起。正文框填 `timeout` 都得到 0、1，Tag 框填 `Net` 都得到 0、3。最低级别设为 W 都得到 1、3、5，其中行 5 是没有可识别级别的短行。当前后端也已支持多文件打开、跟随、分页、版本快照、导出和自身的归档恢复。本轮重跑 `cargo test -p logbat-session --locked --offline`，26 项通过，大于 4 GiB 的专项用例按默认设置跳过。[会话实现与验收](../BACKEND-V1.md) · [本轮记录](lognote-parity-results.json)

## 同一输入，两端实际返回什么

下表中的“无”表示没有命中。用来复现书签和查找的行是 0、1、2，消息依次是 `timeout reach`、`timeout ignore`、`idle`。第 2 行的 Tag 是 `SoloTag`。除前置条件另有说明外，每项独立设置视图。

| 操作 | LogNote 1.2 | 当前 Rust 后端 |
| --- | --- | --- |
| 给行 2 加书签，再筛选 `timeout` | 显示 0、1、2 | 显示 0、1 |
| 在上述状态开启“仅书签” | 显示 2 | 无 |
| 清空书签，维持 `timeout`，在全文找 `idle` | 全文窗格跳到 2，筛选窗格仍是 0、1 | 公开的下一处查找只遍历筛选结果，无命中 |
| 在正文框输入包含词 `timeout` 和内联排除词 `-ignore` | 只显示 0 | 原表达式显示 0、1。分别填入显示和隐藏字段后只显示 0 |
| Tag 框填 `-Disk` | 除 1 以外的五行 | 无 |
| 正文框填颜色标记 `#1timeout` | 显示 0、1 | 无 |
| 正文框填只出现在 Tag 中的 `SoloTag` | 分栏模式无命中，整行模式得到 2 | 得到 2 |
| 忽略大小写，输入 `STRASSE` 查找包含 `Straße` 的行 | 两种模式都得到 4 | 无 |
| 正文框输入 Java 正则 `(?<=code)42` | 两种模式都得到 3 | 返回 `Error::Invalid`，保留此前视图 |
| 分栏模式打开短行 `broken row` | 七列，前六列空，Log 列保留整行 | 两列，分别为 `broken` 和 `row` |
| 保存筛选后的两条 timeout 日志 | 分栏模式只写两行消息正文，整行模式保留头部 | `Selection::Filtered` 保留时间、PID、Tag 等头部 |
| 给原六行追加一个仅含 `new-line` 的文件 | 8 行，第 6 行标注追加文件路径，第 7 行是新内容 | 7 行，第 6 行就是新内容 |
| 打开含裸 CR 的 `left\rright\n` | 2 行 | 1 行，符合仓库当前的切行契约 |

内联排除的原表达式是 `timeout|-ignore`。这个条件可以翻译成 Rust 的 `show=timeout`、`hide=ignore`。书签优先级和查找目标会改变用户看到的上下文，即使界面提供了相同的按钮，也需要定义其行为。[LogNote 筛选解析](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/LogTableModel.kt#L408) · [LogNote 书签合并](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/LogTableModel.kt#L1254) · [Rust 书签筛选](../crates/logbat-session/src/backend/version.rs#L396) · [Rust 查找](../crates/logbat-session/src/backend/version.rs#L780)

## Android 抓取、长时间采集和触发器

| 实验 | LogNote 1.2 | 当前 Rust 后端 |
| --- | --- | --- |
| 同一模拟设备、同一个 PID、选择包 `com.example.audit` | 查询设备的进程和包列表，解析出进程名和 UID 10123，实际执行的 logcat 命令含 `--uid=10123` | 枚举设备和按序列号抓取成功。用普通 logcat 参数抓取后，行上的进程名为空，按此包筛选得到 0 行。调用方注入 PID 101 的进程映射后得到 1 行 |
| 开启分卷，行数设为 2，依次送入 one、two、three，再查看文件 | 停止抓取后有两个文件，第一个是 one、two，第二个是 three | 收到两行时分卷目录没有文件，第三行到来后只写出 one。另用同一条三行命令复测，命令退出后会话中可读 two、three，关闭会话后分卷目录仍只有 one |
| 单次规则 `fault[0-9]+` 遇到 `FAULT42` | 记录该行，规则进入 STOPPED | 当前字面匹配规则没有生成作业 |
| 同时启用两条都匹配 `same event` 的规则 | 两条规则的执行次数为 1、0 | 两条规则各生成 1 个作业 |

设备实验中，LogNote 实际发出了 `shell ps`、`shell cmd package list packages -U` 和带 UID 的 logcat 命令。Rust 的 `start_adb` 可传入调用方准备的参数，`set_processes` 可接收调用方解析的映射，公开的 `reconnect_command` 也可由调用方发起重连。LogNote 源码另有异常退出后的可选自动重试。本轮对断开重连核对了源码，实体设备的断连恢复仍待验证。[ADB 命令记录](lognote-parity-results.json) · [LogNote 包选择](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/PackageManager.kt#L111) · [LogNote 重试](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/LogTableModel.kt#L1423) · [Rust 命令接口](../crates/logbat-session/src/backend/live.rs#L324)

LogNote 在抓取时逐行写文件，达到配置的行数便切换目标文件。Rust 的分卷记录从回滚缓冲区淘汰的行。要把磁盘上的分卷直接交付给长时间采集的用户，两种行为会留下不同的内容。触发器也有类似差异，同一行可能触发不同数量的外部动作。本轮 LogNote 动作使用无副作用的本地命令，Rust 只记录作业。[LogNote 抓取写盘](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/LogTableModel.kt#L1457) · [Rust 淘汰与分卷](../crates/logbat-session/src/backend/version.rs#L613) · [LogNote 触发规则](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/AgingTestManager.kt#L125) · [Rust 作业匹配](../crates/logbat-session/src/backend/jobs.rs#L46)

## 老用户带什么过来

**实际测试了最近文件记录。** 让 LogNote 1.2 的保存入口生成 `lognote_recents.xml`，里面有原日志路径、筛选词 `timeout` 和行 2 的书签。用 LogNote 重新加载，两项都恢复。将同一个文件交给 Rust 的 `load_view` 得到 `Error::Invalid`。作为对照，Rust 能重新加载自己的 v1 JSON 视图。仓库所称的旧格式导入针对 logbat 自己早期的两种视图格式。[LogNote 最近文件](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/RecentFileManager.kt#L53) · [Rust 视图导入](../crates/logbat-session/src/backend/view_file.rs#L218)

**格式、筛选预设和高亮还涉及用户配置。** 从源码看，LogNote 格式定义能指定正文位置、过滤字段、PID 字段和自定义的“级别文本 → 等级”映射，另有独立高亮条件及可从管理器追加的筛选预设。Rust 已有命名格式、正则拆列、逐步拆列、预设和命中区间，但级别解析接受固定的 V、D、I、W、E、F 单字母。文件记录之外，LogNote 的格式、预设和触发器配置也还缺少迁移验收。上游主分支后来改用了 `lognote.json` 和 `lognote-history.json` 并写有旧 XML 迁移逻辑，这些是发布版之后的变化。[LogNote 格式字段](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/FormatManager.kt#L40) · [独立高亮](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/LogTableModel.kt#L1073) · [Rust 级别解析](../crates/logbat-format/src/lib.rs#L378) · [上游主分支迁移](https://github.com/cdcsgit/lognote/blob/994704eae53c1e65d5700f9150e69854da4bd046/src/com/blogspot/cdcsutils/lognote/AppDataManager.kt#L777)

## 之前的性能数据能说明多少

此前的 40 万行对照中，两端按同一等级阈值都返回 274,988 行，测量的是读取、筛选发布和取页时间。为了比较相同的显示单元格，Rust 基准驱动在后端外把字段数不足七的行转换成“六个空字段加完整原文”。这次直接读公开 API，`broken row` 的字段差异就出现了。两次结果回答的是不同问题。[同文件性能对照](lognote-session/README.md) · [基准驱动的短行处理](lognote-session/session.rs#L15)

本轮没有测量窗口绘制。macOS 与 Windows 上在百万行回滚、超长单行、持续追加时的滚动帧耗时和输入延迟仍没有端到端数据。双窗格、独立窗口、长行查看与快捷键也属于桌面工作流，当前会话库只提供其中一部分所需的数据接口。[LogNote 桌面操作说明](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md#L63)
