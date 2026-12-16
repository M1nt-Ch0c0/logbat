//! 按换行把日志切成至少 1MiB 的片（最后一片可以更短），每片用
//! `std::thread` 自己切行、解析级别、过滤，再用前缀和把片内行号变回全局行号。
//!
//! 不把行拷成 `String`。字面量是整行内容上的子串，ASCII 折叠只动 `A-Z`/`a-z`。
//! 追加只重扫未完成的最后一行加上新字节，见 `docs/archive/README.md`。

use std::env;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;
use std::thread::JoinHandle;

use logbat_backend::{FilterSpec, LogStore, WindowLine};
use logbat_parse::parse_chosen;
use logbat_scan::scan_dispatch;
use logbat_types::{ByteOffset, ByteSpan, Error, Level, ScanState};
use memchr::memmem::Finder;

/// 除最后一片外，每片至少这么长。最后一片可以更短。
const MIN_SHARD: usize = 1024 * 1024;

/// 没设 `LOGBAT_SHARD_THREADS` 时的线程上限。成绩表用的就是这个值。
const DEFAULT_THREADS: usize = 8;

/// 一行在缓冲里的切分，外加级别码。级别码 0 是未解析，其余是 `Level::severity`。
struct LineTable {
    /// 每行内容起点。下一行起点就是本行的边界；最后一行的边界是缓冲长度。
    starts: Vec<u64>,
    terms: Vec<u8>,
    levels: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Shard {
    byte_start: usize,
    byte_end: usize,
    /// 这一片第一行的全局行号，等于前面各片行数的前缀和。
    line_base: u32,
    line_count: u32,
}

/// 建索引时起好的工作线程。过滤重复用它们，不再每次 `set_filter` 都 spawn。
struct Pool {
    txs: Vec<Sender<Msg>>,
    done_rx: Receiver<std::thread::Result<()>>,
    joins: Vec<JoinHandle<()>>,
    n: usize,
}

enum Msg {
    Run(usize, fn(usize, usize)),
    Stop,
}

impl Pool {
    fn start(n: usize) -> Self {
        let (done_tx, done_rx) = mpsc::channel();
        let mut txs = Vec::with_capacity(n);
        let mut joins = Vec::with_capacity(n);
        for id in 0..n {
            let (tx, rx) = mpsc::channel::<Msg>();
            let done_tx = done_tx.clone();
            let handle = std::thread::Builder::new()
                .name(format!("logbat-shard-{id}"))
                .spawn(move || worker_loop(id, rx, done_tx))
                .expect("spawn shard worker");
            txs.push(tx);
            joins.push(handle);
        }
        Self { txs, done_rx, joins, n }
    }

    /// `f(id)` 在第 `id` 号工作线程上跑，全部返回后才回来。
    fn run<F>(&self, f: &F)
    where
        F: Fn(usize) + Sync,
    {
        fn trampoline<F: Fn(usize) + Sync>(ctx: usize, id: usize) {
            let func = unsafe { &*(ctx as *const F) };
            func(id);
        }
        let ctx = f as *const F as usize;
        let func = trampoline::<F>;
        for tx in &self.txs {
            tx.send(Msg::Run(ctx, func)).expect("worker alive");
        }
        // A failed job still owes its completion. Keep f alive until every worker returns.
        let mut failure = None;
        for _ in 0..self.n {
            if let Err(payload) = self.done_rx.recv().expect("worker finished") {
                failure = Some(payload);
            }
        }
        if let Some(payload) = failure {
            resume_unwind(payload);
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for tx in &self.txs {
            let _ = tx.send(Msg::Stop);
        }
        for handle in self.joins.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(id: usize, rx: Receiver<Msg>, done_tx: Sender<std::thread::Result<()>>) {
    while let Ok(msg) = rx.recv() {
        match msg {
            Msg::Stop => break,
            Msg::Run(ctx, func) => {
                let result = catch_unwind(AssertUnwindSafe(|| func(ctx, id)));
                let _ = done_tx.send(result);
            }
        }
    }
}

/// 分片并行的日志后端。
pub struct ShardStore {
    bytes: Vec<u8>,
    lines: LineTable,
    shards: Vec<Shard>,
    kept: Vec<u32>,
    /// 建索引和过滤时真正干活的线程数。单片就是 1，不起线程。
    threads: u32,
    pool: Option<Pool>,
}

struct Part {
    byte_start: usize,
    byte_end: usize,
    starts: Vec<u64>,
    terms: Vec<u8>,
    levels: Vec<u8>,
}

fn thread_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        match env::var("LOGBAT_SHARD_THREADS") {
            Ok(raw) => raw
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=12).contains(n))
                .unwrap_or(DEFAULT_THREADS),
            Err(_) => DEFAULT_THREADS,
        }
    })
}

