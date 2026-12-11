# 文件、格式、筛选与排查现场

表中行号均为未筛选的原始行号，从 0 起。除特别说明外，每项重新打开 `six.log`，使用 threadtime 分栏、最低级别 V、空筛选、空书签。口径“1.2”按固定发布版比对，“v1”按现有 API 契约，“建议”供产品验收采用。当前实现的已知差异集中在[执行索引](README.md)。

## 文件

| 编号 | 输入与操作 | 通过条件 | 口径 |
| --- | --- | --- | --- |
| FILE-01 | 打开上游 `upstream.log`，依次查看全文、筛 RuntimeException、Tag 填 `^Binder$`、清空条件后设 W 及以上 | 全文 78 行，77 为空行。正文查询得到 0、7、…、70 共 11 行，Tag 得到 33 行，级别得到 45 行且含 77。各次独立筛选 | 1.2 实测 |
| FILE-02 | 先打开 six，再以“打开”选择仅一行的 `append.log`。另用零字节 `empty.log` 打开 | 新窗口数据分别是唯一的 `new-line` 和零行。前一文件的未保存选中行不指向新文件 | 1.2 |
| FILE-03 | 一次选择 six、append 打开，再用先打开 six 后“追加”重复。单独试拖入和按住追加修饰键拖入 | 两种合并顺序都保留 six 的六行，随后是含第二个文件路径的 APPEND LOG 分隔行，最后是 `new-line`。追加前给原行 2 的书签仍指向 `idle` | 1.2 |
| FILE-04 | 以同一路径打开内容 `old`，将文件换成 `new`、`last` 两行，再用重新加载按钮或文件模式的重载快捷键 | 当前文件只显示新两行，顺序正确，不会启动 ADB 或把旧行追加回来 | 1.2 |
| FILE-05 | 打开裸 CR 样本 `left\rright\n`，分别在 LogNote 和 v1 原始入口检查行及原字节 | 1.2 为 `left`、`right` 两行。v1 为一行，原文中保留 CR。来源导出逐字节等于输入。分别记录两项判定 | 两种契约 |
| FILE-06 | 打开含空格、中文的路径，在文件选择框取消另一次打开，再尝试不存在的文件 | 正确路径成功。取消保留原现场，打开失败能看到路径和错误，仍能读取之前的日志 | 建议／v1 |
| FILE-07 | 打开一个无末尾换行文件，再追加另一个无末尾换行文件，内容分别为 `same`、`tail` | 两个来源各有一条完整记录，后者不会拼成 `sametail`。兼容界面的追加分隔行另按 FILE-03 核对 | v1／1.2 |

