// Observations from the public v1 session API. The Python runner checks the oracle.
use logbat_session::backend::*;
use std::path::{Path, PathBuf};

fn view(show: &str, tag: &str, level: Option<u8>) -> ViewSpec {
    ViewSpec {
        show: show.into(),
        columns: if tag.is_empty() {
            vec![]
        } else {
            vec![(5, tag.into())]
        },
        min_level: level,
        case_insensitive: true,
        ..Default::default()
    }
}
fn open(backend: &Backend, path: &Path) -> Result<Revision> {
    backend.start_open(&[path.to_owned()], None)?.wait()
}
fn observe(backend: &Backend, name: &str, revision: Revision) -> Result<()> {
    let snapshot = backend.snapshot(revision)?;
    let mut ids = Vec::new();
    for i in 0..snapshot.len(true) {
        ids.push(snapshot.row_at(i, true)?.id.sequence.to_string());
    }
    println!("{name}\t{}", ids.join(","));
    Ok(())
}
fn main() -> Result<()> {
    let dir = PathBuf::from(std::env::args_os().nth(1).expect("fixture directory"));
    let backend = Backend::new(Options {
        settings: Settings {
            format: NamedFormat::threadtime(),
            ..Default::default()
        },
        ..Default::default()
    })?;
    for (file, queries) in [
        (
            "upstream.log",
            vec![
                ("all", "", "", None),
                ("runtime", "RuntimeException", "", None),
                ("binder", "", "^Binder$", None),
                ("warning", "", "", Some(b'W')),
            ],
        ),
        (
            "tags.log",
            vec![
                ("zygote", "", "^zygote$", None),
                ("package", "", "^PackageManager$", None),
            ],
        ),
        (
            "six.log",
            vec![
                ("all-six", "", "", None),
                ("timeout", "timeout", "", None),
                ("either", "timeout|panic", "", None),
                ("clear", "", "", None),
                ("warn-six", "", "", Some(b'W')),
                ("err-six", "", "", Some(b'E')),
                ("inline", "timeout|-ignore", "", None),
                ("color", "#1timeout", "", None),
                ("unicode", "STRASSE", "", None),
                ("ascii", "TIMEOUT", "", None),
                ("literal-pipe", r"alpha\|beta", "", None),
                ("gone", "missing", "", None),
            ],
        ),
    ] {
        let path = dir.join(file);
        if !path.exists() {
            continue;
        }
        let session = open(&backend, &path)?.session;
        for (i, (name, show, tag, level)) in queries.into_iter().enumerate() {
            let before = backend.status().revision;
            match backend.set_view(session, i as u64 + 1, view(show, tag, level)) {
                Ok(rev) => observe(&backend, name, rev)?,
                Err(Error::Invalid(_)) if backend.status().revision == before => {
                    println!("{name}\trejected; retained")
                }
                Err(e) => return Err(e),
            }
        }
    }
    let rev = open(&backend, &dir.join("six.log"))?;
    let snap = backend.snapshot(rev)?;
    println!("first-fields\t{}", snap.row_at(0, false)?.columns.join("|"));
    println!("short-fields\t{}", snap.row_at(5, false)?.columns.join("|"));
    let id = rev.session;
    let req = |n, show| backend.set_view(id, n, view(show, "", None));
    let rev = req(1, "timeout")?;
    let mut bytes = Vec::new();
    backend
        .snapshot(rev)?
        .export_to(Selection::Filtered, &mut bytes)?;
    println!(
        "filtered-export\t{}",
        String::from_utf8_lossy(&bytes).replace('\n', "\\n")
    );
    let mark = RowId {
        session: id,
        sequence: 2,
    };
    backend.set_bookmark(mark, true)?;
    observe(&backend, "with-bookmark", backend.status().revision)?;
    observe(
        &backend,
        "only-bookmark",
        backend.set_bookmarks_only(id, 1, true)?,
    )?;
    backend.set_bookmarks_only(id, 2, false)?;
    backend.set_bookmark(mark, false)?;
    let rev = backend.set_find(
        id,
        1,
        Find {
            text: "idle".into(),
            case_insensitive: false,
        },
    )?;
    println!(
        "find\t{:?}",
        backend.find_next(rev, None)?.map(|r| r.id.sequence)
    );
    for (key, expr) in [("lookbehind", "(?<=code)42"), ("invalid", "[")] {
        let before = backend.status().revision;
        let result = req(if key == "invalid" { 5 } else { 4 }, expr);
        println!(
            "{key}\t{}",
            if matches!(result, Err(Error::Invalid(_))) && backend.status().revision == before {
                "rejected; retained"
            } else {
                "other"
            }
        );
    }
    let rev = backend
        .start_open(&[dir.join("long.log")], Some(Settings::default()))?
        .wait()?;
    let snap = backend.snapshot(rev)?;
    let r = snap.row_at(0, false)?;
    println!(
        "long-row\t{}",
        r.columns.len() == 1
            && r.columns[0].len() == 1024 * 1024
            && r.columns[0].starts_with("BEGIN")
            && r.columns[0].ends_with("END")
            && r.columns[0].contains("|中🙂e\u{301}|MID|")
            && snap.row_at(1, false)?.columns == ["after"]
            && snap.len(false) == 2
    );
    for name in ["empty.log", "append.log", "bare-cr.log", "mixed.bin"] {
        let rev = open(&backend, &dir.join(name))?;
        let snap = backend.snapshot(rev)?;
        println!("rows-{name}\t{}", snap.len(false));
        if snap.len(false) > 0 {
            let mut output = Vec::new();
            snap.export_to(
                Selection::Source(snap.row_at(0, false)?.source),
                &mut output,
            )?;
            println!(
                "bytes-{name}\t{}",
                std::fs::read(dir.join(name)).unwrap() == output
            );
        }
    }
    Ok(())
}
