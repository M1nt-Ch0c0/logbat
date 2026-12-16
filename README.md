![Logbat 双栏日志查看器。上图从 40 万行日志中定位一笔超时后重试成功的支付。下图左栏停在断线处，右栏继续显示重连日志。](docs/media/logbat.png)

[30 秒演示](docs/media/logbat.mp4) · [40 万行日志性能实测](review/preview6/ui/README.md)

## 安装

- **macOS（Apple 芯片）**　打开 [DMG](https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/Logbat-macOS-arm64.dmg)，将 Logbat 拖入「应用程序」。
- **Windows x64**　完整解压 [ZIP](https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/Logbat-Windows-x64.zip)，运行目录中的 `Logbat.exe`。需要 WebView2 Runtime。

[Preview 7](https://github.com/M1nt-Ch0c0/logbat/releases/tag/v0.1.0-preview.7) 内置 ADB。安装包未签名，macOS 版未做 Apple 公证。可用 [SHA256SUMS.txt](https://github.com/M1nt-Ch0c0/logbat/releases/download/v0.1.0-preview.7/SHA256SUMS.txt) 校验下载文件。

## 从源码构建

在 macOS 或 Windows 上安装 Rust 1.85.1 和 Python 3.10 或更高版本。

```sh
git clone https://github.com/M1nt-Ch0c0/logbat.git
cd logbat
cargo build --release --locked -p logbat-session --bin logbat-bridge
python -m pip install -r client/desktop-requirements.txt pyinstaller
python client/build_bundle.py
```

构建脚本会下载并校验 Android Platform-Tools，生成的安装包在 `dist/` 目录下。

本地调试只需编译 Rust 后端，然后运行 `python client/serve.py --open-browser`。这种方式使用系统安装的 ADB。

## 贡献

[报告问题](https://github.com/M1nt-Ch0c0/logbat/issues/new)时，请注明系统、Logbat 版本和复现步骤。附上日志前请先脱敏。

代码改动请向 [`dev` 分支](https://github.com/M1nt-Ch0c0/logbat/tree/dev) 提交 Pull Request，并说明如何验证。运行 Rust 测试可用 `cargo test --workspace --locked`。
