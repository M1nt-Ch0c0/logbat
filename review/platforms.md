# 跨平台正确性复测

2026-12-10 在 Debian 13.7 x86-64 上使用 Rust 1.85.1（LLVM 19.1.7）交叉编译并执行测试。AArch64 静态 musl 可执行文件由 QEMU user-mode 10.0.13 运行。Windows x64 GNU 可执行文件由 MinGW-w64 GCC 14 的 POSIX 版本链接，在 Wine 10.0 上运行。

| 目标 | field-store 集成测试 | scan 单元测试 | format/bytes 单元测试 |
| --- | ---: | ---: | ---: |
| aarch64-unknown-linux-musl | 2 通过 | 10 通过，2 未运行 | 3 通过 |
| x86_64-pc-windows-gnu | 2 通过 | 10 通过，2 未运行 | 3 通过 |

- **按字段查看日志。** equivalence 对七种格式逐字节追加输入，将每次窗口结果与完整重算逐行比较。覆盖 CRLF、未完成的 UTF-8、无终结符的尾行、换格式后保留列过滤，以及无效表达式返回错误后的状态。
- **切行调度。** 在 64 MiB 减一字节、恰好 64 MiB 和多一字节三个长度上核对 CRLF、偏移和末行状态。AArch64 执行标量回退。Windows 可执行文件在本机探测到 AVX2 和 AVX-512BW，在阈值两侧分别执行 AVX2 和 AVX-512BW。两目标均验证跨 4 GiB 偏移和向量掩码边界。此次跨平台集合未运行较重的 `chunked_diff_matches_whole_oracle` 和 `unaligned_starts`。
- **格式算子。** 独立 bytes 候选的三个测试覆盖参考实现等价性、非法 UTF-8 和更换格式失败后保留状态。其独立清单本次解析到 regex 1.13.2、regex-automata 0.4.19、regex-syntax 0.8.12、memchr 2.8.4、aho-corasick 1.1.5。

## 复跑

从仓库根目录执行。主机需要 QEMU user-mode、MinGW-w64 x86-64 链接器和配好 64 位前缀的 Wine。下面使用 PATH 中的常见命令名，可根据安装位置调整 runner 和 linker。

```bash
rustup target add --toolchain 1.85.1 aarch64-unknown-linux-musl x86_64-pc-windows-gnu
cargo +1.85.1 fetch --locked
export CARGO_BUILD_JOBS=1
host=$(rustc +1.85.1 -vV | awk '/^host: / {print $2}')
sysroot=$(rustc +1.85.1 --print sysroot)
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$sysroot/lib/rustlib/$host/bin/rust-lld"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUNNER=qemu-aarch64
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc-posix
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine

for target in aarch64-unknown-linux-musl x86_64-pc-windows-gnu; do
    cargo +1.85.1 test --locked --offline --target "$target" -p logbat-field-store --test equivalence
    cargo +1.85.1 test --locked --offline --target "$target" -p logbat-scan --lib -- \
        --test-threads=1 --skip chunked_diff_matches_whole_oracle --skip unaligned_starts
    cargo +1.85.1 test --target "$target" --manifest-path format/bytes/Cargo.toml --lib
done
```

前两条测试命令使用仓库根锁文件。第三条使用独立工作区的依赖解析。测试均执行仓库的 Rust 源码，以上结果仅用于功能验收。
