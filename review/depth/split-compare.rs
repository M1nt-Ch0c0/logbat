use logbat_format::{compile, FormatSpec};
use std::{env, fs, hint::black_box, time::Instant};

fn main() {
    let input = fs::read_to_string(env::args_os().nth(1).unwrap()).unwrap();
    let lines: Vec<&str> = input.lines().collect();
    let format = compile(&FormatSpec::regex("threadtime", r"\s+:\s+|:?\s+", 7, None, None)).unwrap();
    for pass in -1..9 {
        let start = Instant::now();
        let mut sum = 0u64;
        for &line in &lines {
            let mut fields = Vec::new();
            format.visit_fields(line.as_bytes(), |r| fields.push(line[r].to_owned()));
            if pass == -1 {
                for field in &fields {
                    for b in field.bytes().chain([255]) { sum = sum.wrapping_mul(31).wrapping_add(b.into()); }
                }
                sum = sum.wrapping_mul(31).wrapping_add(254);
            } else {
                sum += fields.len() as u64 + fields.iter().map(|f| f.len() as u64).sum::<u64>();
            }
            black_box(fields);
        }
        if pass < 0 { println!("verify {sum}"); } else { println!("{pass} {} {sum}", start.elapsed().as_nanos()); }
    }
}
