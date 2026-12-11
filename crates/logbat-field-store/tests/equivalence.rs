use logbat_field_store::FieldStore;
use logbat_format::{compile, split_line, FormatSpec, Row};

fn expected(bytes: &[u8], spec: &FormatSpec) -> Vec<Row> {
    let format = compile(spec).unwrap();
    bytes.split_inclusive(|&b| b == b'\n').map(|part| {
        let line = part.strip_suffix(b"\n").map_or(part, |s| s.strip_suffix(b"\r").unwrap_or(s));
        split_line(&format, line)
    }).collect()
}

#[test]
fn every_format_matches_owned_oracle_at_every_byte_boundary() {
    let mut input = b"\r\n11-20 23:29:26.908  1376  3136 V Tag  : message  body\r\n\n".to_vec();
    input.extend_from_slice("V/Tag( 42): Café  🦇\n".as_bytes());
    input.extend_from_slice(b"\xff broken\r\ntail\r");
    let specs = [
        FormatSpec::plain(), FormatSpec::threadtime(), FormatSpec::android_studio(),
        FormatSpec::logcat_time(), FormatSpec::multi_separator(),
        FormatSpec::regex("custom", r"[: ]+", 3, Some(0), Some(1)),
        FormatSpec::steps("missing", &[":", "ZZ"], None, Some(0)),
    ];
    for spec in &specs {
        let mut store = FieldStore::new(spec).unwrap();
        assert!(store.raw().is_empty());
        for (i, byte) in input.iter().enumerate() {
            store.append(std::slice::from_ref(byte));
            store.append(b"");
            let rows = expected(&input[..=i], spec);
            assert_eq!(store.raw().len(), rows.len());
            assert_eq!(store.window(0, usize::MAX), rows, "{} {i}", spec.name);
        }
        assert!(store.window(usize::MAX, 200).is_empty());
    }
}

#[test]
fn retained_filter_survives_append_reformat_and_errors() {
    let mut store = FieldStore::new(&FormatSpec::plain()).unwrap();
    store.set_filter(0, "�").unwrap();
    store.append(b"broken\xff\n\xe2");
    assert_eq!(store.kept(), &[0, 1]);
    // Completing a character in the tail removes the tentative replacement match.
    store.append(b"\x82\xac\n");
    assert_eq!(store.kept(), &[0]);
    assert_eq!(store.window(0, 1)[0].fields, ["broken�"]);
    store.set_filter(1, "bar").unwrap();
    store.append(b"foo:bar\nfoo:tail\n");
    assert!(store.kept().is_empty());
    store.set_format(&FormatSpec::regex("pair", ":", 2, None, None)).unwrap();
    assert_eq!(store.kept(), &[2]);
    assert!(store.set_filter(0, "(").is_err());
    assert!(store.set_format(&FormatSpec::regex("bad", "(", 2, None, None)).is_err());
    store.append(b"last:bar");
    assert_eq!(store.kept(), &[2, 4]);
    assert_eq!(store.raw().line(0), Some(b"broken\xff".as_slice()));
    assert_eq!(store.window(1, 200)[0].fields, ["last", "bar"]);
    store.clear_filter();
    assert_eq!(store.kept(), &[0, 1, 2, 3, 4]);
}