/// 在 `[from, to)` 上按换行切出至多 `threads` 片。除最后一片外每片 >= 1MiB。
fn split_ranges(bytes: &[u8], from: usize, to: usize, threads: usize) -> Vec<(usize, usize)> {
    let n = to.saturating_sub(from);
    if n == 0 {
        return Vec::new();
    }
    let threads = threads.max(1);
    let max_shards = if n <= MIN_SHARD {
        1
    } else {
        (n + MIN_SHARD - 1) / MIN_SHARD
    };
    let shard_n = threads.min(max_shards).max(1);
    if shard_n == 1 {
        return vec![(from, to)];
    }
    let mut ranges = Vec::with_capacity(shard_n);
    let mut start = from;
    for i in 0..shard_n - 1 {
        let left = shard_n - i;
        let ideal = (to - start) / left;
        let search_from = (start + ideal.max(MIN_SHARD)).min(to);
        if search_from >= to {
            break;
        }
        match memchr::memchr(b'\n', &bytes[search_from..to]) {
            Some(rel) => {
                let end = search_from + rel + 1;
                if end >= to {
                    break;
                }
                ranges.push((start, end));
                start = end;
            }
            None => break,
        }
    }
    ranges.push((start, to));
    ranges
}

fn level_code(level: Option<Level>) -> u8 {
    match level {
        None => 0,
        Some(level) => level.severity() as u8,
    }
}

fn level_from_code(code: u8) -> Option<Level> {
    Some(match code {
        0 => return None,
        1 => Level::Verbose,
        2 => Level::Debug,
        3 => Level::Info,
        4 => Level::Warn,
        5 => Level::Error,
        6 => Level::Fatal,
        7 => Level::Silent,
        other => Level::Other(other),
    })
}

#[inline(always)]
fn allows(mask: u16, code: u8) -> bool {
    mask & (1u16 << code) != 0
}

fn scan_part(bytes: &[u8], byte_start: usize, byte_end: usize) -> Part {
    let mut spans = Vec::new();
    let len = byte_end - byte_start;
    if len > 0 {
        spans.reserve(len / 48);
    }
    let eof = byte_end == bytes.len();
    scan_dispatch(
        byte_start as u64,
        &bytes[byte_start..byte_end],
        ScanState::default(),
        eof,
        &mut spans,
    );
    let mut starts = Vec::with_capacity(spans.len());
    let mut terms = Vec::with_capacity(spans.len());
    let mut levels = Vec::with_capacity(spans.len());
    for span in spans {
        let s = span.content.start as usize;
        let e = span.content.end as usize;
        let parsed = parse_chosen(span.content.start, &bytes[s..e]);
        starts.push(span.content.start);
        terms.push(span.terminator_len);
        levels.push(level_code(parsed.level));
    }
    Part {
        byte_start,
        byte_end,
        starts,
        terms,
        levels,
    }
}

fn map_parts(bytes: &[u8], ranges: &[(usize, usize)]) -> (Vec<Part>, u32) {
    if ranges.is_empty() {
        return (Vec::new(), 1);
    }
    if ranges.len() == 1 {
        let (start, end) = ranges[0];
        return (vec![scan_part(bytes, start, end)], 1);
    }
    let parts = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(ranges.len());
        for &(start, end) in ranges {
            handles.push(scope.spawn(move || scan_part(bytes, start, end)));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("shard scan"))
            .collect()
    });
    let threads = ranges.len() as u32;
    (parts, threads)
}

/// 各片行数的前缀和就是全局行号基数。`prefix[i]` 是第 i 片的 `line_base`。
fn prefix_bases(counts: &[u32], first: u32) -> Vec<u32> {
    let mut prefix = Vec::with_capacity(counts.len() + 1);
    let mut acc = first;
    prefix.push(acc);
    for count in counts {
        acc += *count;
        prefix.push(acc);
    }
    prefix
}

