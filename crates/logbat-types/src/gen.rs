/// 固定种子。差分测试用 `SEED_DIFF`，基准用 `SEED_BENCH`。不要换成随机种子。
pub const SEED_DIFF: u64 = 0x6C6F_6762_6174_0001;
pub const SEED_BENCH: u64 = 0x6C6F_6762_6174_0002;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Newline {
    Lf,
    Crlf,
    /// 每 5 行一条 CRLF，其余 LF。行号从 0 计，`(i + 1) % 5 == 0` 用 CRLF。
    Mixed,
}

/// xorshift64。种子 0 会换成非零常数。算法冻结，快照测试锁第一行字节。
#[derive(Clone, Debug)]
pub struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    pub const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    /// `[0, n)`。`n == 0` 时返回 0。
    pub fn gen(&mut self, n: u32) -> u32 {
        if n == 0 {
            0
        } else {
            (self.next_u64() % u64::from(n)) as u32
        }
    }
}

/// 追加 `lines` 行 threadtime。
///
/// `bad_every == 0` 时没有坏行；否则第 `bad_every, 2*bad_every, ...` 行（1 起计）是
/// `not-threadtime {i}`，其中 `{i}` 是 0 起的行号。
/// 好行约 10% 带 `2024-` 年，小数位数多为 3，少量 6 或 9。标签按 logcat `%-8s` 在不足 8 字节时补空格。
pub fn append_threadtime(dst: &mut Vec<u8>, lines: u32, seed: u64, bad_every: u32, nl: Newline) {
    let mut rng = XorShift64::new(seed);
    const TAGS: [&[u8]; 6] = [
        b"Binder",
        b"Test",
        b"Test2",
        b"ActivityManager",
        b"wm",
        b"A",
    ];
    const LEVELS: &[u8] = b"VDIWEF";
    const WORDS: [&[u8]; 8] = [
        b"Caught",
        b"RuntimeException",
        b"permission",
        b"start",
        b"window",
        b"focus",
        b"binder",
        b"alpha",
    ];
    for i in 0..lines {
        if bad_every > 0 && (i + 1) % bad_every == 0 {
            dst.extend_from_slice(b"not-threadtime ");
            push_dec(dst, i);
            push_nl(dst, nl, i);
            continue;
        }
        // 抽数顺序冻结：年、月、日、时、分、秒、小数种类、pid、tid、级别、标签、词数、空消息。
        let use_year = rng.gen(10) == 0;
        let month = 1 + rng.gen(12);
        let day = 1 + rng.gen(28);
        let hour = rng.gen(24);
        let minute = rng.gen(60);
        let second = rng.gen(60);
        let frac_kind = rng.gen(20);
        let (frac, digits) = if frac_kind == 0 {
            (rng.gen(1_000_000_000), 9u32)
        } else if frac_kind < 4 {
            (rng.gen(1_000_000), 6)
        } else {
            (rng.gen(1_000), 3)
        };
        let pid = rng.gen(100_000);
        let tid = rng.gen(100_000);
        let level = LEVELS[rng.gen(6) as usize];
        let tag = TAGS[rng.gen(6) as usize];
        let nwords = 1 + rng.gen(5);
        let empty_msg = rng.gen(50) == 0;
        if use_year {
            push_width(dst, 2024, 4);
            dst.push(b'-');
        }
        push_width(dst, month, 2);
        dst.push(b'-');
        push_width(dst, day, 2);
        dst.push(b' ');
        push_width(dst, hour, 2);
        dst.push(b':');
        push_width(dst, minute, 2);
        dst.push(b':');
        push_width(dst, second, 2);
        dst.push(b'.');
        push_width(dst, frac, digits);
        dst.push(b' ');
        dst.push(b' ');
        push_width(dst, pid, 5);
        dst.push(b' ');
        dst.push(b' ');
        push_width(dst, tid, 5);
        dst.push(b' ');
        dst.push(level);
        dst.push(b' ');
        dst.extend_from_slice(tag);
        if tag.len() < 8 {
            for _ in tag.len()..8 {
                dst.push(b' ');
            }
        }
        dst.push(b':');
        if !empty_msg {
            for w in 0..nwords {
                dst.push(b' ');
                let word = WORDS[rng.gen(8) as usize];
                dst.extend_from_slice(word);
                let _ = w;
            }
        }
        push_nl(dst, nl, i);
    }
}

fn push_nl(dst: &mut Vec<u8>, nl: Newline, i: u32) {
    let crlf = match nl {
        Newline::Lf => false,
        Newline::Crlf => true,
        Newline::Mixed => (i + 1) % 5 == 0,
    };
    if crlf {
        dst.push(b'\r');
    }
    dst.push(b'\n');
}

fn push_dec(dst: &mut Vec<u8>, mut n: u32) {
    let mut buf = [0u8; 10];
    let mut i = 10;
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    dst.extend_from_slice(&buf[i..]);
}

fn push_width(dst: &mut Vec<u8>, mut n: u32, width: u32) {
    let mut buf = [0u8; 16];
    debug_assert!(width as usize <= buf.len());
    for i in (0..width as usize).rev() {
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    dst.extend_from_slice(&buf[..width as usize]);
}
