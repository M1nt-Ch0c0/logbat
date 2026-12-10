use logbat_regex::{check_rex, content_spans, Rex};
use logbat_types::{append_threadtime, ByteSpan, Newline, SEED_DIFF};

struct LineRex {
    pattern: String,
    fold: bool,
}

impl Rex for LineRex {
    fn compile(pattern: &str, case_insensitive: bool) -> Result<Self, String> {
        logbat_filter::regex_line_hits(&[], pattern, case_insensitive)?;
        Ok(Self {
            pattern: pattern.to_string(),
            fold: case_insensitive,
        })
    }

    fn hits(
        &self,
        file: &[u8],
        lines: &[ByteSpan],
        out: &mut Vec<u32>,
    ) -> Result<(), String> {
        let slices: Vec<&[u8]> = lines
            .iter()
            .map(|span| &file[span.start as usize..span.end as usize])
            .collect();
        let hits = logbat_filter::regex_line_hits(&slices, &self.pattern, self.fold)?;
        out.clear();
        out.extend(hits);
        Ok(())
    }
}

#[test]
fn per_line_oracle_matches_itself() {
    let mut file = Vec::new();
    append_threadtime(&mut file, 400, SEED_DIFF, 7, Newline::Mixed);
    file.extend_from_slice(b"foo\nbar\n");
    let lines = content_spans(&file);
    check_rex::<LineRex>(&file, &lines).unwrap();
}

#[test]
fn newline_pattern_does_not_cross_lines() {
    let file = b"foo\nbar\n".to_vec();
    let lines = content_spans(&file);
    let rex = LineRex::compile("foo\\nbar", false).unwrap();
    let mut got = Vec::new();
    rex.hits(&file, &lines, &mut got).unwrap();
    assert!(got.is_empty());
    let rex = LineRex::compile("^bar", false).unwrap();
    rex.hits(&file, &lines, &mut got).unwrap();
    assert_eq!(got, vec![1]);
}
