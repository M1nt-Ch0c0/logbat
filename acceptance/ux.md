# 三组跨步骤桌面回归

使用 Linux 无头 Chromium 156.0.8078.79、真实的本地 HTTP 服务和 Rust release bridge。复现与第一次回归共用 `c7365b9` 的 bridge，以隔离客户端改动。随后使用 Preview 5 的 release bridge 复跑三组，全部通过。使用临时配置、生成的 `six.log` 和 `append.log`，行号从 0 开始。这里的键盘和剪贴板结果仅覆盖 Chromium。

| 操作 | 修复前实测 | 修复后实测 |
| --- | --- | --- |
| 筛选 `timeout`，在导出对话框选择「原始文件」，再切回「仅消息正文」并下载 | 范围变为全文，文件多出 4 行 | 切回文本恢复先前范围。实查下载文件只有 `timeout reach`、`timeout ignore` 两行。书签行和全文选项往返也保持正确 |
| 全文选行 3，筛选结果选行 1，按 Tab 进入全文，复制并按 Enter | 状态栏、剪贴板和详情仍指向行 1 | 三处均指向行 3。关闭详情后按 Ctrl+B，再启用「仅书签」，只显示行 3 |
| 标签 A 先筛 `timeout`，关闭「自动应用」再输入 `panic`。打开标签 B，重新开启自动应用，切回 A | 仍显示行 0、1，状态停在「筛选中…」 | 切回 A 自动提交，状态消失，只显示行 3，导出内容为 `panic code42`。再次来回切换没有重复筛选请求 |

## 复跑

安装 Python Playwright 和 Chromium 后，从仓库根目录执行。可用 `--chromium` 和 `--bridge` 指定本机路径。

```sh
cargo build --release --locked -p logbat-session --bin logbat-bridge
python3 acceptance/ux_checks.py
```

另复跑 [原有浏览器用例](browser_checks.py) 的 E2E-01、UI-01、UI-02、UI-04、UI-05、UI-06、NAV-01、NAV-04、OUT-01、OUT-02、FLT-10、FLT-11，12 组已实现断言均通过。原记录中标为部分覆盖的场景仍按部分覆盖计。
