# 日志会话

桌面客户端通过 [本机服务](../client/serve.py) 调用 [Rust 桥接程序](../crates/logbat-session/src/bin/logbat-bridge.rs)。嵌入其他应用时可直接使用 [`logbat_session::Backend`](../crates/logbat-session/src/lib.rs)。同步调用使用 [`Session`](../crates/logbat-session/src/backend/compat.rs)。

## 打开、筛选和定位

`start_open` 先固定文件句柄和初始读取范围。任务的 `preview` 可读取已完成的部分，`wait` 返回已提交的修订。打开失败时保留原会话。

筛选条件、格式和进程映射发生变化后，用返回的新修订请求下一页。`page` 的起点是筛选结果中的零基位置，续页使用返回的 `next`。筛选会改变位置，书签和全文定位应保存稳定的 `RowId`。未完成的行在追加时保留原有标识。

- [打开与导出](../crates/logbat-session/src/backend/open.rs)
- [分页和筛选](../crates/logbat-session/src/backend/version.rs)
- [切行、匹配与字节偏移](kernel.md)

## 实时输入

`follow_file`、`start_command` 和 `start_adb` 返回可暂停、恢复或停止的[来源句柄](../crates/logbat-session/src/backend/live.rs)。桌面端在一个窗格中暂停滚动时，另一个窗格仍可跟随，数据也会继续写入会话。

自定义读入器通过 `add_source` 注册来源，用 `submit` 交付数据。每个来源代的批号从 1 开始，字节位置从 0 开始。重试时复用原批号和内容。可用[双来源事件样本](../review/backend-v1-case.json)核对半行续写、重送、书签和归档恢复。

## 存储与导出

默认 `Storage::Auto` 可将数据写入系统临时目录。会话的默认内存额度为 256 MiB，磁盘额度为 4 GiB，单行解析额度为 4 MiB。`usage()` 统计会话管理的资源，进程还要为线程栈、运行库和调用方持有的数据分配内存。详见[存储实现和默认限额](../crates/logbat-session/src/backend/storage.rs)。

`start_export` 固定启动时的修订。`Selection::All` 和 `Selection::Filtered` 按行导出，每条补一个 LF。`Selection::Source(key)` 导出指定来源代的原始字节，保留 CRLF 和未结束的尾行。超出解析额度的行仍可通过原始字节导出。

`save_archive_and_view` 返回归档标识与版本号。用 `open_archive` 打开指定版本可以恢复原文、视图与书签。[归档实现](../crates/logbat-session/src/backend/archive.rs)和[公共接口测试](../crates/logbat-session/tests/backend_v1.rs)覆盖了保存、重开和跨进程读取。
