# 测试与验收

[验收清单](../acceptance/runs.csv)按编号保存 119 个场景的操作、预期结果和平台记录。复测时按编号对照，分别记录通过、失败、阻塞或未执行。自动化只验证部分步骤的场景保留“部分实测”标记。

## 常用命令

从仓库根目录运行。浏览器回归需要 Python 3.10+、Playwright 和 Chromium。可用 `--chromium` 指定浏览器路径。

```sh
cargo test --workspace --locked
cargo build --release --locked -p logbat-session --bin logbat-bridge
python3 -m unittest discover -s client -p 'test_*.py'
python3 acceptance/ux_checks.py
```

[交互回归](../acceptance/ux_checks.py)检查导出范围、草稿和无效筛选提示、筛选响应延迟、窗格拖拽与焦点、跨标签自动应用和跟随计数。[桌面构建工作流](../.github/workflows/client.yml)另在 macOS 和 Windows 解压安装包并启动原生窗口，检查交换后能否继续跟随日志。

## 端到端

5 个组合场景覆盖日常排查、设备采集、长缓冲区、旧配置迁移和会话恢复。用 `--only` 选择[浏览器脚本](../acceptance/browser_checks.py)已实现的场景。大文件和持续追加场景另加 `--large`。

```sh
python3 acceptance/browser_checks.py --bridge target/release/logbat-bridge --output target/browser.json --only E2E-01 OUT-01
```

## 文件与查看

41 个场景覆盖打开、追加、格式、筛选、查找、导出和最近文件。原行从 0 编号。`six.log` 的第 0、1 行包含 `timeout`，第 2 行包含 `idle`，第 3 行包含 `panic code42`。`mixed.bin` 覆盖坏 UTF-8、NUL 和未终止尾行。

```sh
python3 acceptance/fixtures.py prepare target/acceptance-input --large
```

[样本生成器](../acceptance/fixtures.py)的 `--large` 选项会额外生成 40 万行和 100 万行日志。需要外部样本的用例可用 `--sample` 提供原文件，脚本会核对摘要。

## 实时采集

26 个场景覆盖文件轮转、命令输出、设备选择、分卷和触发器。`stream` 生成连续编号的输入。分卷后按创建顺序将文件传给 `check-stream`，核对内容、序号和总行数。模拟 ADB 可验证调用参数，USB 授权、断线重连和系统休眠需要实机验证。

```sh
python3 acceptance/fixtures.py stream --rows 1000 --rate 100
```

## 桌面与性能

24 个场景覆盖双栏、选区、剪贴板、快捷键、长行、窗口生命周期和性能。原生测试入口见 [native_smoke.py](../client/native_smoke.py)。比较时间时要区分窗口绘制、桥接请求和后端计算，详见[同机实测](performance.md)。

## 会话与存储

23 个场景覆盖分页、输入确认、并发、限额、快照与归档。使用[固定事件表](../review/backend-v1-case.json)检查多来源的行顺序和导出字节。超过 4 GiB 的单行读写和一小时采集是独立的长耗时测试，常规测试默认跳过。

## 历史记录

[汇总脚本](../acceptance/summarize.py)按场景编号读取已保存的分项报告。用 `--output target/summary.csv` 可另存汇总。历史 CSV 和 JSON 中的旧文件名对应[归档页](archive/README.md)所列的仓库快照。
