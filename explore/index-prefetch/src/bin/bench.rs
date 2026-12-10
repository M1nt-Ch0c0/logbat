//! 100 万行、100 万次随机偏移，plain 与 prefetch 各 3 轮。
//! 64 行小索引另记，不作为采用标准。串行，`black_box` 包住函数指针、输入和输出。

use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

use logbat_index_prefetch::{find_plain, find_prefetch, synth_starts};
use logbat_types::{sample_from_elapsed, write_report, Error, Machine, Sample, SEED_BENCH};

const LINES: usize = 1_000_000;
const LOOKUPS: usize = 1_000_000;
const SHORT_LINES: usize = 64;
const ROUNDS: usize = 3;

type Find = fn(&[u64], u64) -> Result<u64, Error>;

fn random_offsets(origin: u64, stream_end: u64, n: usize, seed: u64) -> Vec<u64> {
    let mut rng = logbat_types::XorShift64::new(seed);
    let span = stream_end - origin;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(origin + rng.next_u64() % span);
    }
    out
}

fn time_lookups(starts: &[u64], queries: &[u64], find: Find) -> (u128, u64) {
    let find = black_box(find);
    let warmup = (queries.len() / 20).clamp(1, 10_000);
    for &offset in &queries[..warmup] {
        let hit = find(black_box(starts), black_box(offset)).unwrap_or(u64::MAX);
        black_box(hit);
    }
    let mut acc = 0u64;
    let start = Instant::now();
    for &offset in queries {
        let hit = find(black_box(starts), black_box(offset)).unwrap_or(u64::MAX);
        acc = acc.wrapping_add(hit);
    }
    let elapsed = start.elapsed().as_nanos();
    (elapsed, black_box(acc))
}

fn push_round(
    out: &mut Vec<Sample>,
    candidate: &str,
    dispatch: &str,
    lines: usize,
    elapsed: u128,
    index_bytes: u64,
    note: &str,
) {
    let mut sample = sample_from_elapsed(
        "line_at_offset",
        candidate,
        0,
        lines as u64,
        LOOKUPS as u64,
        elapsed,
        dispatch,
        note,
    );
    sample.index_bytes = Some(index_bytes);
    sample.alloc_bytes = Some(0);
    out.push(sample);
}

fn main() {
    let machine = Machine::current();
    let flags = machine.rustflags.to_ascii_lowercase();
    assert!(
        !flags.contains("avx512") && !flags.contains("avx-512"),
        "AVX-512 is forbidden, rustflags={}",
        machine.rustflags
    );
    assert_eq!(
        machine.opt_level, "3",
        "release must be opt-level 3, got {}",
        machine.opt_level
    );

    let starts = synth_starts(LINES, 0, SEED_BENCH);
    let end = *starts.last().unwrap();
    let queries = random_offsets(0, end, LOOKUPS, SEED_BENCH ^ 0x5151);
    let index_bytes = starts.len() as u64 * 8;

    let plain_check = time_lookups(&starts, &queries, find_plain).1;
    let pref_check = time_lookups(&starts, &queries, find_prefetch).1;
    assert_eq!(plain_check, pref_check, "1e6 lookup checksums diverged");

    // 丢掉一轮，让两边都先热过。
    black_box(time_lookups(&starts, &queries, find_plain));
    black_box(time_lookups(&starts, &queries, find_prefetch));

    let mut samples = Vec::new();
    let mut plain_ns = Vec::new();
    let mut pref_ns = Vec::new();
    for round in 0..ROUNDS {
        let (first, second) = if round % 2 == 0 {
            ("plain", "prefetch")
        } else {
            ("prefetch", "plain")
        };
        for name in [first, second] {
            let (find, dispatch): (Find, &str) = if name == "plain" {
                (find_plain, "scalar")
            } else {
                (find_prefetch, "prefetcht0")
            };
            let (elapsed, acc) = time_lookups(&starts, &queries, find);
            assert_eq!(acc, plain_check, "{name} round {} checksum", round + 1);
            let per = elapsed as f64 / LOOKUPS as f64;
            if name == "plain" {
                plain_ns.push(per);
            } else {
                pref_ns.push(per);
            }
            let note = format!(
                "round={}/{ROUNDS}; lines={LINES}; lookups={LOOKUPS}; per_lookup_ns={per:.3}; order={first}-then-{second}; SEED_BENCH; prefetcht0 of the next one or two midpoints",
                round + 1
            );
            push_round(
                &mut samples,
                name,
                dispatch,
                LINES,
                elapsed,
                index_bytes,
                &note,
            );
            println!(
                "lines={LINES} round={} {name} elapsed_ns={elapsed} per_lookup_ns={per:.3}",
                round + 1
            );
        }
    }

    let short = synth_starts(SHORT_LINES, 0, SEED_BENCH);
    let short_end = *short.last().unwrap();
    let short_q = random_offsets(0, short_end, LOOKUPS, SEED_BENCH ^ 0x6464);
    let short_bytes = short.len() as u64 * 8;
    let short_check = time_lookups(&short, &short_q, find_plain).1;
    assert_eq!(short_check, time_lookups(&short, &short_q, find_prefetch).1);
    for round in 0..ROUNDS {
        for (name, find, dispatch) in [
            ("plain", find_plain as Find, "scalar"),
            ("prefetch", find_prefetch as Find, "prefetcht0"),
        ] {
            let (elapsed, acc) = time_lookups(&short, &short_q, find);
            assert_eq!(acc, short_check);
            let per = elapsed as f64 / LOOKUPS as f64;
            let note = format!(
                "short64; round={}/{ROUNDS}; lines={SHORT_LINES}; lookups={LOOKUPS}; per_lookup_ns={per:.3}; not an adoption gate; SEED_BENCH",
                round + 1
            );
            push_round(
                &mut samples,
                name,
                dispatch,
                SHORT_LINES,
                elapsed,
                short_bytes,
                &note,
            );
            println!(
                "lines={SHORT_LINES} round={} {name} elapsed_ns={elapsed} per_lookup_ns={per:.3}",
                round + 1
            );
        }
    }

    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/results.json");
    write_report(&path, &machine, &samples).unwrap();

    let mut plain_sorted = plain_ns.clone();
    let mut pref_sorted = pref_ns.clone();
    plain_sorted.sort_by(f64::total_cmp);
    pref_sorted.sort_by(f64::total_cmp);
    let plain_med = plain_sorted[ROUNDS / 2];
    let pref_med = pref_sorted[ROUNDS / 2];
    let speedup = (plain_med - pref_med) / plain_med;
    let all_faster = plain_ns
        .iter()
        .zip(pref_ns.iter())
        .all(|(plain, pref)| pref < plain);
    println!(
        "median_per_lookup_ns plain={plain_med:.3} prefetch={pref_med:.3} speedup={:.4} all_rounds_faster={all_faster}",
        speedup
    );
    println!("wrote {}", path.display());
}
