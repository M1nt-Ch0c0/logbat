//! 读入竞速。规则见仓库根目录 `INGEST.md`。

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use logbat_scan::scan_scalar;
use logbat_types::{sample_from_elapsed, write_report, Machine, ScanState};

pub const RACE_LINES: u32 = 120_000;
pub const RACE_EXTRA: u32 = 800;
pub const RACE_KEEP: usize = 4096;
pub const RACE_POLLS: u32 = 5;

pub fn race_line(index: u32) -> String {
    let mut line = format!("{index:07} ");
    line.extend(std::iter::repeat('x').take(56));
    line
}

pub trait Ingest: Sized {
    fn open() -> Self;
    fn open_files(&mut self, paths: &[PathBuf]) -> Result<(), String>;
    fn append_file(&mut self, path: &Path) -> Result<(), String>;
    fn follow(&mut self, path: &Path) -> Result<(), String>;
    fn poll(&mut self) -> Result<u64, String>;
    fn wait_growth(&mut self, timeout: Duration) -> Result<bool, String>;
    fn start_command(&mut self, program: &str, args: &[String]) -> Result<(), String>;
    fn stop_command(&mut self) -> Result<(), String>;
    fn list_adb_devices(&mut self) -> Result<Vec<String>, String>;
    fn set_scrollback(&mut self, limit: usize, split_dir: Option<PathBuf>) -> Result<(), String>;
    fn len(&self) -> u64;
    fn line(&self, index: u64) -> Result<String, String>;
    fn bookmark(&mut self, index: u64);
    fn bookmarks(&self) -> Vec<u64>;
    fn resident_payload(&self) -> u64;
}

