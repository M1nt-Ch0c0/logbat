use logbat_session::backend::*;
use std::{
    collections::HashMap,
    fs,
    io::Write,
    time::{Duration, Instant},
};
use tempfile::tempdir;

fn page(b: &Backend) -> Vec<DisplayRow> {
    match b
        .page(b.status().revision, 0, PageLimits::default())
        .unwrap()
    {
        PageResult::Page { rows, .. } => rows,
        PageResult::End { .. } => vec![],
        p => panic!("{p:?}"),
    }
}
fn export(b: &Backend, s: Selection) -> Vec<u8> {
    let mut out = Vec::new();
    b.snapshot(b.status().revision)
        .unwrap()
        .export_to(s, &mut out)
        .unwrap();
    out
}
fn eventually(mut predicate: impl FnMut() -> bool) {
    let start = Instant::now();
    while !predicate() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn submit(b: &Backend, s: SourceKey, n: u64, pos: u64, bytes: &[u8]) -> Ack {
    b.submit(
        b.status().revision.session,
        s,
        n,
        Batch::Data { offset: pos, bytes },
    )
    .unwrap()
}
#[test]
fn shared_v1_fixture_for_memory_and_disk() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../review/backend-v1-case.json")).unwrap();
    for seg in [1, 3, 64] {
        let tmp = tempdir().unwrap();
        let b = Backend::new(Options {
            storage: if seg == 64 {
                Storage::Memory
            } else {
                Storage::Disk(tmp.path().join("cache"))
            },
            limits: Limits {
                segment: seg,
                ..Limits::default()
            },
            ..Default::default()
        })
        .unwrap();
        let id = b.status().revision.session;
        let a = b.add_source(id, "A").unwrap();
        let c = b.add_source(id, "B").unwrap();
        let mut old = None;
        let mut cursors = HashMap::from([(a, 0), (c, 0)]);
        let mut last = HashMap::new();
        let root = tmp.path().join("archive");
        let mut reference = None;
        for (i, e) in fixture["events"].as_array().unwrap().iter().enumerate() {
            if let Some(source) = e["source"].as_str() {
                let key = if source == "A" { a } else { c };
                let seq = e["batch"].as_u64().unwrap();
                let before = b.status().revision;
                let dup = last.get(&key) == Some(&seq);
                let event = match e["data"].as_str() {
                    Some(s) => Batch::Data {
                        offset: if dup {
                            cursors[&key] - s.len() as u64
                        } else {
                            cursors[&key]
                        },
                        bytes: s.as_bytes(),
                    },
                    None => Batch::Finish,
                };
                let ack = b.submit(id, key, seq, event).unwrap();
                assert_eq!(ack, Ack { source: key, seq });
                if dup {
                    assert_eq!(b.status().revision, before);
                } else if let Batch::Data { bytes, .. } = event {
                    *cursors.get_mut(&key).unwrap() += bytes.len() as u64;
                }
                last.insert(key, seq);
            } else if !e["enable_trigger"].is_null() {
                let r = b
                    .add_rule(id, "timeout", "timeout", Action::Record)
                    .unwrap();
                b.enable_rule(id, r, true).unwrap();
            } else if !e["bookmark"].is_null() {
                let row = b
                    .snapshot(b.status().revision)
                    .unwrap()
                    .row_at_offset(c, 0)
                    .unwrap()
                    .unwrap();
                b.set_bookmark(row, true).unwrap();
            } else if let Some(show) = e["set_view"]["show"].as_str() {
                b.set_view(
                    id,
                    i as u64,
                    ViewSpec {
                        show: show.into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            } else if !e["pin_filtered_export"].is_null() {
                old = Some(b.snapshot(b.status().revision).unwrap());
            } else if !e["save_filtered_export"].is_null() {
                assert_eq!(
                    export(&b, Selection::Filtered),
                    fixture["expected"]["export_filtered_at_end"]
                        .as_str()
                        .unwrap()
                        .as_bytes()
                );
            } else if !e["save_archive_and_view"].is_null() {
                reference = Some(b.save_archive_and_view(b.status().revision, &root).unwrap());
            } else {
                panic!("unknown fixture event {e}")
            }
        }
        let mut bytes = Vec::new();
        old.take()
            .unwrap()
            .export_to(Selection::Filtered, &mut bytes)
            .unwrap();
        assert_eq!(bytes, b"time\n");
        eventually(|| b.jobs().len() == 1 && matches!(b.jobs()[0].state, JobState::Completed(_)));
        assert_eq!(b.jobs()[0].row, page(&b)[2].id);
        let ref1 = reference.unwrap();
        let new = Backend::new(Options::default()).unwrap();
        new.open_archive(&root, Some(&ref1)).unwrap();
        assert!(new.jobs().is_empty());
        assert_eq!(
            export(&new, Selection::All),
            fixture["expected"]["export_all_at_end"]
                .as_str()
                .unwrap()
                .as_bytes()
        );
        for (row, expect) in page(&new)
            .iter()
            .zip(fixture["expected"]["rows"].as_array().unwrap())
        {
            assert_eq!(row.range.start, expect["start"].as_u64().unwrap());
            assert_eq!(row.range.end, expect["end"].as_u64().unwrap());
            assert_eq!(
                u64::from(row.terminator_len),
                expect["terminator_len"].as_u64().unwrap()
            );
            assert!(row.sealed);
        }
        assert_eq!(
            page(&new).iter().map(|r| r.bookmarked).collect::<Vec<_>>(),
            [false, true, false, false]
        );
        assert_eq!(export(&new, Selection::Source(a)), b"same\ntimeout\r\n");
        assert_eq!(export(&new, Selection::Source(c)), b"same\ntail");
        let ref2 = b.save_archive_and_view(b.status().revision, &root).unwrap();
        assert_ne!(ref1, ref2);
        assert!(collect_archives(&root).unwrap().is_empty());
        drop(new);
        assert_eq!(collect_archives(&root).unwrap(), [1]);
    }
}
#[test]
fn file_transactions_pages_and_display_coordinates() {
    let t = tempdir().unwrap();
    let p = t.path().join("a");
    fs::write(&p, b"a\n0123456789\n\xffX\xe4\xb8\xad\n").unwrap();
    let b = Backend::new(Default::default()).unwrap();
    let r = b.start_open(&[p.clone()], None).unwrap().wait().unwrap();
    match b.page(r, 0, PageLimits { rows: 8, bytes: 4 }).unwrap() {
        PageResult::Page { rows, next, .. } => {
            assert_eq!(rows.len(), 1);
            assert_eq!(next, 1);
        }
        p => panic!("{p:?}"),
    };
    assert!(
        matches!(b.page(r,1,PageLimits{rows:8,bytes:4}),Err(Error::PageLimit{row,..}) if row.sequence==1)
    );
    assert!(matches!(
        b.page(r, 3, PageLimits::default()),
        Ok(PageResult::End { .. })
    ));
    assert!(b
        .page(
            r,
            0,
            PageLimits {
                rows: 0,
                bytes: 100
            }
        )
        .is_err());
    let mark = page(&b)[1].id;
    b.set_bookmark(mark, true).unwrap();
    let pinned = b.status().revision;
    assert!(b.start_open(&[p, t.path().join("missing")], None).is_err());
    assert_eq!(b.status().revision, pinned);
    assert!(page(&b)[1].bookmarked);
    assert!(matches!(
        b.page(r, 0, PageLimits::default()),
        Err(Error::Stale)
    ));
    assert!(b
        .set_view(
            r.session,
            9,
            ViewSpec {
                show: "(".into(),
                ..Default::default()
            }
        )
        .is_err());
    assert_eq!(b.status().revision, pinned);
    b.set_find(
        r.session,
        4,
        Find {
            text: r"X|\xB8".into(),
            case_insensitive: false,
        },
    )
    .unwrap();
    let hit = b.find_next(b.status().revision, None).unwrap().unwrap();
    assert_eq!(hit.columns, ["�X中"]);
    assert_eq!(hit.highlights[0], [3..4, 4..7]);
    assert_eq!(hit.raw_hits, [1..2, 3..4]);
    b.set_view(
        r.session,
        3,
        ViewSpec {
            columns: vec![(0, "�".into())],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(page(&b).len(), 1);
    assert!(matches!(
        b.set_view(r.session, 2, ViewSpec::default()),
        Err(Error::Stale)
    ));
    let new = b.start_open(&[], None).unwrap().wait().unwrap();
    assert_ne!(r.session, new.session);
    assert_eq!(b.set_bookmark(mark, false), Err(Error::Stale));
}
#[test]
fn source_tables_and_view_round_trip() {
    let t = tempdir().unwrap();
    let b = Backend::new(Default::default()).unwrap();
    let id = b.status().revision.session;
    b.set_format(
        id,
        1,
        NamedFormat::new(
            FormatSpec::regex("test", r"\s+", 4, Some(0), Some(1)),
            ["level", "pid", "tag", "msg"],
        ),
    )
    .unwrap();
    let a = b.add_source(id, "same").unwrap();
    let c = b.add_source(id, "same").unwrap();
    for k in [a, c] {
        submit(&b, k, 1, 0, b"I 42 Tag hit\nE 42 Tag MISS\nW 2 t hit\n");
    }
    b.set_processes(id, 1, a, HashMap::from([(42, "app".into())]))
        .unwrap();
    b.set_processes(id, 1, c, HashMap::from([(42, "other".into())]))
        .unwrap();
    let filter = ViewSpec {
        min_level: Some(b'I'),
        columns: vec![(2, "Tag".into()), (3, "hit".into())],
        packages: vec!["APP".into()],
        case_insensitive: true,
        ..Default::default()
    };
    b.set_view(id, 2, filter.clone()).unwrap();
    let row = &page(&b)[0];
    assert_eq!(row.source, a);
    assert_eq!(row.process.as_deref(), Some("app"));
    assert_eq!(page(&b).len(), 1);
    b.set_bookmark(row.id, true).unwrap();
    let saved = t.path().join("v");
    b.save_view(b.status().revision, &saved).unwrap();
    b.save_preset_file(b.status().revision, t.path().join("preset"))
        .unwrap();
    b.set_view(id, 3, ViewSpec::default()).unwrap();
    assert_eq!(page(&b).len(), 6);
    b.load_preset_file(id, 4, t.path().join("preset")).unwrap();
    assert_eq!(page(&b).len(), 1);
    b.set_bookmark(row.id, false).unwrap();
    let report = b.load_view(id, 5, &saved).unwrap();
    assert!(report.unresolved.is_empty());
    assert!(page(&b)[0].bookmarked);
    assert_eq!(b.set_processes(id, 4, a, HashMap::new()), Err(Error::Stale));
    assert_eq!(page(&b)[0].process.as_deref(), Some("app"));
    let ar = t.path().join("archive");
    b.save_archive_and_view(b.status().revision, &ar).unwrap();
    let new = b.open_archive(&ar, None).unwrap();
    assert_eq!(page(&b).len(), 1);
    assert_eq!(page(&b)[0].process.as_deref(), Some("app"));
    let migrated = b.load_view(new.session, 6, &saved).unwrap();
    assert_eq!(migrated.unresolved.len(), 1);
    assert!(!page(&b)[0].bookmarked);
    let keyed = t.path().join("key");
    fs::write(&keyed, "show hit\nhide \ncase 1\nlevel I\nbookmark 0\n").unwrap();
    assert_eq!(
        b.load_view(new.session, 7, &keyed)
            .unwrap()
            .unresolved
            .len(),
        1
    );
    assert!(b
        .import_view(new.session, 8, &keyed, LegacyFormat::Keyed, true)
        .unwrap()
        .unresolved
        .is_empty());
    assert!(page(&b)[0].bookmarked);
    let old = t.path().join("pos");
    fs::write(&old, "hit\n\n0\n3\n0,\n").unwrap();
    assert!(
        b.import_view(new.session, 9, &old, LegacyFormat::Auto, true)
            .unwrap()
            .legacy
    );
    let r = b.status().revision;
    fs::write(&old, "bad\n").unwrap();
    assert!(b.load_view(new.session, 10, &old).is_err());
    assert_eq!(b.status().revision, r);
}
#[test]
fn rolling_evicted_tail_retry_and_stable_ack() {
    let t = tempdir().unwrap();
    let split = t.path().join("parts");
    fs::write(&split, b"occupied").unwrap();
    let b = Backend::new(Options {
        scrollback: Some(1),
        split_dir: Some(split.clone()),
        ..Default::default()
    })
    .unwrap();
    let id = b.status().revision.session;
    let a = b.add_source(id, "A").unwrap();
    let c = b.add_source(id, "B").unwrap();
    let rule = b.add_rule(id, "test", "timeout", Action::Record).unwrap();
    b.enable_rule(id, rule, true).unwrap();
    submit(&b, a, 1, 0, b"time");
    let mark = page(&b)[0].id;
    b.set_bookmark(mark, true).unwrap();
    submit(&b, c, 1, 0, b"tail\n");
    assert_eq!(b.locate(mark).unwrap(), Location::Removed);
    let before = b.status().revision;
    assert!(matches!(
        b.submit(
            id,
            a,
            2,
            Batch::Data {
                offset: 4,
                bytes: b"out\n"
            }
        ),
        Err(Error::Io { .. })
    ));
    assert_eq!(b.status().revision, before);
    assert!(b.jobs().is_empty());
    fs::remove_file(&split).unwrap();
    let ack = submit(&b, a, 2, 4, b"out\n");
    assert_eq!(ack, submit(&b, a, 2, 4, b"out\n"));
    assert_eq!(export(&b, Selection::All), b"tail\n");
    let files: Vec<_> = fs::read_dir(&split)
        .unwrap()
        .map(|e| fs::read(e.unwrap().path()).unwrap())
        .collect();
    assert_eq!(files, [b"timeout\n"]);
    eventually(|| b.jobs().len() == 1);
    let new = b.restart_source(id, a, true).unwrap();
    assert_eq!(new.generation, 2);
    assert!(matches!(
        b.submit(id, new, 3, Batch::Finish),
        Err(Error::Sequence { expected: 1, .. })
    ));
    let fin = b.submit(id, new, 1, Batch::Finish).unwrap();
    assert_eq!(fin, b.submit(id, new, 1, Batch::Finish).unwrap());
}
#[test]
fn quota_retry_disk_and_snapshot_reclamation() {
    let t = tempdir().unwrap();
    let p = t.path().join("spill");
    let b = Backend::new(Options {
        storage: Storage::Disk(p),
        limits: Limits {
            segment: 4096,
            memory: 2 << 20,
            working: 1 << 20,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let id = b.status().revision.session;
    let a = b.add_source(id, "source").unwrap();
    let old = b.limits();
    b.set_limits(Limits {
        disk: 4,
        ..old.clone()
    })
    .unwrap();
    let rev = b.status().revision;
    assert!(matches!(
        b.submit(
            id,
            a,
            1,
            Batch::Data {
                offset: 0,
                bytes: b"hello"
            }
        ),
        Err(Error::Limit {
            resource: "disk",
            ..
        })
    ));
    assert_eq!(b.status().revision, rev);
    assert_eq!(b.usage().disk, 0);
    b.set_limits(old.clone()).unwrap();
    submit(&b, a, 1, 0, b"hello");
    let pinned = b.snapshot(b.status().revision).unwrap();
    submit(&b, a, 2, 5, b" there\n");
    let before = b.usage();
    let mut out = Vec::new();
    pinned.export_to(Selection::All, &mut out).unwrap();
    assert_eq!(out, b"hello\n");
    assert!(b
        .set_limits(Limits {
            disk: 0,
            ..old.clone()
        })
        .is_err());
    assert_eq!(b.limits().disk, old.disk);
    drop(pinned);
    assert!(b.usage().disk < before.disk);
    let file = t.path().join("large");
    let data = b"short\n".repeat(400_000);
    fs::write(&file, &data).unwrap();
    let r = b.start_open(&[file], None).unwrap().wait().unwrap();
    assert_eq!(b.status().rows, 400_000);
    assert!(matches!(
        b.page(r, 312_345, PageLimits { rows: 1, bytes: 64 }),
        Ok(PageResult::Page { next: 312_346, .. })
    ));
    assert!(b.usage().memory() <= old.memory);
    assert!(b.usage().disk > old.memory);
}
#[test]
fn follow_rotation_and_subprocess_stop() {
    let t = tempdir().unwrap();
    let p = t.path().join("log");
    fs::write(&p, b"ab\r").unwrap();
    let b = Backend::new(Default::default()).unwrap();
    let id = b.status().revision.session;
    let f = b.follow_file(id, &p).unwrap();
    eventually(|| f.status().cursor == 3);
    let first = page(&b)[0].id;
    let mut old = fs::OpenOptions::new().append(true).open(&p).unwrap();
    old.write_all(b"\n").unwrap();
    eventually(|| f.status().cursor == 4);
    assert_eq!(page(&b)[0].id, first);
    assert_eq!(page(&b)[0].columns, ["ab"]);
    f.pause();
    fs::rename(&p, t.path().join("rotated")).unwrap();
    old.write_all(b"old tail").unwrap();
    fs::write(&p, b"new file\n").unwrap();
    f.resume();
    eventually(|| f.status().source.generation == 2 && f.status().cursor == 9);
    assert_eq!(export(&b, Selection::All), b"ab\nold tail\nnew file\n");
    fs::write(&p, b"x").unwrap();
    eventually(|| f.status().source.generation == 3 && f.status().cursor == 1);
    assert_eq!(export(&b, Selection::All), b"ab\nold tail\nx\n");
    assert_eq!(f.stop().state, SourceState::Stopped);
    #[cfg(unix)]
    let (program, args) = (
        "sh",
        vec!["-c".into(), "printf 'command tail'; sleep 30 & wait".into()],
    );
    #[cfg(windows)]
    let (program, args) = (
        "cmd.exe",
        vec![
            "/D".into(),
            "/C".into(),
            "echo command tail & ping -n 30 127.0.0.1 >nul".into(),
        ],
    );
    let command = b.start_command(id, program, &args).unwrap();
    eventually(|| command.status().cursor > 0);
    let started = Instant::now();
    let stopped = command.stop();
    assert!(
        matches!(stopped.state, SourceState::Stopped | SourceState::Exited(_)),
        "{stopped:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(String::from_utf8(export(&b, Selection::All))
        .unwrap()
        .contains("command tail"));
}

#[test]
fn live_query_rebuilds_preserve_concurrent_tail_updates_and_requests() {
    let b = Backend::new(Options {
        limits: Limits {
            catch_up_bytes: 80,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let id = b.status().revision.session;
    let k = b.add_source(id, "tail").unwrap();
    let initial = b"a\nb\n".repeat(6000);
    submit(&b, k, 1, 0, &initial);
    let gate = std::sync::Arc::new(std::sync::Barrier::new(3));
    let writer = {
        let b = b.clone();
        let gate = gate.clone();
        std::thread::spawn(move || {
            gate.wait();
            let mut pos = initial.len() as u64;
            for i in 0..300u64 {
                let bytes = if i % 2 == 0 {
                    b"ti".as_slice()
                } else {
                    b"me\n"
                };
                submit(&b, k, i + 2, pos, bytes);
                pos += bytes.len() as u64;
            }
            b.submit(id, k, 302, Batch::Finish).unwrap()
        })
    };
    let filters = {
        let b = b.clone();
        let gate = gate.clone();
        std::thread::spawn(move || {
            gate.wait();
            for request in 1..=10 {
                let show = if request % 2 == 0 { "time" } else { "a" };
                b.set_view(
                    id,
                    request,
                    ViewSpec {
                        show: show.into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            }
        })
    };
    gate.wait();
    b.set_find(
        id,
        7,
        Find {
            text: "im".into(),
            case_insensitive: false,
        },
    )
    .unwrap();
    writer.join().unwrap();
    filters.join().unwrap();
    assert_eq!(export(&b, Selection::Filtered), b"time\n".repeat(150));
    assert_eq!(
        b.find_next(b.status().revision, None)
            .unwrap()
            .unwrap()
            .highlights[0],
        [1..3]
    );
    assert_eq!(b.status().rows, 12150);
    assert_eq!(b.status().matches, 150);
}
#[test]
fn invalid_trigger_does_not_suppress_other_rules_or_replay_history() {
    let b = Backend::new(Default::default()).unwrap();
    let id = b.status().revision.session;
    let k = b.add_source(id, "source").unwrap();
    let exec = b
        .add_rule(id, "external", "X", Action::Shell("exit 7".into()))
        .unwrap();
    let record = b.add_rule(id, "record", "X", Action::Record).unwrap();
    for r in [exec, record] {
        b.enable_rule(id, r, true).unwrap();
    }
    submit(&b, k, 1, 0, b"X");
    assert!(b.jobs().is_empty());
    submit(&b, k, 2, 1, b"\0\nX\n");
    b.delete_rule(id, exec).unwrap();
    b.enable_rule(id, record, false).unwrap();
    eventually(|| {
        b.jobs()
            .iter()
            .all(|j| matches!(j.state, JobState::Completed(_) | JobState::Failed(_)))
    });
    let jobs = b.take_jobs().unwrap();
    assert_eq!(jobs.len(), 4);
    assert!(matches!(jobs[0].state, JobState::Failed(_)));
    assert!(matches!(jobs[1].state, JobState::Completed(_)));
    assert!(matches!(jobs[2].state, JobState::Failed(_)));
    assert!(matches!(jobs[3].state, JobState::Completed(_)));
    submit(&b, k, 2, 1, b"\0\nX\n");
    assert!(b.jobs().is_empty());
}
#[test]
fn slow_export_reads_one_version_while_the_writer_rotates_and_releases_pages() {
    use std::sync::mpsc;
    struct Slow {
        bytes: Vec<u8>,
        started: Option<mpsc::Sender<()>>,
        resume: mpsc::Receiver<()>,
    }
    impl Write for Slow {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if let Some(tx) = self.started.take() {
                tx.send(()).unwrap();
                self.resume.recv().unwrap();
            }
            self.bytes.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let t = tempdir().unwrap();
    let b = Backend::new(Options {
        storage: Storage::Disk(t.path().into()),
        limits: Limits {
            segment: 3,
            read_window: 0,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let id = b.status().revision.session;
    let k = b.add_source(id, "old").unwrap();
    submit(&b, k, 1, 0, b"same\ntime");
    let snap = b.snapshot(b.status().revision).unwrap();
    let (started, rx) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    let h = std::thread::spawn(move || {
        let mut slow = Slow {
            bytes: vec![],
            started: Some(started),
            resume: gate,
        };
        snap.export_to(Selection::All, &mut slow).unwrap();
        slow.bytes
    });
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    submit(&b, k, 2, 9, b"out\n");
    let next = b.restart_source(id, k, true).unwrap();
    submit(&b, next, 1, 0, b"new\n");
    assert_eq!(export(&b, Selection::All), b"new\n");
    let pinned = b.usage().disk;
    resume.send(()).unwrap();
    assert_eq!(h.join().unwrap(), b"same\ntime\n");
    assert!(b.usage().disk < pinned);
}
#[test]
fn whole_lines_over_parse_limit_can_still_be_exported_and_retried() {
    let b = Backend::new(Options {
        limits: Limits {
            parse_line: 5,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let id = b.status().revision.session;
    let k = b.add_source(id, "long").unwrap();
    submit(&b, k, 1, 0, b"abc");
    b.set_view(
        id,
        1,
        ViewSpec {
            show: "a".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let before = b.status().revision;
    assert!(
        matches!(b.submit(id,k,2,Batch::Data{offset:3,bytes:b"def"}),Err(Error::LineLimit{source,start:0,end:6,..}) if source==k)
    );
    assert_eq!(b.status().revision, before);
    b.set_view(id, 2, ViewSpec::default()).unwrap();
    submit(&b, k, 2, 3, b"def");
    assert!(matches!(
        b.page(b.status().revision, 0, PageLimits::default()),
        Err(Error::LineLimit { .. })
    ));
    assert_eq!(export(&b, Selection::Source(k)), b"abcdef");
    b.set_limits(Limits {
        parse_line: 6,
        ..b.limits()
    })
    .unwrap();
    assert_eq!(page(&b)[0].columns, ["abcdef"]);
}
#[test]
fn synchronous_compatibility_and_independent_oracle() {
    use logbat_session::{legacy, LogFormat, Session, ViewFilter};
    let t = tempdir().unwrap();
    let file = t.path().join("input");
    let lines: Vec<_> = (0..600).map(logbat_format::race_line).collect();
    fs::write(&file, lines.join("\r\n")).unwrap();
    let mut old = legacy::Session::new(LogFormat::threadtime());
    let mut new = Session::new(LogFormat::threadtime());
    old.open_file(&file).unwrap();
    new.open_file(&file).unwrap();
    let view = ViewFilter {
        show: "1|3".into(),
        hide: "message 12".into(),
        min_level: Some(4),
        ..Default::default()
    };
    old.set_filter(view.clone());
    new.set_filter(view);
    old.set_find("message", false);
    new.set_find("message", false);
    let old_path = t.path().join("old");
    let new_path = t.path().join("new");
    old.save_filtered(&old_path).unwrap();
    new.save_filtered(&new_path).unwrap();
    let oracle: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(i, line)| {
            i % 6 >= 3 && (line.contains('1') || line.contains('3')) && !line.contains("message 12")
        })
        .collect();
    let expect: Vec<u8> = oracle
        .iter()
        .flat_map(|(_, line)| line.bytes().chain([b'\n']))
        .collect();
    assert_eq!(fs::read(old_path).unwrap(), expect);
    assert_eq!(fs::read(new_path).unwrap(), expect);
    assert_eq!(new.kept_len(), oracle.len() as u64);
    for (i, line) in oracle {
        let a = old.find_next().unwrap();
        let b = new.find_next().unwrap();
        assert_eq!(b.raw_line, i as u64);
        assert_eq!(a.raw_line, b.raw_line);
        assert_eq!(a.columns, b.columns);
        let start = line.find("message").unwrap();
        assert_eq!(b.highlights, [(start, start + 7)]);
    }
    assert!(new.find_next().is_none());
}

#[test]
fn automatic_spill_moves_shared_pages_and_keeps_the_last_valid_limit() {
    let t = tempdir().unwrap();
    let b = Backend::new(Options {
        storage: Storage::Auto(t.path().into()),
        ..Default::default()
    })
    .unwrap();
    let id = b.status().revision.session;
    let k = b.add_source(id, "payload").unwrap();
    let block = vec![b'x'; 32768];
    for i in 0..32 {
        submit(&b, k, i + 1, i * 32768, &block);
    }
    let pinned = b.snapshot(b.status().revision).unwrap();
    let original = b.usage();
    assert!(original.payload >= 1 << 20);
    let limit = Limits {
        memory: 320 << 10,
        working: 128 << 10,
        ..b.limits()
    };
    b.set_limits(limit.clone()).unwrap();
    let moved = b.usage();
    assert!(moved.memory() <= limit.memory);
    assert!(moved.disk >= 700 << 10);
    let mut bytes = Vec::new();
    pinned.export_to(Selection::Source(k), &mut bytes).unwrap();
    assert_eq!(bytes, vec![b'x'; 1 << 20]);
    assert!(b
        .set_limits(Limits {
            memory: 1,
            ..limit.clone()
        })
        .is_err());
    assert_eq!(b.limits().memory, limit.memory);
}
#[test]
fn file_backpressure_retains_unacknowledged_data_across_stop() {
    let t = tempdir().unwrap();
    let path = t.path().join("log");
    fs::write(&path, b"hello\n").unwrap();
    let b = Backend::new(Options {
        storage: Storage::Disk(t.path().join("spill")),
        limits: Limits {
            disk: 1,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let id = b.status().revision.session;
    let source = b.follow_file(id, &path).unwrap();
    eventually(|| matches!(source.status().state, SourceState::Blocked(_)));
    assert_eq!(b.usage().pending_input_bytes, 6);
    assert_eq!(b.status().rows, 0);
    let stopped = source.stop();
    assert!(matches!(
        stopped.state,
        SourceState::Failed(Error::Limit { .. })
    ));
    assert_eq!(stopped.acknowledged, 0);
    let held = b.usage().working;
    let pending = source.take_pending().unwrap();
    assert_eq!(
        held - b.usage().working,
        pending.bytes.as_ref().unwrap().capacity() as u64
    );
    assert_eq!(source.status().pending_bytes, 0);
    assert_eq!(b.usage().pending_input_bytes, 0);
    assert_eq!(pending.seq, 1);
    assert_eq!(pending.offset, 0);
    b.set_limits(Limits {
        disk: 1 << 20,
        ..b.limits()
    })
    .unwrap();
    submit(
        &b,
        pending.source,
        pending.seq,
        pending.offset,
        pending.bytes.as_deref().unwrap(),
    );
    b.submit(id, pending.source, 2, Batch::Finish).unwrap();
    assert_eq!(export(&b, Selection::All), b"hello\n");
}
#[cfg(unix)]
#[test]
fn adb_adapter_preserves_serial_arguments_and_exit_status() {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("LOGBAT_TEST_ADB_CHILD").is_some() {
        assert_eq!(Backend::list_adb_devices().unwrap(), ["chosen"]);
        let b = Backend::new(Default::default()).unwrap();
        let id = b.status().revision.session;
        let h = b
            .start_adb(id, "chosen", &["logcat".into(), "two words".into()])
            .unwrap();
        assert_eq!(h.wait().state, SourceState::Exited(Some(3)));
        assert_eq!(
            export(&b, Selection::All),
            b"-s\nchosen\nlogcat\ntwo words\n"
        );
        let k = h.status().source;
        let next = b
            .reconnect_command(id, k, "adb", &["one arg".into()])
            .unwrap();
        assert_eq!(
            next.wait().source,
            SourceKey {
                id: k.id,
                generation: k.generation + 1
            }
        );
        return;
    }
    let t = tempdir().unwrap();
    let adb = t.path().join("adb");
    fs::write(&adb,b"#!/bin/sh\nif [ \"$1\" = devices ]; then printf 'List of devices attached\\nchosen\\tdevice\\nother\\toffline\\n'; exit 0; fi\nprintf '%s\\n' \"$@\"\nexit 3\n").unwrap();
    fs::set_permissions(&adb, fs::Permissions::from_mode(0o700)).unwrap();
    let mut paths = vec![t.path().to_owned()];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    assert!(std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "adb_adapter_preserves_serial_arguments_and_exit_status"
        ])
        .env("LOGBAT_TEST_ADB_CHILD", "1")
        .env("PATH", std::env::join_paths(paths).unwrap())
        .status()
        .unwrap()
        .success());
}

#[test]
#[ignore = "streams an actual file larger than 4 GiB through temporary disk storage"]
fn wide_line_through_the_public_file_and_export_interfaces() {
    use std::io::{Seek, SeekFrom};
    struct Counter {
        bytes: u64,
        zero_bytes: u64,
    }
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let zeros_left = self.zero_bytes.saturating_sub(self.bytes);
            let (zeros, tail) = bytes.split_at(zeros_left.min(bytes.len() as u64) as usize);
            assert!(zeros.iter().all(|&b| b == 0));
            if !tail.is_empty() {
                let at = self.bytes.saturating_sub(self.zero_bytes) as usize;
                assert_eq!(tail, &b"\r\nend\n"[at..at + tail.len()]);
            }
            self.bytes += bytes.len() as u64;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("sparse");
    let mut file = fs::File::create(&path).unwrap();
    let wide = u64::from(u32::MAX) + 17;
    file.seek(SeekFrom::Start(wide)).unwrap();
    file.write_all(b"\r\nend\n").unwrap();
    drop(file);
    let b = Backend::new(Options {
        storage: Storage::Disk(tmp.path().join("store")),
        limits: Limits {
            memory: 16 << 20,
            working: 4 << 20,
            disk: 6 << 30,
            batch: 1 << 20,
            segment: 1 << 20,
            read_window: 0,
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let r = b.start_open(&[path], None).unwrap().wait().unwrap();
    let s = b.snapshot(r).unwrap();
    assert_eq!(s.len(false), 2);
    assert!(matches!(s.page(0,PageLimits::default()),Err(Error::LineLimit{end,..}) if end==wide));
    let last = s.row_at(1, false).unwrap();
    assert_eq!(last.range.start, wide + 2);
    assert_eq!(last.columns, ["end"]);
    assert_eq!(
        s.row_at_offset(last.source, wide + 1)
            .unwrap()
            .unwrap()
            .sequence,
        0
    );
    assert_eq!(
        s.row_at_offset(last.source, wide + 2).unwrap(),
        Some(last.id)
    );
    let mut count = Counter {
        bytes: 0,
        zero_bytes: wide,
    };
    s.export_to(Selection::Source(last.source), &mut count)
        .unwrap();
    assert_eq!(count.bytes, wide + 6);
    assert!(b.usage().memory() <= 16 << 20);
}
