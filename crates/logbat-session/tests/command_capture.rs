use logbat_session::backend::{Backend, CaptureOptions, Options, SourceState};
#[cfg(unix)]
use std::time::{Duration, Instant};
use std::{fs, path::Path};

fn volumes(path: &Path) -> Vec<Vec<u8>> {
    let mut parts: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    parts.sort();
    parts.iter().map(|p| fs::read(p).unwrap()).collect()
}

#[test]
fn actual_command_outputs_all_rows_regardless_of_retention() {
    let scratch = tempfile::tempdir().unwrap();
    for count in [0, 1, 2, 3, 4, 5] {
        for limit in [Some(2), None] {
            let backend = Backend::new(Options::default()).unwrap();
            let id = backend.status().revision.session;
            backend.set_scrollback(id, Some(2), None).unwrap();
            // Read a generated fixture through a real child, preserving arbitrary
            // bytes (including CRLF and the unterminated last line).
            let lines: Vec<_> = (0..count)
                .map(|i| {
                    if i + 1 == count {
                        format!("seq={i}")
                    } else {
                        format!("seq={i}\r\n")
                    }
                })
                .collect();
            let input = scratch.path().join("input.log");
            fs::write(&input, lines.concat()).unwrap();
            #[cfg(unix)]
            let (prog, args) = ("cat", vec![input.to_str().unwrap().to_owned()]);
            #[cfg(windows)]
            let (prog, args) = (
                "cmd.exe",
                vec![
                    "/D".into(),
                    "/C".into(),
                    "type".into(),
                    input.to_str().unwrap().into(),
                ],
            );
            let source = backend
                .start_command_capture(
                    id,
                    prog,
                    &args,
                    CaptureOptions {
                        directory: scratch.path().to_owned(),
                        prefix: "device/path:01".into(),
                        lines_per_part: limit,
                    },
                )
                .unwrap();
            let directory = source.capture_directory().unwrap().to_owned();
            assert_eq!(directory.parent(), Some(scratch.path()));
            assert_eq!(source.wait().state, SourceState::Exited(Some(0)));
            assert_eq!(backend.status().rows, count.min(2));
            backend.close();
            let expected: Vec<_> = lines
                .chunks(limit.unwrap_or(100) as usize)
                .map(|p| p.concat().into_bytes())
                .collect();
            assert_eq!(volumes(&directory), expected);
        }
    }
}

// Waiting for the cursor ensures the stop races with the still-running
// process, rather than with process startup.
#[cfg(unix)]
#[test]
fn stop_preserves_the_unterminated_tail() {
    let scratch = tempfile::tempdir().unwrap();
    let b = Backend::new(Options::default()).unwrap();
    let id = b.status().revision.session;
    let output = b
        .start_command_capture(
            id,
            "sh",
            &["-c".into(), "printf 'one\ntwo\nthree'; sleep 60".into()],
            CaptureOptions {
                directory: scratch.path().into(),
                prefix: "stop".into(),
                lines_per_part: Some(2),
            },
        )
        .unwrap();
    let start = Instant::now();
    while output.status().cursor < 13 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    let run = output.capture_directory().unwrap();
    let published = fs::read_dir(run)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "log"))
        .map(|p| fs::read(p).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(published, [b"one\ntwo\n"]);
    assert_eq!(output.stop().state, SourceState::Stopped);
    b.close();
    assert_eq!(
        volumes(output.capture_directory().unwrap()),
        [b"one\ntwo\n".as_slice(), b"three"]
    );
}

