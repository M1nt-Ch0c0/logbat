//! 首字节过滤基准。4KiB 与 8MiB，短词 / 32 字节词 / 短语，稀疏与密集，fold 开和关。
//! ASCII fold 只动 A-Z，不是 Unicode casefold。不用 AVX-512。

use std::hint::black_box;
use std::path::PathBuf;

use logbat_types::{sample_from_elapsed, time_ns, write_report, ByteSpan, Machine};
use match_avx2_asm::{
    chosen_name, find_avx2_asm, find_avx2_intrin, find_baseline, find_chosen, find_memmem,
};

type Find = fn(u64, &[u8], &[u8], bool, &mut Vec<ByteSpan>) -> Result<(), logbat_types::Error>;

struct Cand {
    name: &'static str,
    f: Find,
    dispatch: &'static str,
}

fn cands() -> Vec<Cand> {
    vec![
        Cand { name: "find_baseline", f: find_baseline, dispatch: "scalar" },
        Cand { name: "find_memmem", f: find_memmem, dispatch: "memchr" },
        Cand { name: "find_avx2_intrin", f: find_avx2_intrin, dispatch: "avx2" },
        Cand { name: "find_avx2_asm", f: find_avx2_asm, dispatch: "avx2" },
        Cand {
            name: "find_chosen",
            f: find_chosen,
            dispatch: if chosen_name() == "find_memmem" { "memchr" } else if chosen_name() == "find_baseline" { "scalar" } else { "avx2" },
        },
    ]
}

fn long_needle() -> Vec<u8> {
    let n = b"Abcdefghij0123456789KLMNOPQRSTUV".to_vec();
    assert_eq!(n.len(), 32);
    n
}

fn build(size: usize, kind: &str, fold: bool) -> (Vec<u8>, Vec<u8>) {
    match kind {
        "short-sparse" => {
            let needle = b"Error".to_vec();
            (sparse_hay(size, &needle, fold), needle)
        }
        "long32-sparse" => {
            let needle = long_needle();
            (sparse_hay(size, &needle, fold), needle)
        }
        "phrase-sparse" => {
            let needle = b"foo bar".to_vec();
            (sparse_hay(size, &needle, fold), needle)
        }
        "short-dense" => {
            let byte = if fold { b'A' } else { b'a' };
            (vec![byte; size], b"aa".to_vec())
        }
        "long32-dense" => {
            let byte = if fold { b'A' } else { b'a' };
            (vec![byte; size], vec![b'a'; 32])
        }
        "phrase-dense" => {
            let needle = b"a a".to_vec();
            let unit: &[u8] = if fold { b"A " } else { b"a " };
            let mut hay = Vec::with_capacity(size);
            while hay.len() < size {
                hay.extend_from_slice(unit);
            }
            hay.truncate(size);
            (hay, needle)
        }
        other => panic!("unknown kind {other}"),
    }
}

fn sparse_hay(size: usize, needle: &[u8], fold: bool) -> Vec<u8> {
    let mut hay = vec![0x11u8; size];
    let n = needle.len();
    if size < n {
        return hay;
    }
    let step = if size > 8192 { 8192 } else { (size / 4).max(n + 8) };
    let mut at = 3usize.min(size - n);
    let mut guard = 0;
    while at + n <= size && guard < 100_000 {
        write_needle(&mut hay, at, needle, fold);
        at += step;
        guard += 1;
    }
    write_needle(&mut hay, size - n, needle, fold);
    hay
}

fn write_needle(hay: &mut [u8], at: usize, needle: &[u8], fold: bool) {
    for (i, b) in needle.iter().copied().enumerate() {
        let c = if fold && b.is_ascii_lowercase() { b & !0x20 } else { b };
        hay[at + i] = c;
    }
}

fn digest(spans: &[ByteSpan]) -> (u64, u64) {
    let mut h = 0xcbf29ce484222325u64;
    for s in spans {
        h ^= s.start;
        h = h.wrapping_mul(0x100000001b3);
        h ^= s.end;
        h = h.wrapping_mul(0x100000001b3);
    }
    (spans.len() as u64, h)
}