pub fn check_ingest<I: Ingest>(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut ing = I::open();

    let missing = ing.open_files(&[dir.join("missing.log")]);
    match missing {
        Err(err) if !err.is_empty() => {}
        Err(_) => return Err("missing file must return a non-empty error".into()),
        Ok(()) => return Err("missing file opened".into()),
    }

    let one = dir.join("one.log");
    fs::write(&one, "a\r\nb\n").map_err(|e| e.to_string())?;
    ing.open_files(&[one]).map_err(|e| e.to_string())?;
    expect_lines(&ing, &["a", "b"])?;

    let bare = dir.join("bare.log");
    fs::write(&bare, "a\rb\n").map_err(|e| e.to_string())?;
    ing.open_files(&[bare]).map_err(|e| e.to_string())?;
    expect_lines(&ing, &["a\rb"])?;

    let blanks = dir.join("blanks.log");
    fs::write(&blanks, "\n\n").map_err(|e| e.to_string())?;
    ing.open_files(&[blanks]).map_err(|e| e.to_string())?;
    expect_lines(&ing, &["", ""])?;

    let noeol = dir.join("noeol.log");
    fs::write(&noeol, "noeol").map_err(|e| e.to_string())?;
    ing.open_files(&[noeol]).map_err(|e| e.to_string())?;
    expect_lines(&ing, &["noeol"])?;

    let p1 = dir.join("p1.log");
    let p2 = dir.join("p2.log");
    fs::write(&p1, "1\n").map_err(|e| e.to_string())?;
    fs::write(&p2, "2\n").map_err(|e| e.to_string())?;
    ing.open_files(&[p1, p2]).map_err(|e| e.to_string())?;
    expect_lines(&ing, &["1", "2"])?;
    ing.bookmark(0);
    let extra = dir.join("extra.log");
    fs::write(&extra, "3\n").map_err(|e| e.to_string())?;
    ing.append_file(&extra).map_err(|e| e.to_string())?;
    expect_lines(&ing, &["1", "2", "3"])?;
    if ing.bookmarks() != vec![0] {
        return Err(format!("append moved bookmarks: {:?}", ing.bookmarks()));
    }

    let live = dir.join("live.log");
    fs::write(&live, "old\n").map_err(|e| e.to_string())?;
    ing.follow(&live).map_err(|e| e.to_string())?;
    ing.poll().map_err(|e| e.to_string())?;
    let live_bg = live.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        let mut file = OpenOptions::new().append(true).open(live_bg).unwrap();
        writeln!(file, "new").unwrap();
    });
    if !ing.wait_growth(Duration::from_secs(2)).map_err(|e| e.to_string())? {
        return Err("wait_growth timed out".into());
    }
    if !visible(&ing)?.iter().any(|line| line == "new") {
        return Err(format!("new line missing: {:?}", visible(&ing)?));
    }
    let stable = dir.join("stable.log");
    fs::write(&stable, "still\n").map_err(|e| e.to_string())?;
    ing.follow(&stable).map_err(|e| e.to_string())?;
    ing.poll().map_err(|e| e.to_string())?;
    if ing.wait_growth(Duration::from_millis(300)).map_err(|e| e.to_string())? {
        return Err("wait_growth returned true without growth".into());
    }

    let rot = dir.join("rot.log");
    fs::write(&rot, "keep\n").map_err(|e| e.to_string())?;
    ing.follow(&rot).map_err(|e| e.to_string())?;
    ing.poll().map_err(|e| e.to_string())?;
    fs::remove_file(&rot).map_err(|e| e.to_string())?;
    fs::write(&rot, "after\n").map_err(|e| e.to_string())?;
    ing.poll().map_err(|e| e.to_string())?;
    let got = visible(&ing)?;
    if got != ["keep".to_string(), "after".to_string()] {
        return Err(format!("rotation lines: {got:?}"));
    }

    let short = dir.join("short.log");
    fs::write(&short, "aaaa\nbbbb\n").map_err(|e| e.to_string())?;
    ing.follow(&short).map_err(|e| e.to_string())?;
    ing.poll().map_err(|e| e.to_string())?;
    fs::write(&short, "z\n").map_err(|e| e.to_string())?;
    ing.poll().map_err(|e| e.to_string())?;
    expect_lines(&ing, &["z"])?;

    let partial = dir.join("partial.log");
    fs::write(&partial, "hello\r").map_err(|e| e.to_string())?;
    ing.follow(&partial).map_err(|e| e.to_string())?;
    ing.poll().map_err(|e| e.to_string())?;
    let mut file = OpenOptions::new().append(true).open(&partial).map_err(|e| e.to_string())?;
    write!(file, "\nworld\n").map_err(|e| e.to_string())?;
    drop(file);
    ing.poll().map_err(|e| e.to_string())?;
    expect_lines(&ing, &["hello", "world"])?;

    ing.start_command("sh", &["-c".into(), "printf 'live\\n'; sleep 30".into()])
        .map_err(|e| e.to_string())?;
    let started = Instant::now();
    loop {
        ing.poll().map_err(|e| e.to_string())?;
        if visible(&ing)?.iter().any(|line| line == "live") {
            break;
        }
        if started.elapsed() > Duration::from_secs(2) {
            return Err("command output did not arrive before the process exited".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    ing.stop_command().map_err(|e| e.to_string())?;
    if !visible(&ing)?.iter().any(|line| line == "live") {
        return Err("stop_command dropped output".into());
    }
    ing.stop_command().map_err(|e| e.to_string())?;

    let before = ing.len();
    let adb = ing.list_adb_devices();
    if ing.len() != before {
        return Err("list_adb_devices changed the buffer".into());
    }
    match (adb, command_adb()) {
        (Err(err), Err(_)) if !err.is_empty() => {}
        (Err(err), Err(_)) => return Err(format!("empty adb error: {err:?}")),
        (Ok(got), Ok(expect)) => {
            let mut got = got;
            got.sort();
            if got != expect {
                return Err(format!("adb devices {got:?} != {expect:?}"));
            }
        }
        (Ok(got), Err(err)) => {
            return Err(format!("adb succeeded in the scheme ({got:?}) but not the judge ({err})"));
        }
        (Err(err), Ok(expect)) => {
            return Err(format!("adb failed in the scheme ({err}) but the judge saw {expect:?}"));
        }
    }

    let many = dir.join("many.log");
    fs::write(&many, "1\n2\n3\n4\n").map_err(|e| e.to_string())?;
    ing.open_files(&[many]).map_err(|e| e.to_string())?;
    ing.bookmark(0);
    ing.bookmark(3);
    let split = dir.join("split");
    ing.set_scrollback(2, Some(split.clone())).map_err(|e| e.to_string())?;
    expect_lines(&ing, &["3", "4"])?;
    if ing.bookmarks() != vec![1] {
        return Err(format!("scrollback bookmarks: {:?}", ing.bookmarks()));
    }
    if read_split(&split)? != ["1".to_string(), "2".to_string()] {
        return Err(format!("split lines: {:?}", read_split(&split)?));
    }
    Ok(())
}

pub struct IngestScore {
    pub score_ns: u128,
    pub open_ns: u128,
    pub poll_ns: u128,
    pub resident: u64,
    pub lines: u64,
}

pub fn run_ingest_race<I: Ingest>(name: &str, dir: &Path) -> Result<IngestScore, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join("input.log");
    write_race(&path, 0, RACE_LINES)?;
    let split = dir.join("split");
    let mut ing = I::open();
    ing.set_scrollback(RACE_KEEP, Some(split.clone()))
        .map_err(|e| e.to_string())?;

    let started = Instant::now();
    ing.open_files(&[path.clone()]).map_err(|e| e.to_string())?;
    let open_ns = started.elapsed().as_nanos();
    std::hint::black_box(ing.len());
    expect_window(&ing, RACE_LINES, RACE_KEEP)?;
    expect_split(&split, RACE_LINES - RACE_KEEP as u32)?;

    ing.follow(&path).map_err(|e| e.to_string())?;
    expect_window(&ing, RACE_LINES, RACE_KEEP)?;
    expect_split(&split, RACE_LINES - RACE_KEEP as u32)?;
    ing.bookmark(0);
    ing.bookmark((RACE_KEEP - 1) as u64);

    append_race(&path, RACE_LINES, RACE_EXTRA)?;
    let started = Instant::now();
    for _ in 0..RACE_POLLS {
        std::hint::black_box(ing.poll().map_err(|e| e.to_string())?);
    }
    let poll_ns = started.elapsed().as_nanos();

    let total = RACE_LINES + RACE_EXTRA;
    expect_window(&ing, total, RACE_KEEP)?;
    expect_split(&split, total - RACE_KEEP as u32)?;
    let kept_start = total as u64 - RACE_KEEP as u64;
    let marked = (RACE_LINES - 1) as u64 - kept_start;
    if ing.bookmarks() != vec![marked] {
        return Err(format!("race bookmarks {:?} != [{marked}]", ing.bookmarks()));
    }
    if ing.line(marked).map_err(|e| e.to_string())? != race_line(RACE_LINES - 1) {
        return Err("bookmark no longer points at the pre-append last line".into());
    }

    let score = IngestScore {
        score_ns: open_ns + poll_ns,
        open_ns,
        poll_ns,
        resident: ing.resident_payload(),
        lines: ing.len(),
    };
    let sample = sample_from_elapsed(
        "ingest",
        name,
        RACE_LINES as u64 * 65,
        total as u64,
        1,
        score.score_ns,
        "ingest",
        &format!(
            "open_ns={} poll_ns={} resident={}",
            score.open_ns, score.poll_ns, score.resident
        ),
    );
    write_report(&dir.join("results.json"), &Machine::current(), &[sample]).map_err(|e| e.to_string())?;
    Ok(score)
}

fn expect_lines<I: Ingest>(ing: &I, expect: &[&str]) -> Result<(), String> {
    let got = visible(ing)?;
    if got.iter().map(String::as_str).ne(expect.iter().copied()) {
        return Err(format!("lines {got:?} != {expect:?}"));
    }
    Ok(())
}

fn visible<I: Ingest>(ing: &I) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(ing.len() as usize);
    for i in 0..ing.len() {
        out.push(ing.line(i)?);
    }
    Ok(out)
}