/// CAP-05 uses the reference generator's monotonic clock and verifies the files
/// with its independent byte oracle. Run explicitly in release mode.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "one-hour CAP-05 endurance run"]
fn cap05_one_hour_numbered_stream() {
    use logbat_session::backend::{Error, PageLimits, PageResult, ViewSpec};
    use std::io::Write;
    use std::process::Command;

    const TOTAL: u64 = 3_600_000;
    const KEEP: u64 = 100_000;
    let temp = tempfile::tempdir().unwrap();
    let destination = std::env::var_os("LOGBAT_CAP05_DIRECTORY")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| temp.path().to_owned());
    fs::create_dir_all(&destination).unwrap();
    let mut report = fs::File::create_new(destination.join("metrics.jsonl")).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../acceptance/fixtures.py");
    let backend = Backend::new(Options {
        scrollback: Some(KEEP),
        ..Options::default()
    })
    .unwrap();
    let id = backend.status().revision.session;
    let clock = Instant::now();
    let capture = backend
        .start_command_capture(
            id,
            "python3",
            &[
                fixture.to_str().unwrap().into(),
                "stream".into(),
                "--rows".into(),
                TOTAL.to_string(),
                "--rate".into(),
                "1000".into(),
            ],
            CaptureOptions {
                directory: destination.clone(),
                prefix: "cap05".into(),
                lines_per_part: Some(KEEP),
            },
        )
        .unwrap();
    let directory = capture.capture_directory().unwrap();
    let mut minute = 0;
    let mut inspections = 0;
    loop {
        let t = clock.elapsed().as_secs();
        let status = capture.status();
        if t >= minute * 60 {
            let usage = backend.usage();
            let rss = fs::read_to_string("/proc/self/status").unwrap();
            let rss_kib: u64 = rss
                .lines()
                .find(|line| line.starts_with("VmRSS:"))
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap()
                .parse()
                .unwrap();
            let disk: u64 = fs::read_dir(directory)
                .unwrap()
                .map(|e| e.unwrap().metadata().unwrap().len())
                .sum();
            let sample = serde_json::json!({"seconds":t,"acknowledged_bytes":status.cursor,"capture_bytes":disk,
                "visible_rows":backend.status().rows,"rss_kib":rss_kib,"backend_memory":usage.memory(),"backend_disk":usage.disk,
                "source":format!("{:?}",status.state)});
            writeln!(report, "{sample}").unwrap();
            report.flush().unwrap();
            if minute > 0 && minute % 5 == 0 {
                let show = if inspections % 2 == 0 { "seq=" } else { "" };
                backend
                    .set_view(
                        id,
                        minute,
                        ViewSpec {
                            show: show.into(),
                            ..ViewSpec::default()
                        },
                    )
                    .unwrap();
                let snap = loop {
                    match backend.snapshot(backend.status().revision) {
                        Ok(s) => break s,
                        Err(Error::Stale) => continue,
                        Err(e) => panic!("{e:?}"),
                    }
                };
                match snap
                    .page(
                        1000,
                        PageLimits {
                            rows: 1,
                            bytes: 4096,
                        },
                    )
                    .unwrap()
                {
                    PageResult::Page { rows, .. } => {
                        backend.set_bookmark(rows[0].id, true).unwrap();
                    }
                    other => panic!("missing historical row: {other:?}"),
                }
                inspections += 1;
            }
            minute += 1;
        }
        match status.state {
            SourceState::Running => {}
            SourceState::Exited(Some(0)) => break,
            other => panic!("unexpected capture state at {t}s: {other:?}"),
        }
        assert!(
            t < 3720,
            "source did not finish after one hour plus two minutes"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    let stop = Instant::now();
    capture.stop();
    let stop_ms = stop.elapsed().as_millis();
    assert_eq!(backend.status().rows, KEEP);
    backend.close();
    let mut parts: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    parts.sort();
    assert_eq!(parts.len() as u64, TOTAL / KEEP);
    let checked = Command::new("python3")
        .arg(fixture)
        .args(["check-stream", "--rows", &TOTAL.to_string()])
        .args(&parts)
        .status()
        .unwrap();
    assert!(checked.success());
    writeln!(report,"{}",serde_json::json!({"verified_rows":TOTAL,"last_sequence":TOTAL-1,"volumes":parts.len(),
        "retained_rows":KEEP,"history_checks":inspections,"stop_ms":stop_ms,"elapsed_seconds":clock.elapsed().as_secs()})).unwrap();
}

#[cfg(unix)]
#[test]
fn full_volume_is_stable_while_an_unwritable_next_volume_is_retried() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = tmp.path().join("go");
    let b = Backend::new(Options::default()).unwrap();
    let id = b.status().revision.session;
    let source = b
        .start_command_capture(
            id,
            "sh",
            &[
                "-c".into(),
                "while ! test -f \"$1\"; do sleep 0.01; done; printf 'one\ntwo\nthree\nfour\n'"
                    .into(),
                "fixture".into(),
                gate.to_str().unwrap().into(),
            ],
            CaptureOptions {
                directory: tmp.path().into(),
                prefix: "retry".into(),
                lines_per_part: Some(2),
            },
        )
        .unwrap();
    let dir = source.capture_directory().unwrap();
    let obstruction = dir.join("part-00000000000000000002.log");
    fs::create_dir(&obstruction).unwrap();
    fs::write(gate, []).unwrap();
    let start = Instant::now();
    loop {
        if matches!(source.status().state, SourceState::Blocked(_)) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        fs::read(dir.join("part-00000000000000000001.log")).unwrap(),
        b"one\ntwo\n"
    );
    assert!(source.status().pending_bytes > 0);
    let stop = source.stop_and_drain();
    assert!(matches!(stop.state, SourceState::Blocked(_)));
    assert!(stop.pending_bytes > 0);
    fs::remove_dir(obstruction).unwrap();
    source.resume();
    assert_eq!(source.wait().state, SourceState::Stopped);
    assert_eq!(volumes(dir), [b"one\ntwo\n".as_slice(), b"three\nfour\n"]);
}