[官方样例](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/test_log.txt) · [发布版文件模式](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md#L48) · [重载反馈](https://github.com/cdcsgit/lognote/issues/19)

## 格式

| 编号 | 输入与操作 | 通过条件 | 口径 |
| --- | --- | --- | --- |
| FMT-01 | threadtime 打开 six，对比首行和短行 `broken row`，切换“分栏／整行” | 首行七字段为 01-02、10:00:00.000、101、11、I、Net、timeout reach。分栏短行的前六格为空，最后一格是完整短行。整行保留原始头部和内部空格 | 1.2 实测 |
| FMT-02 | 切换 plain text，打开 `long.log`，读首尾及第二行 | 首行是一个正文列，以 BEGIN 开头、END 结尾，中间含 MID。行 1 为 after。换行只来自输入 | 1.2 实测 |
| FMT-03 | 选 Android Studio 打开 `studio.log`，再选 logcat -v time 打开 `time.log` | 前者七列，PID 栏是 1351-2455、Tag 是 Test0、Package 是 TestPackage、级别 W。后者六列，级别 W、Tag Test0、PID 1376。两个正文的 keep 与 spaces 之间均有两个空格 | 1.2 实测 |
| FMT-04 | 默认 threadtime 打开 `tags.log`，在 Tag 框分别查 `^zygote$` 和 `^PackageManager$` | 分别仅得到原行 0 和 1。紧贴 Tag 的冒号不参与 Tag 匹配 | 1.2 实测，#8 |
| FMT-05 | 打开 `tags.log`，切换到内建 logcat multi separator，查看行 2、3，核对格式设置的样例预览与实际表格 | 两行 PID/TID 都是 0。行 2 的 Tag 是 `Team Tag]}`，正文 `spaced tag`。行 3 的 Tag 为空，正文 `empty tag` | 1.2 实测，#22 |
| FMT-06 | 建立三列自定义格式，以分号拆 `custom.log`，指定列 PID、等级、正文，把 NOTICE 映射为 I、ALERT 映射为 E。保存重开并设最低 W | 两行预览与正式表格一致，最低 W 只留下 PID 102 和正文 second。重开后列名、正文位置和等级映射仍可用 | 1.2 配置能力 |
| FMT-07 | 复制一个格式、改名并调整列顺序，再删除副本。另存一份含无效分隔正则的修改 | 副本可单独使用，原格式的样例和列不变。无效修改能定位到分隔表达式，之前有效格式仍可打开文件 | 1.2 操作／建议错误处理 |

[上游五种内建格式和样例](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/FormatManager.kt#L286) · [带冒号的 Tag](https://github.com/cdcsgit/lognote/issues/8) · [空 Tag、带空格 Tag 和零 PID](https://github.com/cdcsgit/lognote/issues/22)

## 筛选与高亮

| 编号 | 输入与操作 | 通过条件 | 口径 |
| --- | --- | --- | --- |
| FLT-01 | 清空正文、输入 timeout、再以竖线连接 timeout 和 panic 两个包含词 | 各次原行集合为 0–5、{0,1}、{0,1,3}。清空恢复全文，结果按原顺序 | 1.2 |
| FLT-02 | 正文输入 `timeout\|-ignore`，再试独立的包含 timeout 和排除 ignore | LogNote 原表达式只出 0。v1 用分开的 show/hide 也只出 0。只给 show 传入原表达式是单独对照项 | 两种契约 |
| FLT-03 | Tag 分别输入 Net、-Disk，再将 Tag=Net、PID=105 一起启用，最后把 PID 换成 101 | 依次为 {0,3}、{0,2,3,4,5}、空、{0}。切换或禁用其中一列只影响该列条件。用 TID=14 可单独找回 3 | 1.2 |
| FLT-04 | 最低级别在 V、W、E 间切换，再去掉阈值 | W 包含 {1,3,5}，E 包含 {3,5}。无等级的短行保留，清除后回到全部 6 行 | 1.2 |
| FLT-05 | 在正文框找 SoloTag，分别使用分栏与整行 | 分栏没有结果，整行仅有行 2。在专门的 Tag 框查 SoloTag 能命中 2 | 1.2 |
| FLT-06 | 关闭大小写敏感查 STRASSE，再打开。另对 TIMEOUT 做相同操作 | 对含 Straße 的行，1.2 忽略大小写时得 4，区分时为空。ASCII 对照在忽略时得 {0,1}，区分时为空。v1 的 ASCII 折叠单列记录 | 两种契约 |
| FLT-07 | 查 `code[0-9]+`，再查 `(?<=code)42` | 第一式命中行 3。第二式在 1.2 也命中 3，v1 报 Invalid 且保留上个有效视图。发布支持的正则范围按这两个操作分别记录 | 两种契约 |
| FLT-08 | 正文填 `#1timeout`。保留该筛选，独立高亮填 reach，再把查找词改为 ignore，开关颜色标记匹配 | 两条 timeout 均可见，颜色标记不成为字面查询词。切换独立高亮或查找只改变相应文本样式／命中位置。点击原行身份仍为 0、1 | 1.2 |
| FLT-09 | 开启增量后逐字输入 timeout。关闭增量，修改为 panic 并显式应用。通过筛选管理器点击一个规则替换，再以追加操作加入另一条 | 已应用的筛选结果与直接输入相同。替换后旧词消失，追加后两个词都存在。切换编辑框单行、多行、着色样式后结果集合相同 | 1.2 |
| FLT-10 | 从有效的 timeout 切到无效 `[`，恢复后查 `alpha\|beta` 这个字面竖线词（输入时在竖线前加反斜杠），再查 panic | 对有效字面竖线支持给出行 4，对不支持的表达式给出可见错误。两条分支均须能继续查 panic 得到 3。记录实际支持分支。1.2 模型在转义竖线样例抛出正则异常，本项以可恢复为产品目标 | 建议 |
| FLT-11 | 开关正文、Tag 条件的使能按钮，暂时关闭再开启。在最近输入中选回此前有效的表达式 | 关闭时条件暂时退出计算，重新启用恢复同一表达式和命中。历史选择与重新输入结果一致 | 1.2 |

[筛选语法](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/LogTableModel.kt#L408) · [筛选管理器与文字样式](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md#L92) · [六行对照记录](../review/lognote-parity-results.json)

## 书签、查找与导出

| 编号 | 输入与操作 | 通过条件 | 口径 |
| --- | --- | --- | --- |
| NAV-01 | 标记行 2，再筛 timeout，然后打开“仅书签”，接着关闭该模式 | 三次依序得到 {0,1,2}、{2}、{0,1,2}。撤销行 2 的书签后得到 {0,1} | 1.2 |
| NAV-02 | 选中 0 和 3 两行批量切换书签，查看仅书签，再对同一选择切换一次 | 第一次只见 0 和 3，第二次为空。正文和原始文件不因加标而修改 | 1.2 |
| NAV-03 | 无书签，保持 timeout 筛选。在全文窗格从行 0 找 idle，再在筛选窗格找 idle | 全文跳到原行 2，筛选结果保持 {0,1}。筛选窗格提示无结果，全文选中位置能辨认 | 1.2 |
| NAV-04 | 全文从行 0 向后找 timeout，再向后、再向前。分别以查找栏按钮及 F4/F3 操作 | 先到 1，越过末次命中时报告找不到，选择仍在 1。向前回到 0。更改查找条件不会改变筛选结果 | 1.2 |
| NAV-05 | 全文跳到原行 3，再试跳到文件末尾、开头和越界行。对空文件重复 | 合法定位显示 E 级消息 panic code42、末行或首行。越界／空文件不跳到其他来源，不崩溃。按真实原行核对，避免把筛选行序号当原行 | 1.2／建议边界 |
| NAV-06 | 打开两个含相同正文 same 的来源，只标第二个。筛选、分页、追加、恢复视图后定位该标记 | 标记仍解析到第二个来源的同一行。来源内容已更换且无法确认身份时报告无法定位 | v1 |
| OUT-01 | 筛 timeout，分别在分栏和整行模式保存 Full、Filtered，作为文本按行重新打开 | Full 均为 6 行，Filtered 为 2 行。分栏筛选导出是 timeout reach、timeout ignore 两行正文。整行筛选导出含各自完整头部。另用 v1 Selection::Filtered 核对原行内容和 LF | 两种契约 |
| OUT-02 | 整行模式同时选中原行 0 和 3，使用 Copy selected lines，粘贴纯文本。再打开这两行的完整文本视图，从中选两行复制 | 剪贴板里两条记录按顺序分开，原行 1、2 未混入。文本视图中跨行选区的换行得以保留。剪贴板按平台换行比较，原始字节导出另验 | 1.2，#23 |
| OUT-03 | 分别试空筛选结果导出、取消选择导出目标、目标不可写时导出和重试 | 空结果写出零行。取消或写入失败保留原目标内容，成功重试只发布一份完整结果 | 建议／v1 |
| OUT-04 | 打开 `mixed.bin`，从 v1 按来源导出，再按全部行导出 | 来源与输入逐字节相同，含无效 UTF-8、NUL、CRLF 和未封尾末行。行文本导出把终结符统一成 LF，最后补一个 LF。显示层的替代字符不会写回来源 | v1 |

[查找目标](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md#L125) · [保存窗口内容](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/LogTableModel.kt#L1783) · [复制多行回归](https://github.com/cdcsgit/lognote/issues/23)

## 最近文件、偏好和迁移

| 编号 | 输入与操作 | 通过条件 | 口径 |
| --- | --- | --- | --- |
| CFG-01 | 打开 Filter by File。分别给 A、B 设置不同筛选和书签，正常退出后从“最近文件”依序重开 | A 恢复 A 的筛选和书签，B 恢复 B 的，路径可区分。同名、不同目录的文件不会共用一套设置 | 1.2 |
| CFG-02 | 在官方 1.2 的独立配置目录用 six 保存 timeout、行 2 的书签，退出确认有 `lognote_recents.xml`。把配置副本用于迁移 | 恢复后筛选字符串与书签指向同一条 idle，原 XML 哈希不变。记录无法定位的文件／书签。当前 v1 对这份 XML 的已知结果为 Invalid | 迁移建议，已有差异 |
| CFG-03 | 在 1.2 分别保存自定义格式和列名、筛选预设及历史、命令预设、触发器和常用包选择，复制整个配置目录，关闭所有外部动作后导入 | 至少逐项核对名称、值、顺序、启用配置和单次模式。无法导入的项列出名称与原因。再导入不生成重复项，不执行历史动作。只恢复 recent 不算覆盖此项 | 迁移建议 |
| CFG-04 | v1 保存一个命名预设和一份完整视图。改动筛选、格式、查找、书签，再分别恢复 | 预设恢复过滤条件。完整视图恢复其保存的格式、过滤、查找、书签、来源映射。损坏或未知版本保持先前修订 | v1 |
| CFG-05 | 使用两个隔离配置目录，分别首次启动、保存偏好、重启。删除其中一份可选的触发器配置后再启动 | 两份配置独立，缺省项使用默认值。可打开、筛选和退出。记录不可读或损坏配置的诊断，保留原文件供恢复 | 1.2 配置路径／建议错误处理 |
| CFG-06 | 如验收对象含上游主分支用户，另提供该版本生成的 `lognote.json` 和 `lognote-history.json` | 单独列明识别的版本与恢复项，核对两文件成对加载。1.2 的 XML 迁移记录只计入 CFG-02、03 | 后续兼容候选 |

[1.2 最近文件结构](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/src/com/blogspot/cdcsutils/lognote/RecentFileManager.kt#L53) · [1.2 的配置目录](https://github.com/cdcsgit/lognote/blob/81908c2446d11ccbac9fc462bb14868f24c1f65d/README.md#L21) · [主分支配置迁移](https://github.com/cdcsgit/lognote/blob/994704eae53c1e65d5700f9150e69854da4bd046/src/com/blogspot/cdcsutils/lognote/AppDataManager.kt#L777)
