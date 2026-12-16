//! 读入竞速。接口约定见 `docs/kernel.md` 第 9 节。

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use logbat_scan::scan_scalar;
use logbat_types::{sample_from_elapsed, write_report, Machine, ScanState};

mod command;
pub use command::CommandOutput;
mod split;
pub use split::SplitOutput;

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
    let scratch = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    let dir = scratch.path();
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
    #[cfg(windows)]
    fs::rename(&rot, dir.join("rot.old")).map_err(|e| e.to_string())?;
    #[cfg(not(windows))]
    fs::remove_file(&rot).map_err(|e| e.to_string())?;
    fs::write(&rot, "after\n").map_err(|e| e.to_string())?;
    ing.poll().map_err(|e| e.to_string())?;
    let got = visible(&ing)?;
    if got != ["keep".to_string(), "after".to_string()] {
        return Err(format!("rotation lines: {got:?}"));
    }

    fs::rename(&rot, dir.join("rot.second")).map_err(|e| e.to_string())?;
    fs::write(&rot, "third\n").map_err(|e| e.to_string())?;
    ing.poll()?;
    expect_lines(&ing, &["keep", "after", "third"])?;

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

    #[cfg(windows)]
    {
        ing.start_command("cmd.exe", &["/D".into(), "/C".into(), "echo live&ping -n 8 127.0.0.1 >nul".into()])?;
        let started = Instant::now();
        loop {
            ing.poll()?;
            if visible(&ing)? == ["live"] { break; }
            if started.elapsed() >= Duration::from_secs(2) {
                return Err("command did not stream stdout before exit".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[cfg(not(windows))]
    {
        let gate_dir = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
        let gate = gate_dir.path().join("continue");
        let script = r#"sleep 6 & printf 'live\r'; n=0
while [ ! -f "$1" ] && [ "$n" -lt 200 ]; do sleep 0.02; n=$((n+1)); done
printf '\nnext'; wait"#;
        ing.start_command("sh", &["-c".into(), script.into(), "sh".into(), gate.to_string_lossy().into_owned()])?;
        for expected in [&["live\r"][..], &["live", "next"][..]] {
            let started = Instant::now();
            loop {
                ing.poll()?;
                if visible(&ing)?.iter().map(String::as_str).eq(expected.iter().copied()) {
                    break;
                }
                if started.elapsed() >= Duration::from_secs(2) {
                    return Err(format!("live command lines {:?}, expected {expected:?}", visible(&ing)?));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            fs::write(&gate, []).map_err(|e| e.to_string())?;
        }
    }
    let started = Instant::now();
    ing.stop_command()?;
    if started.elapsed() >= Duration::from_secs(2) {
        return Err("stop_command waited for the descendant holding stdout".into());
    }
    #[cfg(not(windows))]
    expect_lines(&ing, &["live", "next"])?;
    #[cfg(windows)]
    expect_lines(&ing, &["live"])?;
    ing.stop_command()?;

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
    ing.open_files(std::slice::from_ref(&many)).map_err(|e| e.to_string())?;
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
    let mut sentinel = tempfile::NamedTempFile::new_in(&split).map_err(|e| e.to_string())?;
    sentinel.write_all(b"user data").map_err(|e| e.to_string())?;
    ing.follow(&many)?;
    if fs::read(sentinel.path()).map_err(|e| e.to_string())? != b"user data" {
        return Err("following a new file changed an unrelated file in the split directory".into());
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
    let scratch = tempfile::tempdir_in(dir).map_err(|e| e.to_string())?;
    let path = scratch.path().join("input.log");
    write_race(&path, 0, RACE_LINES)?;
    let split = scratch.path().join("split");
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
    use std::io::Read;
    use same_file::Handle;
    struct Follow {
        path: PathBuf,
        handle: Handle,
        prefix_len: usize,
        seen_len: u64,
    }

    struct JudgeStore {
        all: Vec<String>,
        visible_start: usize,
        split_written: usize,
        limit: Option<usize>,
        split: SplitOutput,
        follow: Option<Follow>,
        marks: Vec<u64>,
        cmd: Option<CommandOutput>,
        cmd_bytes: Vec<u8>,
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
            let Some(mut file) = self.split.writer().map_err(|e| e.to_string())? else {
                return Ok(());
            };
            for line in lines {
                writeln!(file, "{line}").map_err(|e| e.to_string())?;
            }
            Ok(())
        }

        fn reset_window(&mut self) -> Result<(), String> {
            self.all.clear();
            self.visible_start = 0;
            self.split_written = 0;
            self.marks.clear();
            self.split.reset().map_err(|e| e.to_string())
        }

        fn stop_child(&mut self) -> Result<(), String> {
            self.cmd = None;
            self.cmd_bytes.clear();
            Ok(())
        }

        fn poll_follow(&mut self) -> Result<(), String> {
            let follow = self.follow.as_ref().expect("follow");
            let mut handle = File::open(&follow.path).and_then(Handle::from_file).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            handle.as_file_mut().read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            let seen = bytes.len() as u64;
            if handle != follow.handle {
                let prefix = self.all.len();
                self.all.extend(line_strings(&bytes));
                let follow = self.follow.as_mut().expect("follow");
                follow.prefix_len = prefix;
                follow.handle = handle;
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
            let bytes = self.cmd.as_mut().expect("cmd").poll().map_err(|e| e.to_string())?;
            self.cmd_bytes.extend(bytes);
            self.all = line_strings(&self.cmd_bytes);
            self.apply_window()
        }
    }

    impl Ingest for JudgeStore {
        fn open() -> Self {
            Self {
                all: Vec::new(),
                visible_start: 0,
                split_written: 0,
                limit: None,
                split: SplitOutput::default(),
                follow: None,
                marks: Vec::new(),
                cmd: None,
                cmd_bytes: Vec::new(),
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
            let mut handle = File::open(path).and_then(Handle::from_file).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            handle.as_file_mut().read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            self.reset_window()?;
            self.all = line_strings(&bytes);
            self.follow = Some(Follow {
                path: path.to_path_buf(),
                handle,
                prefix_len: 0,
                seen_len: bytes.len() as u64,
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
            self.cmd = Some(CommandOutput::start(program, args).map_err(|e| e.to_string())?);
            Ok(())
        }

        fn stop_command(&mut self) -> Result<(), String> {
            let Some(mut command) = self.cmd.take() else {
                return Ok(());
            };
            self.cmd_bytes.extend(command.stop().map_err(|e| e.to_string())?);
            self.all = line_strings(&self.cmd_bytes);
            self.cmd_bytes.clear();
            self.apply_window()
        }

        fn list_adb_devices(&mut self) -> Result<Vec<String>, String> {
            command_adb()
        }

        fn set_scrollback(&mut self, limit: usize, split_dir: Option<PathBuf>) -> Result<(), String> {
            self.limit = Some(limit);
            self.split.set_directory(split_dir);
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
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        check_ingest::<JudgeStore>(&dir.join("check")).unwrap();
        let score = run_ingest_race::<JudgeStore>("judge", &dir.join("race")).unwrap();
        assert_eq!(score.lines, RACE_KEEP as u64);
        assert!(score.score_ns > 0);
    }
}
