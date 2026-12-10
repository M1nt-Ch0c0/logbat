# threadtime 解析选型

机器：Intel Core i5-14500（L2 合计 7.5 MiB，L3 24 MiB），`x86_64-unknown-linux-gnu`，rustc 1.100.1，`opt-level=3`、thin LTO。数据是 `SEED_BENCH`、`bad_every=0`、去掉 LF 之后的行内容。8 MiB 热身 3 次、计时 15 次；64 MiB 热身 1 次、计时 3 次。`alloc_bytes` 只包解析调用本身，四个候选都是 0。

## 候选

- `parse_baseline`：游标按字段定宽前进，分隔符逐个比较。
- `parse_table`：256 项类别表（数字、空格、冒号、其它）。先扫连续段，再按段长解释，不走定宽下标。
- `parse_swar`：无年份的 `MM-DD HH:MM:SS.D` 做两次非对齐 `u64` 加载，有年份的前 24 字节做三次。分隔符用掩码比对，数字位用半字节判定。pid、tid、标签再走标量。

三个都返回 `ParsedLine`，快路径不分配 `String`。坏行只留整行 `content`。行尾的 `\r` 判坏行，避免把没剥干净的 CRLF 吃进消息；消息中间的 `\r` 仍当普通字节。

## 8 MiB

约 8388639 字节、118073 行。

| 候选 | 吞吐 | 每行 |
| --- | --- | --- |
| baseline | 1309.4 MiB/s | 51.75 ns |
| table | 1232.0 MiB/s | 54.99 ns |
| swar | 1544.5 MiB/s | 43.87 ns |
| chosen | 1491.7 MiB/s | 45.42 ns |

64 MiB（67108902 字节、944606 行）同一顺序：1342.1、1205.1、1540.1、1524.9 MiB/s。单行约 61 字节：34.5、51.2、28.4、27.0 ns。

## 采用

`parse_chosen` 调用 `parse_swar`。

8 MiB 上 SWAR 比基线高约 18%，比类别表高约 25%；64 MiB 上仍是 1540 对 1342 对 1205。这不是噪声。`chosen` 和 `swar` 是同一种实现，8 MiB 上差约 3%，64 MiB 上差约 1%，单行上 chosen 还略快，按同一次进程里的先后抖动处理，不另写一份函数体。

## 落选

- 基线更短，但 8 MiB 慢 18%，超出噪声，不能为了简单退回去。
- 类别表在短行上最差（61 字节 51 ns，SWAR 是 28 ns）。每字节查表，前缀又不是变长扫描能占便宜的形状。
- 手写汇编没有进表，也没有当成 `parse_chosen`。release 汇编里无年份热路径是两次 `mov r64, [mem]`，两组分隔符掩码用 `and/xor/or` 合成一次 `jne`，数字判定是 `and/xor/add/and/or`。通过之后用 `lea r, [r+r*4]` 乘 10 取出月日时分秒。检查段没有退回逐字节装载。64 位掩码本来就要 `movabs`，手写汇编去不掉这几条，也稳不过这段 `lea`。按「赢不了就不要合入」处理。

## 其它

测试和基准要直接用 `logbat_types` 的生成器与 `parse_cases`，所以在本 crate 加了指向同一路径的 dev-dependency。没有新增第三方 crate。