fn assemble(parts: Vec<Part>, line_base: u32) -> (LineTable, Vec<Shard>) {
    let counts: Vec<u32> = parts.iter().map(|part| part.terms.len() as u32).collect();
    let prefix = prefix_bases(&counts, line_base);
    let total = counts.iter().sum::<u32>() as usize;
    let mut starts = Vec::with_capacity(total);
    let mut terms = Vec::with_capacity(total);
    let mut levels = Vec::with_capacity(total);
    let mut shards = Vec::with_capacity(parts.len());
    for (i, part) in parts.into_iter().enumerate() {
        let count = part.terms.len() as u32;
        shards.push(Shard {
            byte_start: part.byte_start,
            byte_end: part.byte_end,
            line_base: prefix[i],
            line_count: count,
        });
        starts.extend(part.starts);
        terms.extend(part.terms);
        levels.extend(part.levels);
    }
    (LineTable { starts, terms, levels }, shards)
}

fn index_range(bytes: &[u8], from: usize, to: usize, line_base: u32, threads: usize) -> (LineTable, Vec<Shard>, u32) {
    let ranges = split_ranges(bytes, from, to, threads);
    let (parts, used) = map_parts(bytes, &ranges);
    let (table, shards) = assemble(parts, line_base);
    let threads = if shards.is_empty() { 1 } else { used };
    (table, shards, threads)
}

fn boundary(starts: &[u64], stream_len: u64, line: usize) -> u64 {
    if line + 1 < starts.len() {
        starts[line + 1]
    } else {
        stream_len
    }
}

fn has_ascii_letter(needle: &[u8]) -> bool {
    needle.iter().any(|b| b.is_ascii_alphabetic())
}

fn ascii_lower(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    out.extend(src.iter().copied().map(|b| b.to_ascii_lowercase()));
    out
}

fn locate(starts: &[u64], shard: &Shard, abs: u64) -> Option<usize> {
    let lo = shard.line_base as usize;
    let hi = lo + shard.line_count as usize;
    if lo >= hi || abs < starts[lo] {
        return None;
    }
    let rel = starts[lo..hi].partition_point(|&start| start <= abs);
    if rel == 0 {
        None
    } else {
        Some(lo + rel - 1)
    }
}

/// 在片的原始字节（或它的 ASCII 小写副本）里找 needle。命中必须整段落在行内容里，
/// 不能吃进行终结符，也不能跨过 LF。找到一行就跳到下一行。
fn for_each_matching_line(
    hay: &[u8],
    origin: usize,
    needle: &[u8],
    starts: &[u64],
    terms: &[u8],
    stream_len: u64,
    shard: &Shard,
    mut hit: impl FnMut(usize),
) {
    if needle.is_empty() || needle.contains(&b'\n') || hay.len() < needle.len() {
        return;
    }
    let finder = Finder::new(needle);
    let nlen = needle.len() as u64;
    let mut pos = 0usize;
    while pos < hay.len() {
        let Some(rel) = finder.find(&hay[pos..]) else {
            break;
        };
        let at = pos + rel;
        let abs = (origin + at) as u64;
        let Some(line) = locate(starts, shard, abs) else {
            pos = at + 1;
            continue;
        };
        let content_start = starts[line];
        let next = boundary(starts, stream_len, line);
        let content_end = next - u64::from(terms[line]);
        if abs >= content_start && abs + nlen <= content_end {
            hit(line);
            let next_pos = (next as usize).saturating_sub(origin);
            pos = if next_pos > at { next_pos } else { at + 1 };
        } else {
            pos = at + 1;
        }
    }
}