#[cfg(unix)]
#[test]
fn overlapping_recordings_never_reuse_output_or_change_arguments() {
    let tmp = tempfile::tempdir().unwrap();
    let b = Backend::new(Options::default()).unwrap();
    let id = b.status().revision.session;
    let gate = tmp.path().join("go");
    let options = CaptureOptions {
        directory: tmp.path().into(),
        prefix: "emulator:01?/path".into(),
        lines_per_part: None,
    };
    let captures: Vec<_> = ["device:01? A", "device:01? B"]
        .iter()
        .map(|label| {
            b.start_command_capture(
                id,
                "sh",
                &[
                    "-c".into(),
                    "while ! test -f \"$1\"; do sleep 0.01; done; printf '%s' \"$2\"".into(),
                    "fixture".into(),
                    gate.to_str().unwrap().into(),
                    label.to_string(),
                ],
                options.clone(),
            )
            .unwrap()
        })
        .collect();
    assert_ne!(
        captures[0].capture_directory(),
        captures[1].capture_directory()
    );
    fs::write(gate, []).unwrap();
    for (capture, expected) in captures.iter().zip([b"device:01? A", b"device:01? B"]) {
        assert_eq!(capture.wait().state, SourceState::Exited(Some(0)));
        let dir = capture.capture_directory().unwrap();
        assert_eq!(dir.parent(), Some(tmp.path()));
        assert!(!dir
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .contains([':', '?']));
        assert_eq!(volumes(dir), [expected.as_slice()]);
    }
}

#[test]
fn old_capture_handle_cannot_restart_an_unrelated_source_in_a_replacement_session() {
    use logbat_session::backend::Error;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("source.log");
    fs::write(&path, b"first\n").unwrap();
    let backend = Backend::new(Options::default()).unwrap();
    let first_id = backend.status().revision.session;
    let first = backend.follow_reading_file(first_id, &path).unwrap();
    let first_key = first.stop_and_drain().source;
    let next = backend
        .start_open(std::slice::from_ref(&path), None)
        .unwrap()
        .wait()
        .unwrap();
    assert_ne!(first_id, next.session);
    assert!(matches!(
        backend.follow_reading_file_from(next.session, &path, Some(&first)),
        Err(Error::Stale)
    ));
    let current = backend.snapshot(next).unwrap().sources();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].0, first_key);
}