fn run_once(f: Find, hay: &[u8], needle: &[u8], fold: bool, out: &mut Vec<ByteSpan>) -> u64 {
    out.clear();
    f(0, black_box(hay), black_box(needle), fold, out).unwrap();
    black_box(out.len()) as u64
}

fn budget(size: usize, dense: bool) -> (u64, u64) {
    if size <= 64 {
        (40, 400)
    } else if size <= 4096 {
        (20, 200)
    } else if dense {
        (1, 4)
    } else {
        (2, 12)
    }
}

fn main() {
    let kinds = [
        "short-sparse",
        "long32-sparse",
        "phrase-sparse",
        "short-dense",
        "long32-dense",
        "phrase-dense",
    ];
    let sizes = [4096usize, 8 * 1024 * 1024];
    let mut samples = Vec::new();
    let note_tail = "ASCII A-Z fold only; bytes >= 0x80 unchanged; not Unicode casefold; no AVX-512";

    for kind in kinds {
        let dense = kind.ends_with("dense");
        for fold in [false, true] {
            let (hay64, needle64) = build(64, kind, fold);
            let mut lat64 = Vec::new();
            for c in cands() {
                let (w, it) = budget(64, dense);
                let mut out = Vec::new();
                let elapsed = time_ns(w, it, || {
                    run_once(c.f, &hay64, &needle64, fold, &mut out);
                });
                lat64.push(elapsed as f64 / it as f64);
            }

            let mut lat4k = vec![0.0; cands().len()];
            for &size in &sizes {
                let (hay, needle) = build(size, kind, fold);
                let mut expect_len = 0u64;
                let mut expect_hash = 0u64;
                for (i, c) in cands().iter().enumerate() {
                    let mut out = Vec::new();
                    (c.f)(0, &hay, &needle, fold, &mut out).unwrap();
                    let (len, hash) = digest(&out);
                    if i == 0 {
                        expect_len = len;
                        expect_hash = hash;
                        assert!(len > 0, "{kind} fold={fold} size={size} produced no hits");
                    } else if len != expect_len || hash != expect_hash {
                        panic!(
                            "{kind} fold={fold} size={size} {} disagrees with baseline: hits {len} vs {expect_len}",
                            c.name
                        );
                    }
                }

                let (warmup, iters) = budget(size, dense);
                for (ci, c) in cands().iter().enumerate() {
                    eprint!(
                        "bench {kind} fold={fold} size={size} {} warmup={warmup} iters={iters} ... ",
                        c.name
                    );
                    let mut out = Vec::new();
                    let elapsed = time_ns(warmup, iters, || {
                        run_once(c.f, &hay, &needle, fold, &mut out);
                    });
                    let hits = out.len() as u64;
                    let mut fresh = Vec::new();
                    (c.f)(0, &hay, &needle, fold, &mut fresh).unwrap();
                    let mut alloc = fresh.capacity() as u64 * std::mem::size_of::<ByteSpan>() as u64;
                    if c.name == "find_memmem" && fold {
                        // 折叠副本：hay 与 needle 各一份，敏感路径不分配这块。
                        alloc += hay.len() as u64 + needle.len() as u64;
                    }
                    let mut sample = sample_from_elapsed(
                        "find",
                        c.name,
                        size as u64,
                        0,
                        iters,
                        elapsed,
                        c.dispatch,
                        &format!(
                            "{kind} fold={} hits={hits}; {note_tail}; chosen={}",
                            if fold { "on" } else { "off" },
                            chosen_name()
                        ),
                    );
                    if size == 4096 {
                        lat4k[ci] = sample.latency_ns;
                    }
                    sample.short64_ns = Some(lat64[ci]);
                    if size == 4096 {
                        sample.short4k_ns = Some(sample.latency_ns);
                    } else {
                        sample.short4k_ns = Some(lat4k[ci]);
                    }
                    sample.alloc_bytes = Some(alloc);
                    let mib = sample.throughput_mib_s.unwrap_or(0.0);
                    eprintln!("{mib:.1} MiB/s hits={hits} lat={:.1}ns", sample.latency_ns);
                    samples.push(sample);
                }
            }
        }
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &Machine::current(), &samples).unwrap();
    eprintln!("wrote {}", path.display());
}
