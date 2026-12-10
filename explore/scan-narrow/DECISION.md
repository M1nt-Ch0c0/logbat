# scan-narrow：不改主线

热循环里先把 LF 收成紧凑下标、循环外再展开成 `LineSpan`，**不作为默认切行实现**。`scan_narrow` 留在本目录。不改 `crates/`。

同一份二进制上，协议跑了三次，中位差是 **+3.74%、−17.93%、+14.72%**。有两次三轮都更快且中位超过 3%，有一次三轮都更慢。差的绝对值远大于 3%，方向也不稳定。过不了「三轮都快，且中位至少快 3%」。

更早一版热循环（下标 0 的判断还在循环里）另有一次：中位 **−3.91%**，三轮里有一轮更慢。方向同样不稳。

## 比的是什么

- `wide`：直接调用 `logbat_scan::scan_avx2`。每发现一个 LF 就写一个 24 字节的 `LineSpan`。
- `narrow`：同一段对齐 AVX2（4×32，对齐加载）。热循环不 `push` `LineSpan`。每个 LF 收成一个 `u32`：低 31 位是块内下标，最低位是不是 CRLF。块首不对齐和块尾不足 32 字节的标量段写入同一张表。整段循环结束后再展开成 `LineSpan`。

平均行长 8388608 / 116102 ≈ 72.3 字节。主线每个 LF 写出 24 字节，和输入是同一个数量级。紧凑表每个 LF 只写 4 字节，但展开时 24 字节的 `LineSpan` 还是要写。多出来的是这张表的一趟写和一趟读，大约 116102 × 8 ≈ 0.9 MiB。热循环更短，展开把这段流量又加了回去。

没有 AVX-512。单块超过 2 GiB 时下标放不进 31 位，回退 `scan_scalar`，不截断绝对偏移。没有 AVX2 时逐字节记入同一张表再展开。空行照样记。基准这份 threadtime 本身没有空行；测试里 4096 个 LF、2048 个 CRLF 的空行都还在。

紧凑表放在 `thread_local`，跨调用复用。调用方的 `out` 本来就会留着，这张表不能每次再 malloc。计时前先各跑一次，把页和容量准备好，不计入 3 轮的热身。

## 8MiB 吞吐

`SEED_BENCH` threadtime，`Newline::Mixed`，前 8MiB，116102 行，空行 0。每次协议 3 轮，每轮热身 2 次、计时 10 次，`black_box`。轮换谁先跑。`taskset -c 0`。release：`opt-level=3`、`lto=thin`、`codegen-units=1`。Intel i5-14500，WSL2，`x86_64-unknown-linux-gnu`，rustc 1.100.1，`RUSTFLAGS` 为空。

最后一次写在 `data/results.json`（下表第 4 次）。前三次是同协议的重复，没有另存 JSON。

| 次 | 轮 0 wide / narrow | 轮 1 | 轮 2 | 中位差 | 三轮都更快 |
| --- | --- | --- | --- | ---: | --- |
| 1（旧热循环） | 13351.7 / 13875.3 | 14439.2 / 13813.5 | 14687.0 / 14801.9 | −3.91% | 否 |
| 2 | 11506.2 / 11594.9 | 11566.8 / 11936.0 | 9523.9 / 13821.8 | +3.74% | 是 |
| 3 | 12097.7 / 10032.1 | 12224.5 / 10490.9 | 13001.8 / 9421.3 | −17.93% | 否 |
| 4 | 11395.2 / 12685.6 | 10738.5 / 12972.6 | 11058.1 / 12276.8 | +14.72% | 是 |

单位是 MiB/s。同一次里面两轮可以差一两千 MiB/s，WSL2 上 10 次 × 约 0.6 ms 的计时会被调度抖一下就拉开。3% 落在这个噪声里面。

## 热循环

`objdump -d -M intel`，`target/release/scan-narrow-bench` 里的 `scan_narrow_avx2`。`vpbroadcastb` 在 128 字节循环外，只做一次。回边是 `sub rax, -128`。没有 zmm，没有 `kmov` / `vpternlog`。

```
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+rax]
vpmovmskb r10d, ymm1
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+rax+0x20]
vpmovmskb r9d, ymm1
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+rax+0x40]
vpmovmskb r8d, ymm1
vpcmpeqb ymm1, ymm0, YMMWORD PTR [r13+rax+0x60]
vpmovmskb edi, ymm1
; 四个掩码都是 0 就直接 +128
tzcnt  r11d, r10d
add    r11, rax
cmp    BYTE PTR [r13+r11-1], 0xd
sete   r14b
lea    r11d, [r14+r11*2]          ; bit0 = CRLF，高位 = 下标
mov    DWORD PTR [rsi+rdx*4], r11d
```

主线 `scan_avx2_inner` 的对应位置是：每个 LF 做容量检查，再写两个 `QWORD` 加一个终结符字节，并更新 `line_start`。`narrow` 把这三笔写挪到循环后的 `expand_records`。展开本身仍是每行三次写，前面还要再读回那个 `u32`。热循环省下的，和多出来的一趟，大小差不多，所以吞吐落在噪声里，而不是稳定地快一截。

## 结论

不改主线。紧凑下标没有稳定超过直接写 `LineSpan` 的 AVX2。默认扫描仍是 `scan_avx2`。
