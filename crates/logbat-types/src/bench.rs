use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

/// 一次测量。吞吐按 `input_bytes * iters / elapsed` 计算，单位 MiB/s（1024²）。
/// 索引查找这类没有“扫过的字节”的测量把 `input_bytes` 留 0，吞吐为 `None`。
#[derive(Clone, Debug)]
pub struct Sample {
    pub operator: String,
    pub candidate: String,
    pub input_bytes: u64,
    pub input_lines: u64,
    pub iters: u64,
    pub elapsed_ns: u128,
    /// 单次调用延迟，通常等于 `elapsed_ns / iters`。短缓冲另见下面两个字段。
    pub latency_ns: f64,
    pub throughput_mib_s: Option<f64>,
    /// 64 字节输入的单次延迟。扫描类算子必填。
    pub short64_ns: Option<f64>,
    /// 4 KiB 输入的单次延迟。
    pub short4k_ns: Option<f64>,
    /// 该次调用净增的输出缓冲字节，或实现自己计数的分配。快路径应能报 0。
    pub alloc_bytes: Option<u64>,
    /// 索引或候选集合占用的字节。
    pub index_bytes: Option<u64>,
    /// `scalar`、`memchr`、`avx2`、`detect-once`、`detect-every-call`。
    /// `detect-every-call` 的计时区间必须包含运行时 CPU 特性检测。
    pub dispatch: String,
    pub notes: String,
}

#[derive(Clone, Debug)]
pub struct Machine {
    pub cpu_brand: String,
    pub target: String,
    pub rustc: String,
    pub opt_level: String,
    pub os: String,
    pub rustflags: String,
}

impl Machine {
    pub fn current() -> Self {
        Self {
            cpu_brand: cpu_brand(),
            target: env!("LOGBAT_TARGET").to_string(),
            rustc: env!("LOGBAT_RUSTC").to_string(),
            opt_level: env!("LOGBAT_OPT_LEVEL").to_string(),
            os: std::env::consts::OS.to_string(),
            rustflags: env!("LOGBAT_RUSTFLAGS").to_string(),
        }
    }
}

pub fn mib_per_s(bytes: u64, iters: u64, elapsed_ns: u128) -> Option<f64> {
    if bytes == 0 || elapsed_ns == 0 || iters == 0 {
        return None;
    }
    let total = bytes as f64 * iters as f64;
    let secs = elapsed_ns as f64 / 1e9;
    Some(total / secs / (1024.0 * 1024.0))
}

pub fn latency_ns(elapsed_ns: u128, iters: u64) -> f64 {
    if iters == 0 {
        return 0.0;
    }
    elapsed_ns as f64 / iters as f64
}

/// 先热身 `warmup` 次，再计 `iters` 次。调用方要用 `std::hint::black_box` 包住输入和输出。
pub fn time_ns(warmup: u64, iters: u64, mut f: impl FnMut()) -> u128 {
    for _ in 0..warmup {
        f();
    }
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    start.elapsed().as_nanos()
}

pub fn cpu_brand() -> String {
    #[cfg(target_arch = "x86_64")]
    {
        unsafe { brand_x86_64() }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        "non-x86_64".to_string()
    }
}

#[cfg(target_arch = "x86_64")]
unsafe fn brand_x86_64() -> String {
    use std::arch::x86_64::__cpuid;
    let max = __cpuid(0x8000_0000).eax;
    if max < 0x8000_0004 {
        return "unknown".to_string();
    }
    let mut bytes = [0u8; 48];
    for (i, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
        let r = __cpuid(leaf);
        for (j, v) in [r.eax, r.ebx, r.ecx, r.edx].into_iter().enumerate() {
            bytes[i * 16 + j * 4..i * 16 + j * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn opt_f64(v: Option<f64>) -> String {
    match v {
        Some(n) if n.is_finite() => format!("{n:.6}"),
        _ => "null".to_string(),
    }
}

fn opt_u64(v: Option<u64>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "null".to_string(),
    }
}

/// 本地复测与仓库中的参考记录分开存放。
pub fn bench_report_path(package: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/bench-results")
        .join(package)
        .join("results.json")
}

pub fn write_report(path: &Path, machine: &Machine, samples: &[Sample]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = fs::File::create(path)?;
    writeln!(f, "{{")?;
    writeln!(f, "  \"machine\": {{")?;
    writeln!(f, "    \"cpu_brand\": \"{}\",", json_escape(&machine.cpu_brand))?;
    writeln!(f, "    \"target\": \"{}\",", json_escape(&machine.target))?;
    writeln!(f, "    \"rustc\": \"{}\",", json_escape(&machine.rustc))?;
    writeln!(f, "    \"opt_level\": \"{}\",", json_escape(&machine.opt_level))?;
    writeln!(f, "    \"os\": \"{}\",", json_escape(&machine.os))?;
    writeln!(f, "    \"rustflags\": \"{}\"", json_escape(&machine.rustflags))?;
    writeln!(f, "  }},")?;
    writeln!(f, "  \"samples\": [")?;
    for (i, s) in samples.iter().enumerate() {
        let comma = if i + 1 == samples.len() { "" } else { "," };
        writeln!(f, "    {{")?;
        writeln!(f, "      \"operator\": \"{}\",", json_escape(&s.operator))?;
        writeln!(f, "      \"candidate\": \"{}\",", json_escape(&s.candidate))?;
        writeln!(f, "      \"input_bytes\": {},", s.input_bytes)?;
        writeln!(f, "      \"input_lines\": {},", s.input_lines)?;
        writeln!(f, "      \"iters\": {},", s.iters)?;
        writeln!(f, "      \"elapsed_ns\": {},", s.elapsed_ns)?;
        writeln!(f, "      \"latency_ns\": {:.3},", s.latency_ns)?;
        writeln!(f, "      \"throughput_mib_s\": {},", opt_f64(s.throughput_mib_s))?;
        writeln!(f, "      \"short64_ns\": {},", opt_f64(s.short64_ns))?;
        writeln!(f, "      \"short4k_ns\": {},", opt_f64(s.short4k_ns))?;
        writeln!(f, "      \"alloc_bytes\": {},", opt_u64(s.alloc_bytes))?;
        writeln!(f, "      \"index_bytes\": {},", opt_u64(s.index_bytes))?;
        writeln!(f, "      \"dispatch\": \"{}\",", json_escape(&s.dispatch))?;
        writeln!(f, "      \"notes\": \"{}\"", json_escape(&s.notes))?;
        writeln!(f, "    }}{comma}")?;
    }
    writeln!(f, "  ]")?;
    writeln!(f, "}}")?;
    Ok(())
}

/// 由大输入测量填充一条样本。短缓冲延迟由调用方另外测好后填入。
pub fn sample_from_elapsed(
    operator: &str,
    candidate: &str,
    input_bytes: u64,
    input_lines: u64,
    iters: u64,
    elapsed_ns: u128,
    dispatch: &str,
    notes: &str,
) -> Sample {
    Sample {
        operator: operator.to_string(),
        candidate: candidate.to_string(),
        input_bytes,
        input_lines,
        iters,
        elapsed_ns,
        latency_ns: latency_ns(elapsed_ns, iters),
        throughput_mib_s: mib_per_s(input_bytes, iters, elapsed_ns),
        short64_ns: None,
        short4k_ns: None,
        alloc_bytes: None,
        index_bytes: None,
        dispatch: dispatch.to_string(),
        notes: notes.to_string(),
    }
}
