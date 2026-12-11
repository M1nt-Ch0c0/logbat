use logbat_field_store::FieldStore;
use logbat_format::FormatSpec;
use std::{hint::black_box, time::Instant};

fn main() {
    for size in [32768usize, 65536, 131072] {
        for chunk in [16usize, 256, 4096, size] {
            let data = vec![b'x'; size];
            for run in 0..5 {
                let mut s = FieldStore::new(&FormatSpec::plain()).unwrap();
                let start = Instant::now();
                for c in data.chunks(chunk) { s.append(black_box(c)); }
                let ns = start.elapsed().as_nanos();
                assert_eq!(s.raw().line(0).unwrap(), data);
                assert_eq!(s.kept(), &[0]);
                println!("{size},{chunk},{run},{ns}");
            }
        }
    }
}
