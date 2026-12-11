use std::fs;
use std::time::Duration;

use logbat_session::{LogFormat, Session, ViewFilter};

fn dir(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("logbat-session-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn formats_and_columns() {
    let mut s = Session::new(LogFormat::logcat_time());
    let root = dir("fmt");
    let path = root.join("t.log");
    fs::write(
        &path,
        "11-20 23:29:26.908  V/Test0(  1376): This line is sample 0\n",
    )
    .unwrap();
    s.open_file(&path).unwrap();
    let row = s.first().unwrap();
    assert_eq!(row.columns[2], "V");
    assert_eq!(row.columns[3], "Test0");
    assert_eq!(row.columns[4], "1376");
    assert!(row.columns[5].contains("sample 0"));

    s.set_format(LogFormat::plain());
    assert_eq!(s.columns(), &["Log".to_string()]);
    assert!(s.first().unwrap().columns[0].contains("Test0"));

    s.set_format(LogFormat::android_studio());
    let studio = root.join("s.log");
    fs::write(
        &studio,
        "2024-12-24 11:47:05.005  1351-2455  Test0        TestPackage                          V  This line is sample 0\n",
    )
    .unwrap();
    s.open_file(&studio).unwrap();
    let row = s.first().unwrap();
    assert_eq!(row.columns[4], "TestPackage");
    assert_eq!(row.columns[5], "V");
    assert!(row.columns[6].contains("sample 0"));

    s.set_format(LogFormat::multi_separator());
    let multi = root.join("m.log");
    fs::write(&multi, "11-20 23:29:26.908 pid tid I tag: hello\n").unwrap();
    s.open_file(&multi).unwrap();
    assert!(s.first().unwrap().columns.len() >= 2);
}

#[test]
fn filter_find_bookmark_preset_and_save() {
    let root = dir("view");
    let path = root.join("a.log");
    fs::write(
        &path,
        "11-20 23:29:26.908  1  2 I tag     : Caught one\n11-20 23:29:26.909  1  2 D tag     : skip\n11-20 23:29:26.910  3  4 E tag     : alpha Caught\n",
    )
    .unwrap();
    let mut s = Session::new(LogFormat::threadtime());
    s.open_file(&path).unwrap();
    s.set_filter(ViewFilter {
        show: "Caught|missing".into(),
        hide: "alpha".into(),
        min_level: Some(3),
        ..ViewFilter::default()
    });
    assert_eq!(s.kept_len(), 1);
    assert!(s.line_text(s.first().unwrap().raw_line).unwrap().contains("Caught one"));

    s.set_filter(ViewFilter {
        columns: vec![(2, "3".into())],
        ..ViewFilter::default()
    });
    assert_eq!(s.kept_len(), 1);
    assert_eq!(s.first().unwrap().columns[2], "3");

    s.set_processes([(3, "demo.app".into())]);
    s.set_filter(ViewFilter {
        packages: vec!["demo.app".into()],
        ..ViewFilter::default()
    });
    assert_eq!(s.kept_len(), 1);
    assert_eq!(s.first().unwrap().process.as_deref(), Some("demo.app"));

    s.set_filter(ViewFilter::default());
    s.set_find("Caught", false);
    let hit = s.find_next().unwrap();
    assert!(s.line_text(hit.raw_line).unwrap().contains("Caught"));
    assert!(!hit.highlights.is_empty());
    assert!(s.find_next().is_some());
    assert!(s.find_prev().is_some());

    s.toggle_bookmarks(&[0, 2]);
    s.set_bookmarks_only(true);
    assert_eq!(s.kept_len(), 2);
    s.set_bookmarks_only(false);

    s.save_preset("only-error");
    s.set_filter(ViewFilter::default());
    s.load_preset("only-error").unwrap();

    let view = root.join("view.txt");
    s.save_view_file(&view).unwrap();
    s.load_view_file(&view).unwrap();
    assert!(s.bookmarks().any(|n| n == 0));

    let full = root.join("full.log");
    let filtered = root.join("filtered.log");
    s.set_filter(ViewFilter {
        show: "Caught".into(),
        hide: "alpha".into(),
        ..ViewFilter::default()
    });
    s.save_full(&full).unwrap();
    s.save_filtered(&filtered).unwrap();
    let saved = fs::read_to_string(&filtered).unwrap();
    assert!(saved.contains("Caught one"));
    assert!(!saved.contains("alpha"));
    assert_eq!(s.go_to(0).unwrap().raw_line, 0);
    assert!(s.last().is_ok());
    assert!(s.first().is_ok());
}

#[test]
fn files_follow_rotation_scrollback_command_trigger() {
    let root = dir("io");
    let a = root.join("a.log");
    let b = root.join("b.log");
    fs::write(&a, "one\n").unwrap();
    fs::write(&b, "two\n").unwrap();
    let mut s = Session::new(LogFormat::plain());
    s.open_files(&[a.clone(), b.clone()]).unwrap();
    assert_eq!(s.raw_len(), 2);
    let c = root.join("c.log");
    fs::write(&c, "three\n").unwrap();
    s.append_file(&c).unwrap();
    assert_eq!(s.raw_len(), 3);
    assert!(s.bookmarks().next().is_none());
    s.toggle_bookmarks(&[0]);

    let live = root.join("live.log");
    fs::write(&live, "old\n").unwrap();
    s.open_file(&live).unwrap();
    fs::write(&live, "old\nnew\n").unwrap();
    assert!(s.wait_growth(Duration::from_millis(200)).unwrap());
    assert!(s.line_text(s.raw_len() - 1).unwrap().contains("new"));

    let rotated = root.join("rot.log");
    fs::write(&rotated, "keep\n").unwrap();
    s.open_file(&rotated).unwrap();
    fs::remove_file(&rotated).unwrap();
    fs::write(&rotated, "after\n").unwrap();
    s.poll().unwrap();
    let texts: Vec<_> = (0..s.raw_len()).map(|i| s.line_text(i).unwrap()).collect();
    assert!(texts.iter().any(|t| t.contains("keep")));
    assert!(texts.iter().any(|t| t.contains("after")), "rotated rows {texts:?}");

    let short = root.join("short.log");
    fs::write(&short, "aaaa\nbbbb\n").unwrap();
    s.open_file(&short).unwrap();
    fs::write(&short, "z\n").unwrap();
    s.poll().unwrap();
    assert_eq!(s.raw_len(), 1);
    assert!(s.line_text(0).unwrap().contains('z'));

    let split = root.join("split");
    s.set_scrollback(Some(2), Some(split.clone()));
    s.open_file(&a).unwrap();
    let many = root.join("many.log");
    fs::write(&many, "1\n2\n3\n4\n").unwrap();
    s.open_file(&many).unwrap();
    s.set_scrollback(Some(2), Some(split.clone()));
    assert_eq!(s.raw_len(), 2);
    assert!(fs::read_dir(&split).unwrap().next().is_some());

    #[cfg(unix)]
    s.start_command("sh", &["-c".into(), "printf 'from-cmd\\n'".into()])
        .unwrap();
    #[cfg(windows)]
    s.start_command("cmd.exe", &["/D".into(), "/C".into(), "echo from-cmd".into()]).unwrap();
    let mut saw = false;
    for _ in 0..50 {
        s.poll().unwrap();
        if (0..s.raw_len()).any(|i| s.line_text(i).unwrap().contains("from-cmd")) {
            saw = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw);
    s.stop_command().unwrap();

    s.add_trigger("shot", "BANG", "touch \"$LOG_LINE_TOUCH\"");
    let touch = root.join("touched");
    s.start_trigger("shot").unwrap();
    let bang = root.join("bang.log");
    fs::write(&bang, "BANG\n").unwrap();
    // 触发器用环境变量里的行，测试改成写一个标记文件。
    s.delete_trigger("shot").unwrap();
    #[cfg(unix)]
    s.add_trigger("shot", "BANG", format!("touch '{}'", touch.display()));
    #[cfg(windows)]
    s.add_trigger("shot", "BANG", format!(r#"type nul > "{}""#, touch.display()));
    s.start_trigger("shot").unwrap();
    s.open_file(&bang).unwrap();
    assert_eq!(s.poll_triggers().unwrap(), 1);
    assert!(touch.exists());
    s.stop_trigger("shot").unwrap();
    assert!(!s.triggers().iter().any(|t| t.running));
}

#[cfg(unix)]
#[test]
fn command_stream_updates_partial_line_before_exit() {
    let root = dir("stream");
    let gate = root.join("continue");
    let script = r#"sleep 6 & printf 'ab\r'; n=0
while [ ! -f "$1" ] && [ "$n" -lt 200 ]; do sleep 0.02; n=$((n+1)); done
printf '\ncd'; wait"#;
    let mut session = Session::new(LogFormat::plain());
    session.start_command("sh", &["-c".into(), script.into(), "sh".into(), gate.to_string_lossy().into_owned()]).unwrap();
    for expected in [&["ab\r"][..], &["ab", "cd"][..]] {
        let started = std::time::Instant::now();
        loop {
            session.poll().unwrap();
            let lines: Vec<_> = (0..session.raw_len()).map(|i| session.line_text(i).unwrap()).collect();
            if lines == expected {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(2), "lines: {lines:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::write(&gate, []).unwrap();
    }
    let started = std::time::Instant::now();
    session.stop_command().unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(session.line_text(1).unwrap(), "cd");
    fs::remove_dir_all(root).unwrap();
}