fn filter_shard(
    bytes: &[u8],
    starts: &[u64],
    terms: &[u8],
    levels: &[u8],
    shard: &Shard,
    spec: &FilterSpec<'_>,
) -> Vec<u32> {
    let n = shard.line_count as usize;
    let base = shard.line_base as usize;
    if n == 0 {
        return Vec::new();
    }
    let mask = spec.level.mask;
    if spec.include.is_empty() && spec.exclude.is_empty() {
        let mut out = Vec::new();
        for i in 0..n {
            if allows(mask, levels[base + i]) {
                out.push(i as u32);
            }
        }
        return out;
    }

    let fold = spec.ascii_case_fold;
    let need_fold = fold
        && spec
            .include
            .iter()
            .chain(spec.exclude.iter())
            .any(|needle| has_ascii_letter(needle));
    let folded = if need_fold {
        Some(ascii_lower(&bytes[shard.byte_start..shard.byte_end]))
    } else {
        None
    };
    let stream_len = bytes.len() as u64;
    let mut mark = vec![0u8; n];
    if spec.include.is_empty() {
        for i in 0..n {
            if allows(mask, levels[base + i]) {
                mark[i] = 1;
            }
        }
    } else {
        for needle in spec.include {
            apply_needle(
                bytes, starts, terms, shard, &folded, fold, needle, stream_len,
                |line| {
                    let local = line - base;
                    if allows(mask, levels[line]) {
                        mark[local] = 1;
                    }
                },
            );
        }
    }
    for needle in spec.exclude {
        apply_needle(
            bytes, starts, terms, shard, &folded, fold, needle, stream_len,
            |line| {
                mark[line - base] = 0;
            },
        );
    }
    let mut out = Vec::new();
    for (i, bit) in mark.iter().enumerate() {
        if *bit != 0 {
            out.push(i as u32);
        }
    }
    out
}

fn apply_needle(
    bytes: &[u8],
    starts: &[u64],
    terms: &[u8],
    shard: &Shard,
    folded: &Option<Vec<u8>>,
    fold: bool,
    needle: &[u8],
    stream_len: u64,
    mut hit: impl FnMut(usize),
) {
    let use_fold = fold && has_ascii_letter(needle);
    if use_fold {
        let lowered = ascii_lower(needle);
        let hay = folded.as_deref().expect("folded shard");
        for_each_matching_line(
            hay,
            shard.byte_start,
            &lowered,
            starts,
            terms,
            stream_len,
            shard,
            &mut hit,
        );
    } else {
        let hay = &bytes[shard.byte_start..shard.byte_end];
        for_each_matching_line(
            hay,
            shard.byte_start,
            needle,
            starts,
            terms,
            stream_len,
            shard,
            &mut hit,
        );
    }
}