fn expect_window<I: Ingest>(ing: &I, total: u32, keep: usize) -> Result<(), String> {
    if ing.len() != keep as u64 {
        return Err(format!("window len {} != {keep}", ing.len()));
    }
    let start = total - keep as u32;
    for i in 0..keep {
        let got = ing.line(i as u64)?;
        let expect = race_line(start + i as u32);
        if got != expect {
            return Err(format!("window line {i}: {got:?} != {expect:?}"));
        }
    }
    Ok(())
}

fn expect_split(dir: &Path, n: u32) -> Result<(), String> {
    let got = read_split(dir)?;
    if got.len() != n as usize {
        return Err(format!("split has {} lines, want {n}", got.len()));
    }
    for (i, line) in got.iter().enumerate() {
        let expect = race_line(i as u32);
        if line != &expect {
            return Err(format!("split line {i}: {line:?} != {expect:?}"));
        }
    }
    Ok(())
}

fn read_split(dir: &Path) -> Result<Vec<String>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    for ent in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = ent.map_err(|e| e.to_string())?.path();
        if path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    let mut lines = Vec::new();
    for path in paths {
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        lines.extend(line_strings(&bytes));
    }
    Ok(lines)
}

fn write_race(path: &Path, from: u32, n: u32) -> Result<(), String> {
    let file = File::create(path).map_err(|e| e.to_string())?;
    write_lines(file, from, n)
}

