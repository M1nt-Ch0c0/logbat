# SSE4.2 `pcmpestri` 不作为默认

`scan_sse42` 留在本探索包。不改 `crates/`，也不把它接到库的默认扫描上。

同一块 `SEED_BENCH`、Mixed、正好 8 MiB 的 threadtime（4 KiB 和 64 B 是它的前缀），`taskset -c 0`，release（`opt-level=3`、`lto=thin`、`codegen-units=1`）。三条 8 MiB 吞吐：

| 候选 | 8 MiB MiB/s | 4 KiB MiB/s | 64 B 延迟 |
| --- | ---: | ---: | ---: |
| `scan_scalar` | 1402.0 | 1474.1 | 48.3 ns |
| `scan_sse42` | 3667.4 | 5481.4 | 14.7 ns |
| `scan_avx2_intrin` | 8835.9 | 20529.8 | 9.0 ns |

8 MiB 上 AVX2 是 `pcmpestri` 的 2.41 倍。64 B、4 KiB、8 MiB 都是 AVX2 最快。`pcmpestri` 比标量快，但不够当默认。数字在 `data/results.json`。输出 `Vec` 在计时前已留好容量，`alloc_bytes` 为 0。116102 行，三个候选逐行相同。

## 语义没有为成绩改过

断行规则只有一份，和 `CONTRACT.md` 第 4 节一致：只在 LF 断行；紧挨着的 CR（含上一块最后一个字节）合成 CRLF；裸 CR 算内容；空行保留；`eof` 才把半行以 `terminator_len = 0` 发出去。测试里的 oracle 不调用 `scan_scalar`。

`pcmpestri` 不是 `pcmpistri`。imm8 = `_SIDD_UBYTE_OPS | _SIDD_CMP_EQUAL_ANY | _SIDD_LEAST_SIGNIFICANT` = 0。针是 `{0x0A, 0x0D}`，EAX = 2，EDX = 这一窗的真实长度。窗不满 16 时先拷进零填充的栈缓冲再下指令，不越界读，也不把长度放宽到 16。命中后从下一个字节继续，同一窗里的后续空行还会再进 `pcmpestri`。窗尾的 CR 用 `carry_cr` 带给下一窗。没有少报空行，没有只扫一部分窗口。

本机 i5-14500 有 SSE4.2、AVX2、BMI1，没有 AVX-512。二进制里 `pcmpestri` 1 条、`pcmpistri` 0 条、`zmm` / `kmov` / `vpternlog` 0 条。

## 汇编

`scan_sse42_raw` 的热路径（Intel 语法）：

```text
movdqu xmm0, XMMWORD PTR [rsi]     ; 16 字节窗，允许未对齐
mov    eax, 0x2                    ; 针长
mov    edx, ebp                    ; EDX = min(剩余, 16)
pcmpestri xmm1, xmm0, 0x0          ; Equal Any，ECX = 下标
movsxd r12, ecx
cmp    rbp, r12                    ; idx >= n 则这一窗没有 CR/LF
```

`.rodata` 里针的低字节是 `0a 0d 00 00`。`movd` 会把 xmm 的其余字节清零，EAX = 2 时只用前两字节。尾部是 `xorps` 清出 16 字节零、`memcpy` 剩余字节、再执行同一条 `pcmpestri`，EDX 仍是剩余长度。

`scan_avx2_raw` 没有手写汇编。编译器把两次比较收成：

```text
vmovdqu  ymm1, YMMWORD PTR [rdx+rdi*1]
vpcmpeqb ymm0, ymm1, [rip+0x95e0]  ; 32 字节 0x0A
vpcmpeqb ymm1, ymm1, [rip+0x9620]  ; 32 字节 0x0D
vpor     ymm1, ymm0, ymm1
vpmovmskb ebp, ymm1
test     ebp, ebp
je       no_cr_lf                  ; 指针 +32，不依赖微码结果
vpmovmskb r14d, ymm0               ; 有命中才单独取出 LF 掩码
tzcnt    r13d, ebp                 ; BMI1，逐个命中
```

`scan_scalar` 仍是逐字节 `cmp` 0x0A / 0x0D，没有被自动向量化成宽比较。标量落后不是因为故意把它写残。

## 为什么输

uops.info 没有 Raptor Lake 单独一行。本机 P 核是 Raptor Cove，最近的公开 P 核表是 Alder Lake-P（Golden Cove）。WSL2 这次只露出 6 个带超线程的核，绑在 cpu 0 上。

`PCMPESTRI xmm, xmm, imm8`（Alder Lake-P）：

- 8 µop，其中 4 个来自微码序列器，占复杂译码器。
- 端口 `3*p0+2*p015+1*p06+1*p1+1*p5`。
- 实测吞吐 4.00 周期/条（循环展开都是 4）。
- XMM → ECX / 标志 ≤12 周期；EAX 或 EDX → ECX 是 16 周期。

一条指令最多看 16 字节，而且只交出一个下标。窗里有 LF 时，剩下的字节要再发一条。日志大约 72 字节一行，空窗是大头，但循环仍要为每 16 字节付一次微码，并且要用 ECX 判断这一窗有没有命中。

对照（同样是 Alder Lake-P）：

- `VPCMPEQB ymm, ymm, ymm`：1 µop，延迟 1，吞吐 0.50，端口 p01。
- `VPMOVMSKB r32, ymm`：1 µop，延迟 ≤4，吞吐 1.00，端口 p0。

32 字节一次做完两路比较，掩码里所有 CR/LF 用 `tzcnt` 走完。没有命中时指针 `+32`，不站在微码指令的延迟上。所以 8 MiB 是 8836 对 3667 MiB/s，不是测量噪声。4 KiB 差距更大（20530 对 5481），因为数据在缓存里，指令吞吐更露骨。

来源：

- [PCMPESTRI](https://uops.info/html-instr/PCMPESTRI_XMM_XMM_I8.html)
- [VPCMPEQB ymm](https://uops.info/html-instr/VPCMPEQB_YMM_YMM_YMM.html)
- [VPMOVMSKB r32, ymm](https://uops.info/html-instr/VPMOVMSKB_GPR32_YMM.html)