fn filter_all(
    bytes: &[u8],
    starts: &[u64],
    terms: &[u8],
    levels: &[u8],
    shards: &[Shard],
    spec: &FilterSpec<'_>,
) -> Vec<Vec<u32>> {
    if shards.len() <= 1 {
        return shards
            .iter()
            .map(|shard| filter_shard(bytes, starts, terms, levels, shard, spec))
            .collect();
    }
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(shards.len());
        for shard in shards {
            handles.push(scope.spawn(move || {
                filter_shard(bytes, starts, terms, levels, shard, spec)
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().expect("shard filter"))
            .collect()
    })
}

fn merge_kept(shards: &[Shard], locals: &[Vec<u32>]) -> Vec<u32> {
    let total = locals.iter().map(Vec::len).sum();
    let mut kept = Vec::with_capacity(total);
    for (i, local) in locals.iter().enumerate() {
        // `line_base` 是各片行数的前缀和，片内行号加上它就是全局行号。
        let base = shards[i].line_base;
        for line in local {
            kept.push(base + *line);
        }
    }
    kept
}

impl ShardStore {
    fn boundary_of(&self, line: usize) -> u64 {
        boundary(&self.lines.starts, self.bytes.len() as u64, line)
    }

    fn index_fresh(bytes: &[u8]) -> (LineTable, Vec<Shard>, u32, Option<Pool>) {
        let ranges = split_ranges(bytes, 0, bytes.len(), thread_limit());
        if ranges.len() <= 1 {
            let (table, shards, threads) = index_range(bytes, 0, bytes.len(), 0, 1);
            return (table, shards, threads, None);
        }
        let pool = Pool::start(ranges.len());
        let n = ranges.len();
        let slots: Vec<OnceLock<Part>> = (0..n).map(|_| OnceLock::new()).collect();
        pool.run(&|id| {
            let (start, end) = ranges[id];
            let part = scan_part(bytes, start, end);
            slots[id].get_or_init(|| part);
        });
        let parts = slots
            .into_iter()
            .map(|slot| slot.into_inner().expect("shard wrote a part"))
            .collect();
        let (table, shards) = assemble(parts, 0);
        (table, shards, n as u32, Some(pool))
    }

    /// 完整行留下。最后一行如果没有换行（含结尾单独的 CR），从这里重扫。
    fn rescan_from(&self) -> (usize, usize) {
        let n = self.lines.terms.len();
        if n == 0 {
            return (0, 0);
        }
        if self.lines.terms[n - 1] == 0 {
            (n - 1, self.lines.starts[n - 1] as usize)
        } else {
            (n, self.bytes.len())
        }
    }

    fn truncate_lines(&mut self, keep: usize) {
        self.lines.starts.truncate(keep);
        self.lines.terms.truncate(keep);
        self.lines.levels.truncate(keep);
    }

    fn clip_shards(&mut self, keep_lines: usize, rescan: usize) {
        let keep_lines = keep_lines as u32;
        let mut kept = Vec::with_capacity(self.shards.len());
        for shard in &self.shards {
            if shard.line_base >= keep_lines {
                continue;
            }
            let end_line = shard.line_base + shard.line_count;
            if end_line <= keep_lines {
                kept.push(*shard);
                continue;
            }
            let count = keep_lines - shard.line_base;
            if count == 0 {
                continue;
            }
            kept.push(Shard {
                byte_start: shard.byte_start,
                byte_end: rescan,
                line_base: shard.line_base,
                line_count: count,
            });
        }
        self.shards = kept;
    }

    fn filter_parallel(&self, spec: &FilterSpec<'_>) -> Vec<Vec<u32>> {
        let pool = self.pool.as_ref().expect("parallel filter has a pool");
        let n = self.shards.len();
        let locals: Vec<OnceLock<Vec<u32>>> = (0..n).map(|_| OnceLock::new()).collect();
        let bytes = self.bytes.as_slice();
        let starts = self.lines.starts.as_slice();
        let terms = self.lines.terms.as_slice();
        let levels = self.lines.levels.as_slice();
        let shards = self.shards.as_slice();
        let workers = pool.n;
        pool.run(&|id| {
            let mut shard_i = id;
            while shard_i < n {
                locals[shard_i].get_or_init(|| {
                    filter_shard(bytes, starts, terms, levels, &shards[shard_i], spec)
                });
                shard_i += workers;
            }
        });
        locals.into_iter().map(|slot| slot.into_inner().expect("shard filtered")).collect()
    }

    fn attach_tail(&mut self, rescan: usize) {
        let end = self.bytes.len();
        if rescan >= end {
            return;
        }
        let limit = if end - rescan < MIN_SHARD * 2 {
            1
        } else {
            thread_limit()
        };
        let line_base = self.lines.starts.len() as u32;
        let (table, shards, used) = index_range(&self.bytes, rescan, end, line_base, limit);
        if used > self.threads {
            self.threads = used;
        }
        if shards.len() == 1 {
            if let Some(last) = self.shards.last_mut() {
                if last.byte_end == rescan {
                    last.byte_end = end;
                    last.line_count += table.starts.len() as u32;
                    self.lines.starts.extend(table.starts);
                    self.lines.terms.extend(table.terms);
                    self.lines.levels.extend(table.levels);
                    return;
                }
            }
        }
        self.lines.starts.extend(table.starts);
        self.lines.terms.extend(table.terms);
        self.lines.levels.extend(table.levels);
        self.shards.extend(shards);
    }
}

impl LogStore for ShardStore {
    fn open(bytes: Vec<u8>) -> Result<Self, Error> {
        let (lines, shards, threads, pool) = Self::index_fresh(&bytes);
        Ok(Self {
            bytes,
            lines,
            shards,
            kept: Vec::new(),
            threads,
            pool,
        })
    }

    fn append(&mut self, extra: &[u8]) -> Result<(), Error> {
        if extra.is_empty() {
            return Ok(());
        }
        let (keep_lines, rescan) = self.rescan_from();
        self.truncate_lines(keep_lines);
        self.clip_shards(keep_lines, rescan);
        self.bytes.extend_from_slice(extra);
        self.attach_tail(rescan);
        self.kept.clear();
        Ok(())
    }

    fn raw_lines(&self) -> u64 {
        self.lines.terms.len() as u64
    }

    fn index_bytes(&self) -> u64 {
        let starts = self.lines.starts.len() as u64 * std::mem::size_of::<u64>() as u64;
        let terms = self.lines.terms.len() as u64;
        let levels = self.lines.levels.len() as u64;
        let kept = self.kept.len() as u64 * std::mem::size_of::<u32>() as u64;
        let shards = self.shards.len() as u64 * std::mem::size_of::<Shard>() as u64;
        starts + terms + levels + kept + shards
    }

    fn threads(&self) -> u32 {
        self.threads
    }

    fn set_filter(&mut self, spec: &FilterSpec<'_>) -> Result<u64, Error> {
        spec.validate()?;
        let locals = if self.pool.is_some() && self.shards.len() > 1 {
            self.filter_parallel(spec)
        } else {
            filter_all(
                &self.bytes,
                &self.lines.starts,
                &self.lines.terms,
                &self.lines.levels,
                &self.shards,
                spec,
            )
        };
        self.kept = merge_kept(&self.shards, &locals);
        Ok(self.kept.len() as u64)
    }

    fn kept(&self) -> u64 {
        self.kept.len() as u64
    }

    fn window(&self, kept_start: u64, count: u32, out: &mut Vec<WindowLine>) -> Result<(), Error> {
        let len = self.kept.len() as u64;
        if kept_start > len {
            return Err(Error::OutOfRange {
                requested: kept_start,
                len,
            });
        }
        let end = (kept_start + u64::from(count)).min(len);
        out.reserve((end - kept_start) as usize);
        for kept_index in kept_start..end {
            let raw = self.kept[kept_index as usize];
            let line = raw as usize;
            let start = self.lines.starts[line];
            let content_end = self.boundary_of(line) - u64::from(self.lines.terms[line]);
            out.push(WindowLine {
                raw_line: u64::from(raw),
                kept_index,
                content: ByteSpan::new(start, content_end),
                level: level_from_code(self.lines.levels[line]),
            });
        }
        Ok(())
    }

    fn line_at_offset(&self, offset: ByteOffset) -> Result<u64, Error> {
        let len = self.bytes.len() as u64;
        if self.lines.starts.is_empty() || offset >= len || offset < self.lines.starts[0] {
            return Err(Error::OutOfRange {
                requested: offset,
                len,
            });
        }
        let idx = self.lines.starts.partition_point(|&start| start <= offset) - 1;
        Ok(idx as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_keeps_lines_intact_and_min_size() {
        let mut bytes = vec![0u8; 2 * MIN_SHARD + MIN_SHARD / 2];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = if i % 64 == 63 { b'\n' } else { b'a' };
        }
        if *bytes.last().unwrap() != b'\n' {
            bytes.push(b'\n');
        }
        let ranges = split_ranges(&bytes, 0, bytes.len(), 4);
        assert!(ranges.len() >= 2, "ranges {}", ranges.len());
        assert_eq!(ranges[0].0, 0);
        assert_eq!(ranges.last().unwrap().1, bytes.len());
        for window in ranges.windows(2) {
            assert_eq!(window[0].1, window[1].0);
        }
        for (i, &(start, end)) in ranges.iter().enumerate() {
            assert_eq!(bytes[end - 1], b'\n');
            if i + 1 != ranges.len() {
                assert!(end - start >= MIN_SHARD, "shard {i} too small");
            }
        }
    }

    #[test]
    fn worker_panic_is_propagated_after_all_jobs_finish() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let pool = Pool::start(2);
        let completed = AtomicBool::new(false);
        let result = catch_unwind(AssertUnwindSafe(|| pool.run(&|id| {
            if id == 0 {
                panic!("failed job");
            }
            completed.store(true, Ordering::Relaxed);
        })));
        assert!(result.is_err());
        assert!(completed.load(Ordering::Relaxed));
        pool.run(&|_| {});
    }

    #[test]
    fn empty_append_is_noop() {
        let mut store = ShardStore::open(b"11-20 23:29:26.908  1  2 I tag     : foo\n".to_vec()).unwrap();
        let before = store.raw_lines();
        store.append(b"").unwrap();
        assert_eq!(store.raw_lines(), before);
    }
}