fn append_race(path: &Path, from: u32, n: u32) -> Result<(), String> {
    let file = OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    write_lines(file, from, n)
}

fn write_lines(file: File, from: u32, n: u32) -> Result<(), String> {
    let mut out = BufWriter::new(file);
    for i in from..from + n {
        writeln!(out, "{}", race_line(i)).map_err(|e| e.to_string())?;
    }
    out.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn command_adb() -> Result<Vec<String>, String> {
    let out = Command::new("adb")
        .arg("devices")
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    Ok(parse_adb(&out.stdout))
}

fn parse_adb(stdout: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    for line in String::from_utf8_lossy(stdout).lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("List of devices") || line.starts_with('*') {
            continue;
        }
        if let Some(serial) = line.split_whitespace().next() {
            out.push(serial.to_string());
        }
    }
    out.sort();
    out
}

fn line_strings(bytes: &[u8]) -> Vec<String> {
    let mut spans = Vec::new();
    scan_scalar(0, bytes, ScanState::default(), true, &mut spans);
    spans
        .into_iter()
        .map(|span| {
            let start = span.content.start as usize;
            let end = span.content.end as usize;
            String::from_utf8_lossy(&bytes[start..end]).into_owned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    use std::process::{Child, Stdio};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    struct Running {
        child: Child,
        buf: Arc<Mutex<Vec<u8>>>,
        handle: Option<JoinHandle<()>>,
    }

    struct Follow {
        path: PathBuf,
        inode: u64,
        prefix_len: usize,
        seen_len: u64,
    }

    struct JudgeStore {
        all: Vec<String>,
        visible_start: usize,
        split_written: usize,
        part_seq: u32,
        limit: Option<usize>,
        split: Option<PathBuf>,
        follow: Option<Follow>,
        marks: Vec<u64>,
        cmd: Option<Running>,
    }

    impl JudgeStore {
        fn apply_window(&mut self) -> Result<(), String> {
            let Some(limit) = self.limit else {
                return Ok(());
            };
            let new_start = self.all.len().saturating_sub(limit);
            if new_start < self.visible_start {
                self.visible_start = new_start;
                self.marks.clear();
                return Ok(());
            }
            if new_start == self.visible_start {
                return Ok(());
            }
            let delta = new_start - self.visible_start;
            let dropped = self.all[self.split_written..new_start].to_vec();
            self.write_split(&dropped)?;
            self.split_written = new_start;
            self.visible_start = new_start;
            self.marks = self
                .marks
                .iter()
                .filter_map(|mark| mark.checked_sub(delta as u64))
                .collect();
            Ok(())
        }

        fn write_split(&mut self, lines: &[String]) -> Result<(), String> {
            if lines.is_empty() {
                return Ok(());
            }
            let Some(dir) = self.split.clone() else {
                return Ok(());
            };
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let path = dir.join(format!("part-{:04}.log", self.part_seq));
            self.part_seq += 1;
            let mut file = File::create(path).map_err(|e| e.to_string())?;
            for line in lines {
                writeln!(file, "{line}").map_err(|e| e.to_string())?;
            }
            Ok(())
        }

        fn clear_split_files(&self) -> Result<(), String> {
            let Some(dir) = &self.split else {
                return Ok(());
            };
            if !dir.exists() {
                return Ok(());
            }
            for ent in fs::read_dir(dir).map_err(|e| e.to_string())? {
                let path = ent.map_err(|e| e.to_string())?.path();
                if path.is_file() {
                    fs::remove_file(path).map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        }

        fn reset_window(&mut self) -> Result<(), String> {
            self.all.clear();
            self.visible_start = 0;
            self.split_written = 0;
            self.part_seq = 0;
            self.marks.clear();
            self.clear_split_files()
        }

        fn stop_child(&mut self) -> Result<(), String> {
            let Some(mut run) = self.cmd.take() else {
                return Ok(());
            };
            let _ = run.child.kill();
            let _ = run.child.wait();
            if let Some(handle) = run.handle.take() {
                let _ = handle.join();
            }
            Ok(())
        }

        fn poll_follow(&mut self) -> Result<(), String> {
            let path = self.follow.as_ref().expect("follow").path.clone();
            let old_inode = self.follow.as_ref().expect("follow").inode;
            let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
            let inode = meta.ino();
            let seen = meta.len();
            let bytes = fs::read(&path).map_err(|e| e.to_string())?;
            if inode != old_inode {
                let prefix = self.all.len();
                self.all.extend(line_strings(&bytes));
                let follow = self.follow.as_mut().expect("follow");
                follow.prefix_len = prefix;
                follow.inode = inode;
                follow.seen_len = seen;
            } else {
                let prefix = self.follow.as_ref().expect("follow").prefix_len;
                self.all.truncate(prefix);
                self.all.extend(line_strings(&bytes));
                self.follow.as_mut().expect("follow").seen_len = seen;
            }
            self.apply_window()
        }

        fn poll_cmd(&mut self) -> Result<(), String> {
            let run = self.cmd.as_mut().expect("cmd");
            let finished = run.child.try_wait().map_err(|e| e.to_string())?.is_some();
            let buf = run.buf.lock().map_err(|e| e.to_string())?.clone();
            self.all = line_strings(&buf);
            self.apply_window()?;
            if finished {
                let mut run = self.cmd.take().expect("cmd");
                let _ = run.child.wait();
                if let Some(handle) = run.handle.take() {
                    let _ = handle.join();
                }
            }
            Ok(())
        }
    }

    impl Ingest for JudgeStore {
        fn open() -> Self {
            Self {
                all: Vec::new(),
                visible_start: 0,
                split_written: 0,
                part_seq: 0,
                limit: None,
                split: None,
                follow: None,
                marks: Vec::new(),
                cmd: None,
            }
        }

        fn open_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
            self.stop_child()?;
            self.follow = None;
            self.reset_window()?;
            for path in paths {
                let bytes = fs::read(path).map_err(|e| e.to_string())?;
                self.all.extend(line_strings(&bytes));
            }
            self.apply_window()
        }

        fn append_file(&mut self, path: &Path) -> Result<(), String> {
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            self.all.extend(line_strings(&bytes));
            self.apply_window()
        }

        fn follow(&mut self, path: &Path) -> Result<(), String> {
            self.stop_child()?;
            let meta = fs::metadata(path).map_err(|e| e.to_string())?;
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            self.reset_window()?;
            self.all = line_strings(&bytes);
            self.follow = Some(Follow {
                path: path.to_path_buf(),
                inode: meta.ino(),
                prefix_len: 0,
                seen_len: meta.len(),
            });
            self.apply_window()
        }

        fn poll(&mut self) -> Result<u64, String> {
            if self.cmd.is_some() {
                self.poll_cmd()?;
            } else if self.follow.is_some() {
                self.poll_follow()?;
            }
            Ok(self.len())
        }

        fn wait_growth(&mut self, timeout: Duration) -> Result<bool, String> {
            let path = self.follow.as_ref().ok_or("not following")?.path.clone();
            let before = self.follow.as_ref().ok_or("not following")?.seen_len;
            let started = Instant::now();
            loop {
                let now = fs::metadata(&path).map_err(|e| e.to_string())?.len();
                if now > before {
                    self.poll()?;
                    return Ok(true);
                }
                if started.elapsed() >= timeout {
                    return Ok(false);
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        }

        fn start_command(&mut self, program: &str, args: &[String]) -> Result<(), String> {
            self.stop_child()?;
            self.follow = None;
            self.reset_window()?;
            let mut child = Command::new(program)
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            let mut stdout = child.stdout.take().ok_or("no stdout")?;
            let buf = Arc::new(Mutex::new(Vec::new()));
            let shared = Arc::clone(&buf);
            let handle = std::thread::spawn(move || {
                use std::io::Read;
                let mut tmp = [0u8; 8192];
                loop {
                    match stdout.read(&mut tmp) {
                        Ok(0) => break,
                        Ok(n) => shared.lock().expect("cmd buf").extend_from_slice(&tmp[..n]),
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            });
            self.cmd = Some(Running {
                child,
                buf,
                handle: Some(handle),
            });
            Ok(())
        }

        fn stop_command(&mut self) -> Result<(), String> {
            let Some(mut run) = self.cmd.take() else {
                return Ok(());
            };
            let _ = run.child.kill();
            let _ = run.child.wait();
            if let Some(handle) = run.handle.take() {
                let _ = handle.join();
            }
            let buf = run.buf.lock().map_err(|e| e.to_string())?.clone();
            self.all = line_strings(&buf);
            self.apply_window()?;
            Ok(())
        }

        fn list_adb_devices(&mut self) -> Result<Vec<String>, String> {
            command_adb()
        }

        fn set_scrollback(&mut self, limit: usize, split_dir: Option<PathBuf>) -> Result<(), String> {
            self.limit = Some(limit);
            self.split = split_dir;
            self.apply_window()
        }

        fn len(&self) -> u64 {
            self.all.len().saturating_sub(self.visible_start) as u64
        }

        fn line(&self, index: u64) -> Result<String, String> {
            let at = self.visible_start + index as usize;
            self.all.get(at).cloned().ok_or_else(|| "out of range".into())
        }

        fn bookmark(&mut self, index: u64) {
            if index < self.len() && !self.marks.contains(&index) {
                self.marks.push(index);
            }
        }

        fn bookmarks(&self) -> Vec<u64> {
            let mut marks = self.marks.clone();
            marks.sort_unstable();
            marks
        }

        fn resident_payload(&self) -> u64 {
            self.all[self.visible_start..]
                .iter()
                .map(|line| line.len() as u64)
                .sum()
        }
    }

    #[test]
    fn judge_passes_check_and_race() {
        let dir = std::env::temp_dir().join(format!("logbat-ingest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        check_ingest::<JudgeStore>(&dir.join("check")).unwrap();
        let score = run_ingest_race::<JudgeStore>("judge", &dir.join("race")).unwrap();
        assert_eq!(score.lines, RACE_KEEP as u64);
        assert!(score.score_ns > 0);
        let _ = fs::remove_dir_all(&dir);
    }
}
