/// logcat threadtime 的级别。
///
/// 严重度与 lognote 的 `FormatConstants` 对齐：无级别 = 0，V = 1 … F = 6。
/// `Silent`（S）= 7，`Other` = 8。`at_least` 只在 V..=F 上做阈值，不把 S/Other 卷进来。
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Level {
    Verbose,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
    Silent,
    Other(u8),
}

impl Level {
    pub const fn from_byte(b: u8) -> Option<Self> {
        Some(match b {
            b'V' => Level::Verbose,
            b'D' => Level::Debug,
            b'I' => Level::Info,
            b'W' => Level::Warn,
            b'E' => Level::Error,
            b'F' => Level::Fatal,
            b'S' => Level::Silent,
            _ => return None,
        })
    }

    /// 0 保留给“没有级别”。本枚举的最小值是 1。
    pub const fn severity(self) -> u16 {
        match self {
            Level::Verbose => 1,
            Level::Debug => 2,
            Level::Info => 3,
            Level::Warn => 4,
            Level::Error => 5,
            Level::Fatal => 6,
            Level::Silent => 7,
            Level::Other(_) => 8,
        }
    }

    pub const fn as_byte(self) -> Option<u8> {
        Some(match self {
            Level::Verbose => b'V',
            Level::Debug => b'D',
            Level::Info => b'I',
            Level::Warn => b'W',
            Level::Error => b'E',
            Level::Fatal => b'F',
            Level::Silent => b'S',
            Level::Other(b) => b,
        })
    }
}

/// 级别过滤。bit `severity` 置位表示保留该严重度。bit 0 是未解析行。
///
/// 与 lognote 一致：`at_least` 保留未解析行，并保留 V..=F 里不低于阈值的级别。
/// S 与 Other 只有在对应 bit 被显式置上时才保留。
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct LevelFilter {
    pub mask: u16,
}

impl LevelFilter {
    pub const fn bits(mask: u16) -> Self {
        Self { mask }
    }

    pub const fn all() -> Self {
        Self { mask: 0x1FF }
    }

    pub const fn exact(level: Level) -> Self {
        Self {
            mask: 1 << level.severity(),
        }
    }

    /// 阈值过滤。`min` 为 V..=F 时：保留 raw，以及严重度在 `min.severity()..=6` 的级别。
    /// `min` 为 Silent 或 Other 时没有“以上”的阶梯，只保留 raw 和这个级别本身。
    pub const fn at_least(min: Level) -> Self {
        let sev = min.severity();
        let mut mask = 1u16; // raw
        if sev >= 1 && sev <= 6 {
            let mut s = sev;
            while s <= 6 {
                mask |= 1 << s;
                s += 1;
            }
        } else {
            mask |= 1 << sev;
        }
        Self { mask }
    }

    pub const fn allows(self, level: Option<Level>) -> bool {
        let bit = match level {
            None => 0,
            Some(level) => level.severity(),
        };
        self.mask & (1 << bit) != 0
    }
}

/// 一行是否保留。
///
/// - 级别必须被 `filter` 允许（未解析行看 bit 0）。
/// - `include_empty` 时不要求命中包含项；否则必须 `include_hit`（多项之间是 OR）。
/// - `exclude_hit` 为真则丢弃（排除项之间是 OR）。
///
/// 这是语义定义，不是性能实现。各候选集合必须与逐行调用本函数的结果一致。
pub const fn line_kept(
    level: Option<Level>,
    include_empty: bool,
    include_hit: bool,
    exclude_hit: bool,
    filter: LevelFilter,
) -> bool {
    filter.allows(level) && (include_empty || include_hit) && !exclude_hit
}
