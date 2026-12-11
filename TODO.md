# 待办：对齐 lognote 的能力

默认会话入口已接通四步后端。同步调用通过 `Session` 适配到同一行目录。历史实现可通过 `logbat_session::legacy::Session` 新开会话进行对照。组件竞速数字与会话集成验收分别记录。[四步实施规格与验收](BACKEND-V1.md)

待办按组做：读入、格式、过滤、查看、老化测试。每一组先定裁判和得分，再同时做几套，交卷后安静重测，讨论过不公平的比较，赢的才合进默认路径。

界面、快捷键、配色、检查更新仍然不做。正则仍是 Rust 引擎，不是 Java 正则。

## 已经有的

- 按 LF / CRLF 切行。裸 CR 算内容。半行和跨块的 CR+LF 拼成一行。
- threadtime 快路径交出时间、pid、tid、级别、tag 区间、消息区间，不分配 String。
- 整行子串、级别过滤、Rust 正则预筛、行号和字节偏移互查。
- 内存里的 8 线程分片，以及文件大于预算时的映射窗口。

## 读入

这一组已经竞速并采用 `ingest/tail` 的 `TailIngest`。数字和没采用的两套见 [INGEST.md](INGEST.md)。跟随是定时查看长度，不是内核的文件通知。

- [x] 打开一个文件。`open_files` 只给一个路径。
- [x] 一次打开多个文件，按顺序接成一份日志。`open_files`。
- [x] 把另一个文件追加到后面。已有行号不变，书签还在原来的行上。`append_file`。
- [x] 跟着正在变长的文件读。`follow`、`poll`、`wait_growth`。
- [x] 文件被换掉或缩短。换了 inode 就保留旧行，再把新文件接上。同一文件变短就按新内容重读。
- [x] 跑命令取日志，以及 `adb devices`。`start_command`、`stop_command`、`poll`、`list_adb_devices`。机器上没有 adb 时，列出设备会返回错误。
- [x] 滚动缓冲上限，按行数丢掉最老的行。`set_scrollback`。
- [x] 丢掉的行按行追加写进拆分目录。同一个 `set_scrollback` 的目录参数。

## 格式

这一组已经竞速并采用 `format/bytes` 的 `Bytes`。数字见 [FORMAT.md](FORMAT.md)。切列和 lognote 的正则一致，不是 `logbat-session` 那版草稿。

- [x] plain text。`FormatSpec::plain`。
- [x] `logcat -v time`。`FormatSpec::logcat_time`。
- [x] Android Studio 那种按空白分列、最后一列是正文。`FormatSpec::android_studio`。正文里的连续空格留下。
- [x] 用户自己定列数、级别列和分隔符。`FormatSpec::regex`。
- [x] 一行里多种分隔符。`FormatSpec::multi_separator` 和 `FormatSpec::steps`。空 tag 也留下。
- [x] 换格式会按新列重拆已有的行，已有的行和记号还在。`set_format`、`set_mark`。

## 过滤

这一组已经竞速并采用 `view/mask` 的 `Mask`。数字见 [VIEW.md](VIEW.md)。

- [x] 显示条件和隐藏条件分开。`ViewSpec.show` 和 `hide`。两边都命中时这一行丢掉。
- [x] `|` 把多个词或在一起。没有正则符号的按子串，有 `.[]{}()*+?^$\` 的才编译成正则。编译失败返回错误。
- [x] 这一次过滤可以不区分大小写。只折叠 ASCII。
- [x] 按列过滤，多列之间是并且。`ViewSpec.columns`。
- [x] 只看某些包名或进程名。先 `set_processes`，再 `ViewSpec.packages`。
- [x] 级别阈值。`min_level` 为空就是不过滤级别。没有级别的行仍然留下。
- [x] 查找和过滤分开。`set_find`、`find_next`、`find_prev` 只在已经滤出来的行里走，到头不回头。
- [x] 查找同样可以是普通词或正则，也可以不区分大小写。
- [x] 按名字保存和调出当前过滤。`save_preset`、`load_preset`。不含查找和书签。
- [x] 把过滤和书签写进文件，再读回来。`save_view_file`、`load_view_file`。

## 查看

- [x] 跳到某一行。`go_to`。
- [x] 滤出结果的第一行和最后一行。`first`、`last`。
- [x] 书签。`toggle_bookmarks` 可以一次改多行。`set_bookmarks_only` 只看打了书签的行。丢掉最老的行时，书签行号跟着减。
- [x] 书签写在视图文件里，下次读回来还在。
- [x] 按列返回字段。`Row.columns` 的顺序就是当前格式的列名。
- [x] 进程名。`Row.process`，没有对应 pid 时为空。
- [x] 查找命中在行里的起止位置。`Row.highlights`。颜色由调用方画。
- [x] 取出一整行文本。`line_text`。
- [x] 保存当前缓冲里的全部行，或只保存滤出来的行。`save_full`、`save_filtered`。

## 老化测试

- [x] 触发器在封行提交时入队。Unix 使用 `sh -c`，Windows 使用 `cmd.exe`，行文本从环境变量 `LOG_LINE` 读取。
- [x] 添加、启动、停止、删除。`add_trigger`、`start_trigger`、`stop_trigger`、`delete_trigger`。
- [x] 按行数把丢掉的旧行写进拆分文件。见滚动缓冲。

## 明确不做

- 窗口、菜单、快捷键、字体、配色、工具栏。
- 检查更新、关于、帮助对话框。
- 把 Java 正则语法完整做出来。带正则符号的词用 Rust `regex`，`unicode` 关掉。
