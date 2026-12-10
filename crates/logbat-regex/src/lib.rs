//! 正则竞速。裁判是 [`logbat_filter::regex_line_hits`]：每一行内容单独做 haystack。
//!
//! 不是 `java.util.regex`。没有反向引用和环视。`unicode` 必须关掉，大小写不敏感只折叠 ASCII。
//! `^` / `$` 是这一行内容的首尾，不是整个文件。模式 `foo\nbar` 不能因为文件里相邻两行就命中。
//! 不要重写引擎。禁止按下面这些模式字符串写死分支；「语法上是纯字面量就走 memmem」可以。
//!
//! 得分是 64MiB 上全部模式（含隐藏模式）的搜索时间之和，越低越好。编译时间单独记，不计入得分。
//! 结果和裁判不一致就出局。

use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use logbat_filter::regex_line_hits;
use logbat_scan::scan_scalar;
use logbat_types::{
    append_threadtime, sample_from_elapsed, write_report, ByteSpan, Machine, Newline, Sample,
    ScanState, SEED_BENCH,
};

/// 公开模式。隐藏模式见 [`hidden_pattern`]，比赛一样要跑，一样要对。
pub fn bench_patterns() -> &'static [(&'static str, bool)] {
    &[
        ("Caught", false),
        ("error|fatal", false),
        ("[0-9]{4,}", false),
        ("binder", true),
        ("Caught.*window", false),
    ]
}

/// 不在公开表里。实现不能因为看到这个字符串就走专用路径。
pub fn hidden_pattern() -> (&'static str, bool) {
    ("alpha.{0,80}Caught", false)
}

pub fn all_patterns() -> Vec<(&'static str, bool)> {
    let mut v = bench_patterns().to_vec();
    v.push(hidden_pattern());
    v
}

/// 编译一次，然后对一组不含终结符的行内容做搜索。
///
/// `hits` 必须先清空 `out`，再写入升序、不重复的行号。行号是 `lines` 的下标。
/// 行内容是 `file[span.start as usize..span.end as usize]`，调用方保证区间落在 `file` 里且互不重叠。
pub trait Rex: Sized {
    fn compile(pattern: &str, case_insensitive: bool) -> Result<Self, String>;
    fn hits(&self, file: &[u8], lines: &[ByteSpan], out: &mut Vec<u32>) -> Result<(), String>;
}

/// 和逐行 `regex_line_hits` 比对。无效模式必须返回非空错误。
pub fn check_rex<R: Rex>(file: &[u8], lines: &[ByteSpan]) -> Result<(), String> {
    let slices = slices_of(file, lines)?;
    for (pattern, fold) in all_patterns() {
        check_one::<R>(file, lines, &slices, pattern, fold)?;
    }
    let err = R::compile("(", false).map(|_| ()).map_err(|e| e);
    match err {
        Err(text) if !text.is_empty() => {}
        Err(_) => return Err("invalid pattern must return non-empty error".into()),
        Ok(()) => return Err("invalid pattern must fail to compile".into()),
    }
    Ok(())
}

fn check_one<R: Rex>(
    file: &[u8],
    lines: &[ByteSpan],
    slices: &[&[u8]],
    pattern: &str,
    fold: bool,
) -> Result<(), String> {
    let expect = regex_line_hits(slices, pattern, fold).map_err(|e| format!("oracle {pattern}: {e}"))?;
    let rex = R::compile(pattern, fold).map_err(|e| format!("compile {pattern}: {e}"))?;
    let mut got = Vec::new();
    rex.hits(file, lines, &mut got)
        .map_err(|e| format!("hits {pattern}: {e}"))?;
    if got != expect {
        return Err(format!(
            "mismatch {pattern} fold={fold}: got {} lines, oracle {}",
            got.len(),
            expect.len()
        ));
    }
    Ok(())
}

fn slices_of<'a>(file: &'a [u8], lines: &[ByteSpan]) -> Result<Vec<&'a [u8]>, String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut prev = 0u64;
    for (i, span) in lines.iter().enumerate() {
        if span.start > span.end || span.end > file.len() as u64 || span.start < prev {
            return Err(format!("bad span at {i}"));
        }
        prev = span.end;
        out.push(&file[span.start as usize..span.end as usize]);
    }
    Ok(out)
}

pub fn content_spans(file: &[u8]) -> Vec<ByteSpan> {
    let mut lines = Vec::new();
    scan_scalar(0, file, ScanState::default(), true, &mut lines);
    lines.into_iter().map(|line| line.content).collect()
}

/// 64MiB 搜索时间之和是 `score_ns`。8MiB 另写一条样本，不计入得分。
pub fn run_rex_race<R: Rex>(name: &str, out_dir: &Path) -> Result<u128, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let mut samples = Vec::new();
    let mut score_ns = 0u128;
    for (label, min_len, iters) in [("8MiB", 8 << 20, 3u64), ("64MiB", 64 << 20, 1u64)] {
        let (file, _) = logbat_backend_buffers(min_len);
        let lines = content_spans(&file);
        check_rex::<R>(&file, &lines)?;
        let mut search_ns = 0u128;
        let mut compile_ns = 0u128;
        for (pattern, fold) in all_patterns() {
            let t = Instant::now();
            let rex = R::compile(pattern, fold)?;
            compile_ns += t.elapsed().as_nanos();
            let mut out = Vec::new();
            rex.hits(black_box(&file), black_box(&lines), &mut out)?;
            black_box(out.len());
            let elapsed = time_hits(&rex, &file, &lines, iters);
            search_ns += elapsed;
        }
        if label == "64MiB" {
            score_ns = search_ns;
        }
        let mut sample = sample_from_elapsed(
            "regex",
            name,
            file.len() as u64,
            lines.len() as u64,
            iters,
            search_ns,
            "rex",
            &format!("{label} search sum; compile_ns={compile_ns}; score is 64MiB search only"),
        );
        sample.short64_ns = Some(compile_ns as f64);
        samples.push(sample);
    }
    let path = out_dir.join("results.json");
    write_report(&path, &Machine::current(), &samples).map_err(|e| e.to_string())?;
    Ok(score_ns)
}

fn time_hits<R: Rex>(rex: &R, file: &[u8], lines: &[ByteSpan], iters: u64) -> u128 {
    let mut out = Vec::new();
    let start = Instant::now();
    for _ in 0..iters {
        out.clear();
        rex.hits(black_box(file), black_box(lines), &mut out)
            .expect("hits during timing");
        black_box(out.len());
    }
    start.elapsed().as_nanos()
}

fn logbat_backend_buffers(min_len: usize) -> (Vec<u8>, Vec<u8>) {
    let mut probe = Vec::new();
    append_threadtime(&mut probe, 1000, SEED_BENCH, 0, Newline::Mixed);
    let avg = (probe.len() / 1000).max(1);
    let lines = (min_len / avg + 2) as u32;
    let mut initial = Vec::new();
    append_threadtime(&mut initial, lines, SEED_BENCH, 0, Newline::Mixed);
    if initial.len() > min_len {
        if let Some(cut) = initial[..min_len].iter().rposition(|b| *b == b'\n') {
            initial.truncate(cut + 1);
        }
    }
    (initial, Vec::new())
}

/// 测试和方案都不要依赖这个名字以外的字段。样本已由 [`run_rex_race`] 写完。
pub fn score_of(samples: &[Sample]) -> Option<u128> {
    samples
        .iter()
        .find(|s| s.input_bytes >= 32 * 1024 * 1024)
        .map(|s| s.elapsed_ns)
}
